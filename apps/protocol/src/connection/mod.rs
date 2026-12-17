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
pub use state::{
    Close, Config, Connection, Decision, Direction, EventMetadata, Incoming, Outcome, Prepared,
    ProtocolError, RelayInterestDelta, Stats, mutation_lane,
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
            | "session.interaction.resume"
            | "session.interaction.stop"
            | "session.interaction.control"
            | "session.interrupt"
            | "session.turn.interrupt"
            | "session.remove"
            | "session.subagent.cancel"
            | "session.team.shell.kill"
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
        | "session.interaction.resume"
        | "session.interaction.stop"
        | "session.interaction.control"
        | "session.interrupt"
        | "session.remove"
        | "session.subagent.cancel"
        | "session.team.shell.kill"
        | "shell.remove"
        | "coordination.detach"
        | "coordination.delete"
        | "session.turn.interrupt" => RequestPriority::Decision,
        "session.switchModel"
        | "session.switchAgent"
        | "session.subagent.switchModel"
        | "session.prompt"
        | "session.command"
        | "session.autonomy.set"
        | "session.turn.start"
        | "session.turn.steer"
        | "session.pending.steer"
        | "session.pending.remove" => RequestPriority::Intent,
        _ => RequestPriority::Ordinary,
    }
}

#[derive(Default)]
pub struct RequestTurns {
    urgent: u8,
    decisions: u8,
}

impl RequestTurns {
    pub fn record(&mut self, priority: RequestPriority) {
        match priority {
            RequestPriority::Ordinary => self.urgent = 0,
            RequestPriority::Intent => {
                self.urgent = self.urgent.saturating_add(1);
                self.decisions = 0;
            }
            RequestPriority::Decision => {
                self.urgent = self.urgent.saturating_add(1);
                self.decisions = self.decisions.saturating_add(1);
            }
        }
    }

    pub fn rank(&self, priority: RequestPriority) -> u8 {
        match priority {
            RequestPriority::Ordinary if self.urgent >= 4 => 4,
            RequestPriority::Intent if self.decisions >= 4 => 3,
            RequestPriority::Decision => 2,
            RequestPriority::Intent => 1,
            RequestPriority::Ordinary => 0,
        }
    }
}

#[test]
fn deletion_and_interrupts_use_independent_control_capacity() {
    for operation in [
        "session.remove",
        "session.interrupt",
        "session.turn.interrupt",
        "session.subagent.cancel",
        "session.team.shell.kill",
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
