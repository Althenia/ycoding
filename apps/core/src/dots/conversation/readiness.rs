use super::{Configuration, JsonValue, ObjectEncoder, cursor, field, list, string};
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

pub(super) async fn follow<F, R>(
    mut placements: watch::Receiver<Option<Placement>>,
    configuration: &Configuration,
    request: F,
) where
    F: Fn(&'static str, JsonValue) -> R,
    R: Future<Output = Option<JsonValue>>,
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
                let mut accepted = BTreeSet::new();
                let mut backoff = 5;
                loop {
                    let clean = scan(&active, &mut accepted, &request).await;
                    let delay = if clean { backoff=5; 30 } else { let delay=backoff; backoff=(backoff*2).min(60); delay };
                    crate::exec::sleep(Duration::from_secs(delay)).await;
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

async fn scan<F, R>(placement: &Placement, accepted: &mut BTreeSet<String>, request: &F) -> bool
where
    F: Fn(&'static str, JsonValue) -> R,
    R: Future<Output = Option<JsonValue>>,
{
    let mut next = JsonValue::Null;
    let mut seen = BTreeSet::new();
    let mut threads = BTreeSet::new();
    for _ in 0..20 {
        let params = ObjectEncoder::new()
            .field("cursor", &next)
            .field("limit", &100.0)
            .field("archived", &false)
            .field("useStateDbOnly", &true)
            .finish();
        let Some(page) = request("thread/list", params).await else {
            return false;
        };
        let Ok(items) = list(&page, "data") else {
            return false;
        };
        if items.len() > 100 {
            return false;
        }
        for item in items {
            if matches!(
                string(item, "threadSource"),
                Some("aeon" | "aeon_child" | "cloud_threads.create")
            ) && list(item, "environments").is_ok_and(|rows| {
                rows.iter().any(|row| {
                    string(row, "environmentId") == Some(placement.environment_id.as_str())
                })
            }) && let Ok(id) = super::projection::identity(field(item, "id"))
            {
                threads.insert(id);
            }
        }
        match cursor(&page, "nextCursor") {
            Ok(None) => {
                accepted.retain(|id| threads.contains(id));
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
                let pending: Vec<_> = threads.difference(accepted).cloned().collect();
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
                    Some(reply.await.is_some())
                };
                let mut clean = true;
                for batch in pending.chunks(4) {
                    let (a, b, c, d) = futures_util::join!(
                        report(batch.first()),
                        report(batch.get(1)),
                        report(batch.get(2)),
                        report(batch.get(3))
                    );
                    for (id, ok) in batch.iter().zip([a, b, c, d].into_iter().flatten()) {
                        if ok {
                            accepted.insert(id.clone());
                        } else {
                            clean = false;
                        }
                    }
                }
                return clean;
            }
            Ok(Some(value)) if seen.insert(value.clone()) => next = JsonValue::String(value.into()),
            _ => return false,
        }
    }
    false
}
