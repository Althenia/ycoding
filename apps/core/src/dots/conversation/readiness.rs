use super::{Configuration, JsonValue, ObjectEncoder, cursor, field, list, string};
use async_broadcast as broadcast;
use futures_util::FutureExt;
use see::sync as watch;
use std::{
    collections::BTreeSet,
    future::{Future, pending},
    time::Duration,
};

#[cfg(test)]
#[path = "readiness_tests.rs"]
mod tests;

#[derive(Clone)]
pub struct Placement {
    pub configuration: Configuration,
    pub environment_id: String,
    pub roots: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ReadinessReply {
    Result(JsonValue),
    PlacementNotFound,
    Failed,
}

#[derive(Default)]
struct ReadinessState {
    accepted: BTreeSet<String>,
    unplaced: BTreeSet<String>,
}

impl ReadinessState {
    fn is_settled(&self, id: &str) -> bool {
        self.accepted.contains(id) || self.unplaced.contains(id)
    }

    fn retain(&mut self, listed: &BTreeSet<String>) {
        self.accepted.retain(|id| listed.contains(id));
        self.unplaced.retain(|id| listed.contains(id));
    }
}

pub(super) fn is_placement_not_found(
    thread_id: Option<&str>,
    grpc_status_code: Option<i64>,
    message: Option<&str>,
) -> bool {
    if grpc_status_code != Some(5) {
        return false;
    }
    let (Some(thread_id), Some(message)) = (thread_id, message) else {
        return false;
    };
    message
        == format!("Some requested entity was not found: thread placement {thread_id} not found")
}

pub(super) async fn follow<F, R>(
    mut placements: watch::Receiver<Option<Placement>>,
    mut thread_active: broadcast::Receiver<String>,
    configuration: &Configuration,
    request: F,
) where
    F: Fn(&'static str, JsonValue) -> R,
    R: Future<Output = ReadinessReply>,
{
    loop {
        let active = placements
            .borrow_and_update()
            .clone()
            .filter(|p| &p.configuration == configuration);
        enum Step {
            Changed(bool),
            Done,
        }
        let step = futures_util::select_biased! {
            change = placements.changed().fuse() => Step::Changed(change.is_err()),
            _ = async {
                let Some(active) = active else { return pending::<()>().await };
                let mut state = ReadinessState::default();
                let mut backoff = 5;
                loop {
                    let clean = scan(&active, &mut state, &request).await;
                    let delay = if clean {
                        backoff = 5;
                        30
                    } else {
                        let delay = backoff;
                        backoff = (backoff * 2).min(60);
                        delay
                    };
                    let mut sleep = std::pin::pin!(crate::exec::sleep(Duration::from_secs(delay)).fuse());
                    loop {
                        enum Wait {
                            Elapsed,
                            Active(Result<String, broadcast::RecvError>),
                        }
                        let wait = futures_util::select_biased! {
                            event = thread_active.recv().fuse() => Wait::Active(event),
                            _ = sleep => Wait::Elapsed,
                        };
                        match wait {
                            Wait::Elapsed => break,
                            Wait::Active(Ok(thread_id)) => {
                                let should_scan = if thread_id.is_empty() {
                                    !state.unplaced.is_empty()
                                } else {
                                    state.unplaced.remove(&thread_id) || !state.accepted.contains(&thread_id)
                                };
                                if thread_id.is_empty() {
                                    state.unplaced.clear();
                                }
                                if should_scan {
                                    break;
                                }
                            }
                            Wait::Active(Err(broadcast::RecvError::Overflowed(_))) => {
                                state.unplaced.clear();
                                break;
                            }
                            Wait::Active(Err(broadcast::RecvError::Closed)) => {
                                sleep.await;
                                break;
                            }
                        }
                    }
                }
            }.fuse() => Step::Done,
        };
        match step {
            Step::Changed(closed) => {
                if closed {
                    if placements.borrow_and_update().has_changed() {
                        continue;
                    }
                    pending::<()>().await;
                }
            }
            Step::Done => return,
        }
    }
}

async fn scan<F, R>(placement: &Placement, state: &mut ReadinessState, request: &F) -> bool
where
    F: Fn(&'static str, JsonValue) -> R,
    R: Future<Output = ReadinessReply>,
{
    let roots: Vec<_> = placement
        .roots
        .iter()
        .map(|(id, path)| {
            ObjectEncoder::new()
                .field("id", id.as_str())
                .field(
                    "location",
                    &ObjectEncoder::new()
                        .field("type", "environment")
                        .field("environmentId", placement.environment_id.as_str())
                        .field("path", path.as_str())
                        .finish(),
                )
                .finish()
        })
        .collect();
    let report = async |id: Option<&String>| {
        let id = id?;
        let reply = request(
            "thread/environmentReady",
            ObjectEncoder::new()
                .field("threadId", id.as_str())
                .field("environmentId", placement.environment_id.as_str())
                .field("selectedCapabilityRoots", &roots)
                .finish(),
        );
        Some(reply.await)
    };
    let mut next = JsonValue::Null;
    let mut seen = BTreeSet::new();
    let mut threads = BTreeSet::new();
    let (mut pages, mut listed, mut sent, mut unplaced, mut failed) = (0, 0, 0, 0, 0);
    let listing = 'listing: {
        for _ in 0..20 {
            let params = ObjectEncoder::new()
                .field("cursor", &next)
                .field("limit", &100.0)
                .field("archived", &false)
                .field("useStateDbOnly", &true)
                .finish();
            let ReadinessReply::Result(page) = request("thread/list", params).await else {
                break 'listing "rpc-failed";
            };
            let (Ok(items), Ok(next_cursor)) = (list(&page, "data"), cursor(&page, "nextCursor"))
            else {
                break 'listing "malformed";
            };
            if items.len() > 100 {
                break 'listing "malformed";
            }
            pages += 1;
            listed += items.len();
            let mut pending = Vec::new();
            for item in items {
                if matches!(
                    string(item, "threadSource"),
                    Some("aeon" | "aeon_child" | "cloud_threads.create")
                ) && list(item, "environments").is_ok_and(|rows| {
                    rows.iter().any(|row| {
                        string(row, "environmentId") == Some(placement.environment_id.as_str())
                    })
                }) && let Ok(id) = super::projection::identity(field(item, "id"))
                    && threads.insert(id.clone())
                    && !state.is_settled(&id)
                {
                    pending.push(id);
                }
            }
            for batch in pending.chunks(4) {
                let (a, b, c, d) = futures_util::join!(
                    report(batch.first()),
                    report(batch.get(1)),
                    report(batch.get(2)),
                    report(batch.get(3))
                );
                for (id, outcome) in batch.iter().zip([a, b, c, d].into_iter().flatten()) {
                    match outcome {
                        ReadinessReply::Result(_) => {
                            state.accepted.insert(id.clone());
                            state.unplaced.remove(id);
                            sent += 1;
                        }
                        ReadinessReply::PlacementNotFound => {
                            state.unplaced.insert(id.clone());
                            unplaced += 1;
                        }
                        ReadinessReply::Failed => {
                            failed += 1;
                        }
                    }
                }
            }
            let Some(value) = next_cursor else {
                state.retain(&threads);
                break 'listing "complete";
            };
            if !seen.insert(value.clone()) {
                break 'listing "cursor-repeated";
            }
            next = JsonValue::String(value.into());
        }
        "page-limit"
    };
    let clean = listing == "complete" && failed == 0;
    if !clean || sent != 0 || unplaced != 0 {
        tracing::info!(
            listing,
            pages,
            listed,
            matched = threads.len(),
            accepted = sent,
            unplaced,
            failed,
            "Dot readiness scan"
        );
    }
    clean
}
