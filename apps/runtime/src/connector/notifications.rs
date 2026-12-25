use super::{Driver, Error, protocol_error};
use crate::{Core, convert};
use std::{
    collections::{BTreeSet, VecDeque},
    task::Poll,
    time::{Duration, Instant},
};
use ycoding_core::{
    event_feed::{Item, Payload, SUBSCRIBER_CAPACITY},
    exec::TaskHandle,
    session::{completion, outstanding},
    ycoding_schema::{LosslessString, session},
};
use ycoding_protocol::v5;

pub(super) const TYPES: &[&str] = &[
    "session.created.2",
    "session.deleted.2",
    "session.archived.2",
    "session.unarchived.2",
    "session.updated.1",
    "session.renamed.1",
    "session.moved.1",
    "session.execution.started.1",
    "session.execution.succeeded.1",
    "session.execution.failed.1",
    "session.execution.interrupted.1",
    "session.work.completed.1",
    "session.input.admitted.1",
    "session.input.promoted.1",
    "session.input.consumed.1",
    "session.task.updated.1",
    "session.shell.started.1",
    "session.shell.ended.1",
    "session.step.started.1",
    "session.step.ended.1",
    "session.step.failed.1",
    "session.text.started.1",
    "session.reasoning.started.1",
    "session.reasoning.ended.1",
    "session.tool.input.started.1",
    "session.tool.called.1",
    "session.tool.success.1",
    "session.tool.failed.1",
    "session.review.deferred.1",
    "session.review.decided.1",
    "session.review.withdrawn.1",
    "session.review.consumed.1",
    "permission.asked",
    "permission.replied",
    "permission.cancelled",
    "permission.deferred",
    "question.asked",
    "question.replied",
    "question.rejected",
    "question.timed_out",
    "question.deferred",
    "form.created",
    "form.replied",
    "form.cancelled",
    "form.timed_out",
    "form.deferred",
    "guardrail.asked",
    "guardrail.replied",
    "guardrail.decided",
    "guardrail.cancelled",
    "guardrail.deferred",
    "session.status",
    "session.idle",
    "shell.created",
    "shell.exited",
    "shell.deleted",
];

pub(super) const COORDINATION_TYPES: &[&str] = &["coordination.updated"];

const ACTIVITY_SPACING: Duration = Duration::from_secs(1);
const UNOBSERVED_STATUS_SPACING: Duration = Duration::from_secs(30);

pub(super) struct Notifications {
    pub(super) older_peer: bool,
    last_status: Option<v5::Status>,
    status_sent: Option<Instant>,
    activity_changed: bool,
    due: Option<Instant>,
    status_read: Option<TaskHandle<Result<v5::Status, Error>>>,
    initial_status: bool,
    baseline: bool,
    after: Option<session::Id>,
    completion_due: Instant,
    completion_read: Option<TaskHandle<Result<CompletionRead, Error>>>,
    restart_baseline: bool,
    live: VecDeque<CompletionKey>,
}

struct CompletionKey {
    session: LosslessString,
    event: LosslessString,
    seq: i64,
    created: i64,
}

pub(super) struct CompletionRead {
    items: Vec<v5::Completion>,
    next: Option<session::Id>,
}

pub(super) enum Finished {
    Status(Result<v5::Status, Error>),
    Completions(Result<CompletionRead, Error>),
}

impl Notifications {
    pub(super) fn new() -> Self {
        Self {
            older_peer: false,
            last_status: None,
            status_sent: None,
            activity_changed: false,
            due: Some(Instant::now()),
            status_read: None,
            initial_status: true,
            baseline: true,
            after: None,
            completion_due: Instant::now(),
            completion_read: None,
            restart_baseline: false,
            live: VecDeque::new(),
        }
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.due
            .filter(|_| self.status_read.is_none())
            .into_iter()
            .chain(
                (!self.initial_status
                    && self.completion_read.is_none()
                    && (self.baseline || !self.live.is_empty()))
                .then_some(self.completion_due),
            )
            .min()
    }

    fn replay(&mut self) {
        self.baseline = true;
        self.after = None;
        self.completion_due = Instant::now();
        self.live.clear();
        self.restart_baseline = self.completion_read.is_some();
    }

    pub(super) fn start_reads(&mut self, core: &Core) {
        let now = Instant::now();
        if self.status_read.is_none() && self.due.is_some_and(|due| due <= now) {
            self.due = None;
            let sessions = core.sessions.clone();
            let coordination = core.coordination.clone();
            self.status_read = Some(ycoding_core::exec::spawn_read_blocking(move || {
                let index = sessions.index_snapshot().map_err(|_| Error::Transport)?;
                let mut status = compute_status(&index)?;
                if let Some(list) = &mut status.details {
                    for detail in &mut list.items {
                        let category = match detail
                            .need
                            .and_then(|need| v5::AttentionNeed::try_from(need).ok())
                        {
                            Some(v5::AttentionNeed::Permission) => "permission",
                            Some(v5::AttentionNeed::Question | v5::AttentionNeed::Review) => {
                                "question"
                            }
                            _ => "failure",
                        };
                        detail.audience = coordination
                            .audience(&detail.session_id, category)
                            .and_then(audience);
                    }
                    list.items.retain(|detail| {
                        detail.title.is_some() || detail.need.is_some() || detail.audience.is_some()
                    });
                }
                status.details = status.details.filter(|list| !list.items.is_empty());
                Ok(status)
            }));
        }
        if self.initial_status || self.completion_read.is_some() || self.completion_due > now {
            return;
        }
        if self.baseline {
            let core = core.clone();
            let after = self.after.clone();
            self.completion_read = Some(ycoding_core::exec::spawn_read_blocking(move || {
                completion_page(&core, after).map(|mut page| {
                    address(&core, &mut page.items);
                    page
                })
            }));
        } else if !self.live.is_empty() {
            let count = self
                .live
                .len()
                .min(v5::CollectionLimit::CompletionsItemsMaxCount as usize);
            let keys = self.live.drain(..count).collect::<Vec<_>>();
            let core = core.clone();
            self.completion_read = Some(ycoding_core::exec::spawn_read_blocking(move || {
                live_completions(&core, keys)
            }));
        }
    }

    pub(super) async fn finished(&mut self) -> Finished {
        std::future::poll_fn(|cx| {
            if let Some(job) = &mut self.status_read
                && let Poll::Ready(result) = std::pin::Pin::new(job).poll(cx)
            {
                self.status_read = None;
                self.initial_status = false;
                return Poll::Ready(Finished::Status(result.unwrap_or(Err(Error::Transport))));
            }
            if let Some(job) = &mut self.completion_read
                && let Poll::Ready(result) = std::pin::Pin::new(job).poll(cx)
            {
                self.completion_read = None;
                return Poll::Ready(Finished::Completions(
                    result.unwrap_or(Err(Error::Transport)),
                ));
            }
            Poll::Pending
        })
        .await
    }
}

fn compute_status(
    index: &ycoding_core::session::index::SessionIndexSnapshot,
) -> Result<v5::Status, Error> {
    let roots = outstanding::roots(index, v5::CollectionLimit::StatusRunningMaxCount as usize)
        .ok_or(Error::Transport)?;
    let activity = &index.activity;
    let details = roots
        .attention
        .iter()
        .filter_map(|&id| {
            let entry = index.get(id)?;
            let title = alert_title(&entry.title_text);
            let need = if activity.permission_roots.contains(id) {
                Some(v5::AttentionNeed::Permission)
            } else if activity.question_roots.contains(id) {
                Some(v5::AttentionNeed::Question)
            } else if activity.waiting_roots.contains(id) {
                Some(v5::AttentionNeed::Review)
            } else {
                None
            };
            Some(v5::AttentionDetail {
                session_id: entry.id_text.clone(),
                title: title.map(|title| convert::text(&title)),
                need: need.map(|value| value as i32),
                coordinator_session_ids: Vec::new(),
                audience: None,
            })
        })
        .collect::<Vec<_>>();
    let ids = |roots: Vec<&LosslessString>| -> Result<Vec<String>, Error> {
        roots
            .into_iter()
            .map(|id| id.to_utf8().map_err(|_| Error::Transport))
            .collect()
    };
    let optional = |roots: Vec<&LosslessString>| {
        (!roots.is_empty())
            .then(|| ids(roots).map(|items| v5::IdentifierList { items }))
            .transpose()
    };
    Ok(v5::Status {
        running: ids(roots.running)?,
        attention: ids(roots.attention)?,
        outstanding: optional(roots.outstanding)?,
        failed: optional(roots.failed)?,
        lost: optional(roots.lost)?,
        details: (!details.is_empty()).then_some(v5::AttentionList { items: details }),
    })
}

fn needs_someone(last: &v5::Status, next: &v5::Status) -> bool {
    last.attention != next.attention
        || last.details != next.details
        || last.failed != next.failed
        || last.lost != next.lost
}

impl Driver {
    pub(super) fn notification_event(&mut self, item: &Item) {
        let soon = Instant::now() + Duration::from_millis(250);
        self.notifications.due = Some(self.notifications.due.map_or(soon, |due| due.min(soon)));
        if let Payload::Durable(event) = &item.payload
            && let Some(name) = event.type_.as_str()
            && [
                "session.execution.",
                "session.step.",
                "session.text.",
                "session.reasoning.",
                "session.tool.",
            ]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            self.notifications.activity_changed = true;
        }
        if let Payload::Durable(event) = &item.payload
            && event.type_.as_str() == Some("session.work.completed.1")
        {
            if self.notifications.live.len() >= SUBSCRIBER_CAPACITY {
                self.notifications.replay();
            } else {
                self.notifications.live.push_back(CompletionKey {
                    session: event.aggregate_id.clone(),
                    event: event.id.clone(),
                    seq: event.seq,
                    created: event.created,
                });
                self.notifications.completion_due = Instant::now();
            }
        }
    }

    pub(super) fn notification_watched(&mut self) {
        self.notifications.due = Some(Instant::now());
    }

    pub(super) fn notification_gap(&mut self) {
        self.notifications.activity_changed = true;
        self.notifications.due = Some(Instant::now());
        self.notifications.replay();
    }

    pub(super) fn notification_finished(&mut self, finished: Finished) {
        match finished {
            Finished::Status(result) => match result {
                Ok(status) => {
                    let observed = self.observed();
                    let repeated = self.notifications.last_status.as_ref() == Some(&status);
                    if repeated
                        && (!observed
                            || !self.notifications.activity_changed
                            || status.running.is_empty())
                    {
                        self.notifications.activity_changed = false;
                        return;
                    }
                    let spacing = if repeated {
                        Some(ACTIVITY_SPACING)
                    } else if !observed
                        && self
                            .notifications
                            .last_status
                            .as_ref()
                            .is_some_and(|last| !needs_someone(last, &status))
                    {
                        Some(UNOBSERVED_STATUS_SPACING)
                    } else {
                        None
                    };
                    let next = spacing
                        .zip(self.notifications.status_sent)
                        .map(|(spacing, sent)| sent + spacing);
                    if let Some(next) = next.filter(|next| *next > Instant::now()) {
                        self.notifications.due = Some(next);
                        return;
                    }
                    if let Err(error) = self.notification(v5::control::Kind::Status(status.clone()))
                    {
                        tracing::debug!(?error, "remote status delivery deferred");
                        self.notifications
                            .due
                            .get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
                    } else {
                        self.notifications.activity_changed = false;
                        self.notifications.status_sent = Some(Instant::now());
                        self.notifications.last_status = Some(status);
                    }
                }
                Err(error) => {
                    tracing::debug!(?error, "remote status read deferred");
                    self.notifications
                        .due
                        .get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
                }
            },
            Finished::Completions(result) => {
                if std::mem::take(&mut self.notifications.restart_baseline) {
                    return;
                }
                let baseline = self.notifications.baseline;
                let settled = result.and_then(|page| {
                    if baseline || !page.items.is_empty() {
                        if baseline {
                            let seen: BTreeSet<_> =
                                page.items.iter().map(|item| item.id.as_str()).collect();
                            self.notifications.live.retain(|key| {
                                key.event.as_str().is_none_or(|id| !seen.contains(id))
                            });
                        }
                        self.notification(v5::control::Kind::Completions(v5::Completions {
                            items: audible(page.items, self.notifications.older_peer),
                            more: page.next.is_some(),
                        }))?;
                    }
                    Ok(page.next)
                });
                match settled {
                    Ok(next) => {
                        self.notifications.baseline = next.is_some();
                        self.notifications.after = next;
                        self.notifications.completion_due = Instant::now();
                    }
                    Err(error) => {
                        tracing::debug!(?error, "remote completion replay deferred");
                        if !baseline {
                            self.notifications.replay();
                        }
                        self.notifications.completion_due = Instant::now() + Duration::from_secs(1);
                    }
                }
            }
        }
    }

    fn notification(&mut self, kind: v5::control::Kind) -> Result<(), Error> {
        let body = v5::frame::Body::Control(v5::Control { kind: Some(kind) });
        self.machine
            .enqueue(
                body.clone(),
                self.reserve(v5::LedgerClass::Normal, body),
                self.now(),
            )
            .map_err(protocol_error)
    }
}

fn completion_page(core: &Core, after: Option<session::Id>) -> Result<CompletionRead, Error> {
    let reader = completion::Completion::new(core.sessions.clone(), core.execution.jobs().clone());
    let page = reader
        .latest(completion::Page {
            after,
            limit: v5::CollectionLimit::CompletionsItemsMaxCount as usize,
        })
        .map_err(|_| Error::Transport)?;
    let items = page
        .data
        .iter()
        .map(|item| {
            let info = core
                .sessions
                .get(&item.session_id)
                .map_err(|_| Error::Transport)?
                .ok_or(Error::Transport)?;
            receipt(item.id.as_lossless(), item.seq, item.created, &info)
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(CompletionRead {
        items,
        next: page.next,
    })
}

fn live_completions(core: &Core, keys: Vec<CompletionKey>) -> Result<CompletionRead, Error> {
    let mut items = Vec::new();
    for key in keys {
        let id = session::Id::new(key.session).map_err(|_| Error::Transport)?;
        if let Some(info) = core.sessions.get(&id).map_err(|_| Error::Transport)?
            && info.parent_id.is_none()
        {
            items.push(receipt(&key.event, key.seq, key.created, &info)?);
        }
    }
    address(core, &mut items);
    Ok(CompletionRead { items, next: None })
}

fn receipt(
    id: &LosslessString,
    seq: i64,
    created: i64,
    info: &session::Info,
) -> Result<v5::Completion, Error> {
    if !(0..=9_007_199_254_740_991).contains(&seq)
        || !(-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&created)
    {
        return Err(Error::Transport);
    }
    Ok(v5::Completion {
        id: id.to_utf8().map_err(|_| Error::Transport)?,
        sequence: seq as u64,
        created_ms: created,
        session_id: info
            .id
            .as_lossless()
            .to_utf8()
            .map_err(|_| Error::Transport)?,
        title: alert_title(&convert::readable(&info.title)).map(|title| convert::text(&title)),
        coordinator_session_ids: Vec::new(),
        audience: None,
    })
}

fn audible(mut items: Vec<v5::Completion>, older_peer: bool) -> Vec<v5::Completion> {
    if older_peer {
        items.retain(|item| {
            !item
                .audience
                .as_ref()
                .is_some_and(|audience| audience.muted)
        });
    }
    items
}

fn audience(value: ycoding_core::coordination::recipients::Audience) -> Option<v5::NoticeAudience> {
    (value.muted || !value.excluded.is_empty()).then_some(v5::NoticeAudience {
        muted: value.muted,
        excluded_subscription_ids: value.excluded,
    })
}

fn address(core: &Core, items: &mut [v5::Completion]) {
    for item in items {
        item.audience = core
            .coordination
            .audience(&item.session_id, "completion")
            .and_then(audience);
    }
}

fn alert_title(value: &str) -> Option<String> {
    let clean = value
        .chars()
        .map(|point| {
            if point.is_control()
                || matches!(point, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
            {
                ' '
            } else {
                point
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if clean.is_empty() {
        return None;
    }
    let limit = v5::CodePointLimit::AttentionDetailTitleMaxCodepoints as usize;
    if clean.chars().count() <= limit {
        return Some(clean);
    }
    Some(format!(
        "{}…",
        clean.chars().take(limit - 1).collect::<String>().trim_end()
    ))
}

#[cfg(test)]
mod tests {
    use super::{Error, alert_title, audible, compute_status, v5};

    #[test]
    fn an_older_relay_is_not_sent_completion_notices_the_project_muted() {
        let notices = || {
            vec![
                v5::Completion {
                    audience: Some(v5::NoticeAudience {
                        muted: true,
                        excluded_subscription_ids: Vec::new(),
                    }),
                    ..Default::default()
                },
                v5::Completion::default(),
            ]
        };
        assert_eq!(audible(notices(), true), vec![v5::Completion::default()]);
        assert_eq!(audible(notices(), false).len(), 2);
    }

    #[compio::test]
    async fn status_bounds_reject_overflow_instead_of_truncating() {
        let fixture = crate::production::tests::fixture("{}", "{}");
        let sessions = fixture.sessions();
        let mut index = (*sessions.index_snapshot().unwrap()).clone();
        let activity = std::sync::Arc::make_mut(&mut index.activity);
        for id in 0..500 {
            activity.running_roots.insert(format!("ses_{id:03}").into());
        }
        assert_eq!(compute_status(&index).unwrap().running.len(), 500);
        std::sync::Arc::make_mut(&mut index.activity)
            .running_roots
            .insert("ses_500".into());
        assert_eq!(compute_status(&index), Err(Error::Transport));
    }

    #[test]
    fn titles_are_trimmed_bounded_and_free_of_controls_and_bidi() {
        assert_eq!(
            alert_title("\u{202e}\n\u{feff} Test\t value \u{2067}"),
            Some("Test value".into())
        );
        assert_eq!(alert_title("\u{85}\u{feff}"), None);
        assert_eq!(alert_title(&"🦀".repeat(120)).unwrap().chars().count(), 120);
        assert_eq!(
            alert_title(&"🦀".repeat(121)).unwrap(),
            format!("{}…", "🦀".repeat(119))
        );
    }
}
