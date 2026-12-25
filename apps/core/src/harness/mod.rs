pub mod approvals;
mod comparison;
pub mod engine;
pub mod ledger;
#[cfg(target_os = "linux")]
pub mod resources;
mod restore;
pub mod signal;

pub(crate) use comparison::prune_comparisons;
pub use comparison::validate_comparison_report;
pub use engine::{Engine, Error, Event, Events, Pending, Reflector};
pub use ledger::{Arm, Draft, Entry, Ledger, Restored, State, Status, repositories};
pub use signal::{Kind, Trigger};

/// Reserved for a literal replacement of the global instruction source.
pub const CANONICAL_AGENTS: &str = "canonical:user:AGENTS.md";
