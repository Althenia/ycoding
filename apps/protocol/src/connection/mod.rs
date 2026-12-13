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
