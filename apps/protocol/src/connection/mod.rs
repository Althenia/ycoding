mod budgets;
mod events;
mod ledger;
mod reservation;
mod state;
pub use budgets::Budgets;
pub use events::{event_frame_bytes, event_reservation_bytes};
pub use ledger::{Ledger, LedgerError};
pub use reservation::{ReservationBudget, SharedReservation};
pub trait EventCapacity {
    fn available(&self, limit: u64) -> u64;
    fn reserve(&self, limit: u64, bytes: u64) -> bool;
    fn release(&self, bytes: u64);
}
pub const PONG_TIMEOUT_MS: u64 = 5_000;
pub const RELAY_PONG_TIMEOUT_MS: u64 = 15_000;

pub use state::{
    Close, Config, Connection, Decision, Direction, EventMetadata, Incoming, Outcome,
    PingTimeoutBacklog, Prepared, ProtocolError, RelayInterestDelta, Stats, mutation_lane,
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RequestPriority {
    Ordinary,
    Intent,
    Decision,
}

pub fn independent_session_decision(name: &str) -> bool {
    matches!(
        name,
        "session.permission.reply"
            | "session.permission.reject"
            | "session.guardrail.request.reply"
            | "session.guardrail.request.cancel"
            | "session.guardrail.request.retry"
            | "session.question.reply"
            | "session.question.reject"
            | "session.subagent.answer"
            | "session.review.decide"
            | "session.autonomy.set"
            | "session.interaction.resume"
            | "session.interaction.stop"
            | "session.interaction.control"
            | "session.interrupt"
            | "session.turn.interrupt"
            | "session.remove"
            | "session.subagent.removeFinished"
            | "session.archive"
            | "session.unarchive"
            | "session.subagent.cancel"
            | "session.subagent.control"
            | "session.team.shell.kill"
            | "session.subagent.message"
            | "session.subagent.resume"
            | "session.team.shell.control"
            | "shell.remove"
            | "coordination.detach"
            | "coordination.delete"
    )
}

pub fn request_priority(name: &str) -> RequestPriority {
    match name {
        "session.permission.reply"
        | "session.permission.reject"
        | "session.guardrail.request.reply"
        | "session.guardrail.request.cancel"
        | "session.guardrail.request.retry"
        | "session.question.reply"
        | "session.question.reject"
        | "session.subagent.answer"
        | "session.form.reply"
        | "session.form.cancel"
        | "session.review.decide"
        | "session.autonomy.set"
        | "session.interaction.resume"
        | "session.interaction.stop"
        | "session.interaction.control"
        | "session.interrupt"
        | "session.remove"
        | "session.subagent.removeFinished"
        | "session.archive"
        | "session.unarchive"
        | "session.subagent.cancel"
        | "session.subagent.control"
        | "session.team.shell.kill"
        | "session.subagent.message"
        | "session.subagent.resume"
        | "session.team.shell.control"
        | "shell.remove"
        | "coordination.detach"
        | "coordination.delete"
        | "session.turn.interrupt" => RequestPriority::Decision,
        "session.switchModel"
        | "session.switchAgent"
        | "session.subagent.switchModel"
        | "session.prompt"
        | "session.command"
        | "session.turn.start"
        | "session.turn.steer"
        | "session.pending.edit"
        | "session.pending.steer"
        | "session.pending.remove" => RequestPriority::Intent,
        _ => RequestPriority::Ordinary,
    }
}

#[derive(Default)]
pub struct RequestTurns {
    urgent: u8,
}

impl RequestTurns {
    pub fn record(&mut self, priority: RequestPriority) {
        match priority {
            RequestPriority::Ordinary => self.urgent = 0,
            RequestPriority::Intent => {
                self.urgent = self.urgent.saturating_add(1);
            }
            RequestPriority::Decision => {}
        }
    }

    pub fn rank(&self, priority: RequestPriority) -> u8 {
        match priority {
            RequestPriority::Decision => 3,
            RequestPriority::Ordinary if self.urgent >= 4 => 2,
            RequestPriority::Intent => 1,
            RequestPriority::Ordinary => 0,
        }
    }
}

#[test]
fn deletion_and_interrupts_use_independent_control_capacity() {
    for operation in [
        "session.remove",
        "session.archive",
        "session.unarchive",
        "session.interrupt",
        "session.turn.interrupt",
        "session.subagent.cancel",
        "session.subagent.control",
        "session.team.shell.kill",
        "session.subagent.message",
        "session.subagent.resume",
        "session.team.shell.control",
        "shell.remove",
        "coordination.detach",
        "coordination.delete",
    ] {
        assert_eq!(request_priority(operation), RequestPriority::Decision);
        assert!(independent_session_decision(operation));
    }
    for operation in ["session.prompt", "session.switchModel", "session.rename"] {
        assert!(!independent_session_decision(operation));
    }
}

#[test]
fn autonomy_set_is_independent_decision_and_decisions_never_yield() {
    assert_eq!(
        request_priority("session.autonomy.set"),
        RequestPriority::Decision
    );
    assert!(independent_session_decision("session.autonomy.set"));

    let mut turns = RequestTurns::default();
    for _ in 0..10 {
        turns.record(RequestPriority::Decision);
    }
    assert!(
        turns.rank(RequestPriority::Decision) > turns.rank(RequestPriority::Ordinary),
        "decisions must never yield to ordinary traffic"
    );
    assert!(
        turns.rank(RequestPriority::Decision) > turns.rank(RequestPriority::Intent),
        "decisions must never yield to intent traffic"
    );
}
