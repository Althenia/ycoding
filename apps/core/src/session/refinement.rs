mod budget;
mod discovery;
mod dispatch;
mod evidence;
mod plan;
mod recovery;
mod task;

pub use budget::{
    Ticket, cancel, learning, lineage, load_prior, results, revert_learning, rollback,
};
pub(crate) use budget::{latest, latest_discovery};
pub use discovery::{Cycle, Learning, discover};
pub use dispatch::{Runtime, run};
pub use evidence::{Disposition, Lineage, Prior};
pub use plan::{Guidance, Proposal};
pub use recovery::{Owner, begin_owner, recover};
pub use task::Task;

use super::prompt_cache::sha256 as digest;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Disabled,
    Adaptive,
    Parallel,
    Sequential,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    pub mode: Mode,
    pub steps: u32,
    pub max_concurrency: u32,
    pub max_depth: u32,
    pub max_tokens: u64,
    pub max_latency_ms: u64,
    pub min_signals: u32,
    pub recall_limit: u32,
    pub max_items: u32,
    pub max_item_bytes: u32,
    pub max_attempts: u32,
    pub max_cost_microusd: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            mode: Mode::Disabled,
            steps: 2,
            max_concurrency: 2,
            max_depth: 2,
            max_tokens: 32_768,
            max_latency_ms: 120_000,
            min_signals: 1,
            recall_limit: 2,
            max_items: 2,
            max_item_bytes: 256,
            max_attempts: 8,
            max_cost_microusd: 1_000_000,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    Disabled,
    Cancelled,
    Interrupted,
    Busy,
    NotRepository,
    UnsafeInput,
    UnsupportedTask,
    InvalidLimits,
    InsufficientSignals,
    AttemptLimit,
    TokenLimit,
    TimeLimit,
    ConcurrencyLimit,
    SpendLimit,
    QuotaLimit,
    Pressure,
    Storage,
    Stale,
    Scope,
    InvalidPrior,
    InvalidProposal,
    ModelUnavailable,
    UnsupportedRoute,
    NoPrice,
    MissingUsage,
    MissingReceipt,
    ProviderFailed,
    RepeatedOwner,
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = serde_json::to_value(self).map_err(|_| std::fmt::Error)?;
        f.write_str(value.as_str().ok_or(std::fmt::Error)?)
    }
}

impl std::error::Error for Stop {}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arm {
    Baseline,
    General,
    Domain,
    Composed,
    HeldOutBaseline,
    HeldOutComposed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Probe {
    pub arm: Arm,
    pub guidance: Vec<Guidance>,
    pub verified: Option<bool>,
    pub receipt: Option<String>,
    pub attempts: u32,
    pub tokens: Option<u64>,
    pub cost_microusd: Option<i64>,
    pub elapsed_ms: Option<u64>,
    pub stop: Option<Stop>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Summary {
    pub id: String,
    pub repository: String,
    pub task_id: String,
    pub held_out_id: String,
    pub snapshot: String,
    pub graph_key: String,
    pub model_key: String,
    pub tool_key: String,
    pub prior_revision: Option<String>,
    pub evidence_revision: Option<String>,
    pub cancellation_requested: bool,
    pub recovered: bool,
    pub prior_changed_order: bool,
    pub canary_revision: Option<String>,
    pub limits: Limits,
    pub started_ms: i64,
    pub finished_ms: Option<i64>,
    pub stop: Option<Stop>,
    pub guidance: Vec<Guidance>,
    pub proposals: Vec<Proposal>,
    pub probes: Vec<Probe>,
    pub attempts: u32,
    pub tokens: Option<u64>,
    pub cost_microusd: Option<i64>,
    pub in_flight: u32,
    pub reserved_tokens: u64,
    pub reserved_microusd: u64,
    pub elapsed_ms: u64,
    pub depth: u32,
    pub max_in_flight: u32,
    pub held_out_fresh: bool,
    pub incumbent_retained: bool,
    pub decision: Option<Disposition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_checks: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_key: Option<String>,
}

impl Summary {
    pub fn json(&self) -> String {
        serde_json::to_string(self).expect("finite bounded refinement measurements")
    }
}

pub struct Report(Summary);

impl Report {
    pub fn summary(&self) -> &Summary {
        &self.0
    }
    pub fn json(&self) -> String {
        self.0.json()
    }
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
