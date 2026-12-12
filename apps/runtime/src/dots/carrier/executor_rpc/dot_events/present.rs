use super::{MappedEvent, MessengerFuture};
use std::sync::Arc;

const LABEL_LIMIT: usize = 48;
const TOKEN_LIMIT: usize = 48;
const MAX_PHRASES: usize = 3;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoardSummary {
    pub name: String,
    pub revision: u64,
    pub paused: bool,
    pub members: u32,
    pub completed: u32,
    pub failed: u32,
    pub blocked: u32,
    pub running: u32,
    pub queued: u32,
    pub reviews: u32,
}

pub type BoardReader =
    Arc<dyn Fn(String) -> MessengerFuture<'static, Option<BoardSummary>> + Send + Sync>;

pub(super) struct BoardChange {
    pub phrases: Vec<String>,
    pub decision: bool,
    milestone: bool,
}

impl BoardChange {
    pub(super) fn is_unchanged(&self) -> bool {
        self.phrases.is_empty()
    }
}

#[derive(Clone)]
pub(super) struct Presentation {
    pub label: String,
    pub change: String,
    pub next: Option<String>,
    pub actionable: bool,
    pub milestone: bool,
}

impl Presentation {
    pub(super) fn headline(&self) -> String {
        format!("{}: {}", self.label, self.change)
    }

    pub(super) fn compact(&self) -> String {
        match &self.next {
            Some(next) => format!("{}\nNext: {next}", self.headline()),
            None => self.headline(),
        }
    }

    pub(super) fn with_references(&self, event: &MappedEvent, seq: u64) -> String {
        if self.next.is_none() {
            return self.compact();
        }
        let mut parts = Vec::new();
        if event.name == "coordination.updated" {
            if let Some(group) = &event.item_id {
                parts.push(format!("group {group}"));
            }
        } else {
            if let Some(session) = &event.session_id {
                parts.push(format!("session {session}"));
            }
            if let Some(request) = &event.request_id {
                parts.push(format!("request {request}"));
            }
            if let Some(item) = &event.item_id {
                parts.push(format!("item {item}"));
            }
            if let Some(task) = event
                .task_id
                .as_ref()
                .filter(|task| Some(*task) != event.session_id.as_ref())
            {
                parts.push(format!("task {task}"));
            }
        }
        if parts.is_empty() {
            return self.compact();
        }
        format!("{}\nRef #{seq}: {}.", self.compact(), parts.join(", "))
    }
}

pub(super) fn clean(value: &str, limit: usize) -> String {
    let collapsed = value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= limit {
        return collapsed;
    }
    let mut shortened = collapsed.chars().take(limit - 1).collect::<String>();
    shortened.push('…');
    shortened
}

pub(super) fn label(title: Option<&str>, fallback: &str) -> String {
    title
        .map(|title| clean(title, LABEL_LIMIT))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn token(value: Option<&str>) -> Option<&str> {
    value.filter(|value| {
        !value.is_empty()
            && value.len() <= TOKEN_LIMIT
            && value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
    })
}

fn decide(verb: &str, tool: &str) -> Option<String> {
    Some(format!("{verb} with {tool}; this event approves nothing."))
}

fn inspect(verb: &str, tool: &str) -> Option<String> {
    Some(format!("{verb} with {tool}."))
}

pub(super) fn describe(event: &MappedEvent, label: String) -> Presentation {
    let pending = matches!(event.state.as_str(), "pending" | "escalated");
    let (change, next, actionable): (String, Option<String>, bool) =
        match (event.name, event.state.as_str()) {
            ("session.question.changed", _) if pending => (
                "waiting for an answer".into(),
                decide("answer it", "session_question_reply"),
                true,
            ),
            ("session.question.changed", "deferred") => (
                "question deferred to review".into(),
                decide("decide it", "session_review_decide"),
                true,
            ),
            ("session.question.changed", "resolved") => ("question answered".into(), None, false),
            ("session.question.changed", _) => ("question closed".into(), None, false),
            ("session.guardrail.changed", _) if pending => (
                "waiting for a guardrail decision".into(),
                decide("decide it", "session_guardrail_reply"),
                true,
            ),
            ("session.guardrail.changed", "deferred") => (
                "guardrail review deferred".into(),
                decide("decide it", "session_review_decide"),
                true,
            ),
            ("session.guardrail.changed", "resolved") => {
                ("guardrail decision recorded".into(), None, false)
            }
            ("session.guardrail.changed", _) => ("guardrail review closed".into(), None, false),
            ("session.permission.changed", _) if pending => (
                "waiting for a permission decision".into(),
                decide("answer it", "session_permission_reply"),
                true,
            ),
            ("session.permission.changed", "deferred") => (
                "permission deferred to review".into(),
                decide("decide it", "session_review_decide"),
                true,
            ),
            ("session.permission.changed", "resolved") => {
                ("permission answered".into(), None, false)
            }
            ("session.permission.changed", _) => ("permission request closed".into(), None, false),
            ("session.form.changed", _) if pending => (
                if event.is_question_form {
                    "waiting for an answer".into()
                } else {
                    "waiting for form input".into()
                },
                decide("answer it", "session_form_reply"),
                true,
            ),
            ("session.form.changed", "deferred") => (
                "form deferred to review".into(),
                decide("decide it", "session_review_decide"),
                true,
            ),
            ("session.form.changed", "resolved") => ("form answered".into(), None, false),
            ("session.form.changed", _) => ("form closed".into(), None, false),
            ("session.review.changed", "deferred") => (
                "waiting for a review decision".into(),
                decide("decide it", "session_review_decide"),
                true,
            ),
            ("session.review.changed", "resolved") => ("review decided".into(), None, false),
            ("session.review.changed", _) => ("review withdrawn".into(), None, false),
            ("session.task.updated", "question_asked")
                if event.reason.as_deref() == Some("deferred") =>
            {
                (
                    "subagent question deferred to review".into(),
                    decide("decide it", "session_review_decide"),
                    true,
                )
            }
            ("session.task.updated", "question_asked") => (
                "subagent is waiting for an answer".into(),
                decide("answer it", "session_subagent_answer"),
                true,
            ),
            ("session.task.updated", "blocked") => (
                match token(event.reason.as_deref()) {
                    Some(reason) => format!("subagent launch blocked ({reason})"),
                    None => "subagent launch blocked".into(),
                },
                inspect("inspect it", "session_family_activity"),
                true,
            ),
            ("session.task.updated", "failed" | "lost") => (
                format!("subagent {}", event.state),
                inspect("inspect it", "session_family_activity"),
                true,
            ),
            ("session.task.updated", state) => {
                (format!("subagent {}", state.replace('_', " ")), None, false)
            }
            ("session.status", "idle") => (
                "idle (not a completion)".into(),
                inspect("check outstanding work", "session_outstanding"),
                false,
            ),
            ("session.status", _) => (
                match token(event.category.as_deref()) {
                    Some(category) => format!("retrying ({category})"),
                    None => "retrying".into(),
                },
                None,
                false,
            ),
            ("session.autonomy.updated", state) => (
                match state {
                    "failed" => "goal request failed".into(),
                    state => format!("goal is {state}"),
                },
                inspect("inspect it", "session_autonomy_get"),
                true,
            ),
            ("session.progress", _) => ("started".into(), None, false),
            ("session.completed", _) => (
                "completed".into(),
                inspect("read the reply", "session_messages"),
                false,
            ),
            ("session.error", state) => (
                match token(event.category.as_deref()) {
                    Some(category) => format!("{state} ({category})"),
                    None => state.to_owned(),
                },
                inspect("inspect it", "session_snapshot"),
                true,
            ),
            ("coordination.updated", _) => ("board updated".into(), None, false),
            _ => ("updated".into(), None, false),
        };
    Presentation {
        label,
        change,
        next,
        actionable,
        milestone: false,
    }
}

fn tasks(count: u32, verb: &str) -> String {
    format!("{count} task{} {verb}", if count == 1 { "" } else { "s" })
}

pub(super) fn board_change(previous: Option<&BoardSummary>, next: &BoardSummary) -> BoardChange {
    let mut phrases = Vec::new();
    let mut decision = false;
    match previous {
        None => {
            if next.reviews > 0 {
                phrases.push("waiting for a decision".to_owned());
                decision = true;
            } else if next.paused {
                phrases.push("paused".to_owned());
            } else {
                phrases.push("board updated".to_owned());
            }
        }
        Some(previous) => {
            if next.paused != previous.paused {
                phrases.push(if next.paused { "paused" } else { "resumed" }.to_owned());
            }
            if next.reviews > previous.reviews {
                phrases.push("waiting for a decision".to_owned());
                decision = true;
            } else if next.reviews == 0 && previous.reviews > 0 {
                phrases.push("decisions resolved".to_owned());
            }
            for (now, before, verb) in [
                (next.failed, previous.failed, "failed"),
                (next.blocked, previous.blocked, "blocked"),
                (next.completed, previous.completed, "completed"),
                (next.running, previous.running, "started"),
            ] {
                if now > before {
                    phrases.push(tasks(now - before, verb));
                }
            }
            if next.members != previous.members {
                phrases.push("members updated".to_owned());
            }
            if phrases.is_empty() && next.revision != previous.revision {
                phrases.push("project settings updated".to_owned());
            }
        }
    }
    phrases.truncate(MAX_PHRASES);
    let milestone = previous.is_some_and(|p| {
        next.completed > p.completed
            || next.failed > p.failed
            || next.blocked > p.blocked
            || (p.paused && !next.paused)
    });
    BoardChange {
        phrases,
        decision,
        milestone,
    }
}

pub(super) fn board_presentation(label: String, change: &BoardChange) -> Presentation {
    Presentation {
        label,
        change: change.phrases.join(", "),
        next: change
            .decision
            .then(|| decide("open the board", "coordination_board"))
            .flatten(),
        actionable: change.decision,
        milestone: change.milestone,
    }
}
