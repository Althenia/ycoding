pub mod approvals;
mod comparison;
pub mod component;
pub mod engine;
pub mod event;
pub mod evidence;
pub mod experience;
pub mod memory;
pub mod probe;
#[cfg(target_os = "linux")]
pub mod resources;
pub mod rules;
pub mod service;
pub mod settings;
pub mod store;
pub mod version;

pub(crate) use comparison::prune_comparisons;
pub use comparison::validate_comparison_report;
pub use component::{Component, Mode, Origin, Stage};
pub use engine::{Engine, Parts};
pub use event::{Detail, Event};
pub use evidence::{Evidence, Observation};
pub use experience::{Applicability, Basis, Change, Experience, Strategy};
pub use memory::MemoryExperiences;
pub use probe::{
    Budget, Candidate, Completion, Composition, Contrast, EvaluationBasis, Execution,
    FixtureOutcome, Outcome, Replay, Signal, Task,
};
pub use service::{
    Controller, Error, Events, Experiences, Pending, Prepared, PriorEvidence, Prober, Proposer,
    Reflection, Versions,
};
pub use settings::Settings;
pub use store::FileVersions;
pub use version::{Ceiling, Edit, Harness, Item, Op, Version, VersionId};

/// Reserved for a literal replacement of the global instruction source.
pub const CANONICAL_AGENTS: &str = "canonical:user:AGENTS.md";
