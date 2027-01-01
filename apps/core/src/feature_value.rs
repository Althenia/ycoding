mod comparison;
mod context;
mod outcomes;
mod requests;

pub use comparison::{discovery_comparison, lesson_comparison, trial_comparison};

use crate::{
    harness::{Ledger, ledger::Comparison},
    session::refinement,
};
use arc_swap::ArcSwap;
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError, Weak},
};
use ycoding_schema::DomainEncode;
use ycoding_schema::{
    LosslessString,
    feature_value::{MAX_RECEIPT, MAX_ROWS, Report, Row},
    schema::NonNegativeInt,
};
use ycoding_store::{
    AnalyticsPrivacyFence, Client, KeyPart, Snapshot, TableSpec, Versions,
    analytics::UsageData,
    resources::{self, ConsentTable, UsageAnalyticsRequestTable},
    session::{AdmissionReceiptTable, MessageTable, PendingTable, TaskTable},
    tuple_key,
};

const INVENTORY: &str = include_str!("../../../specs/feature-inventory-runtime.tsv");
const DAY: i64 = 86_400_000;

struct Feature {
    label: &'static str,
    version: NonNegativeInt,
    coverage: &'static str,
    trigger: &'static str,
}

static FEATURES: LazyLock<BTreeMap<&str, Feature>> = LazyLock::new(|| {
    INVENTORY
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let id = fields.next()?;
            if !matches!(
                id.split_once('.')?.0,
                "service"
                    | "analytics"
                    | "learning"
                    | "inference"
                    | "team"
                    | "run"
                    | "tool"
                    | "goal"
                    | "route"
                    | "media"
                    | "action"
            ) {
                return None;
            }
            Some((
                id,
                Feature {
                    label: fields.next()?,
                    version: NonNegativeInt::new(fields.next()?.parse().ok()?).ok()?,
                    coverage: fields.next()?,
                    trigger: fields.next()?,
                },
            ))
        })
        .collect()
});

fn count(value: u64) -> Option<NonNegativeInt> {
    NonNegativeInt::new(i64::try_from(value).ok()?).ok()
}

fn row(id: &str, basis: &str, unit: &str, receipt: impl Into<LosslessString>) -> Option<Row> {
    let feature = FEATURES.get(id)?;
    let receipt = receipt.into();
    if receipt.len() > MAX_RECEIPT {
        return None;
    }
    Some(Row {
        id: id.into(),
        label: feature.label.into(),
        version: feature.version,
        coverage: feature.coverage.into(),
        status: "insufficient_evidence".into(),
        basis: basis.into(),
        unit: unit.into(),
        receipt,
        observations: None,
        eligible: None,
        assigned: None,
        attempted: None,
        exposed: None,
        verified: None,
        failed: None,
        cancelled: None,
        pending: None,
        unknown: None,
        logical: None,
        physical: None,
        reported: None,
        priced: None,
        fallback: None,
        overlap: None,
        context_tokens: None,
        latency_samples: None,
        p50_ms: None,
        p95_ms: None,
        p99_ms: None,
        known_cost: None,
        cost_per_verified: None,
        effect: None,
        lower: None,
        upper: None,
        reason: None,
        cost_basis: None,
        uncertainty: None,
        provider_id: None,
        model_id: None,
        route: None,
        build: None,
        task_class: None,
        tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        arms: None,
        trend: None,
    })
}

struct Source {
    data: PathBuf,
    owner: Weak<Ledger>,
}

#[derive(Default)]
pub(crate) struct Sources(Mutex<Vec<Source>>);

#[derive(Default)]
pub(crate) struct Learning {
    rows: Vec<Row>,
    owners: Vec<Weak<Ledger>>,
}

impl Learning {
    pub(crate) fn digest(&self) -> Option<[u8; 32]> {
        if self.rows.is_empty() {
            return None;
        }
        let json = ycoding_schema::stringify_json(&self.rows.encode());
        let hash = ring::digest::digest(&ring::digest::SHA256, json.as_bytes());
        Some(hash.as_ref().try_into().expect("SHA-256 output"))
    }

    fn current(&self) -> bool {
        self.owners.iter().all(|owner| owner.strong_count() > 0)
    }

    fn merge(&self, mut report: Report) -> Report {
        if !self.rows.is_empty() {
            report.status = if self
                .rows
                .iter()
                .any(|r| matches!(r.status.as_str(), Some("partial" | "unavailable" | "stale")))
                || report.status.as_str() == Some("partial")
                || report.rows.len() + self.rows.len() > MAX_ROWS
            {
                "partial"
            } else {
                "insufficient_evidence"
            }
            .into();
            report.rows.truncate(MAX_ROWS - self.rows.len());
            report.rows.extend_from_slice(&self.rows);
        }
        report
    }
}

impl Sources {
    pub(crate) fn track(&self, data: &Path, ledger: &Arc<Ledger>) {
        if ledger.usage_key(data).is_none() {
            return;
        }
        let mut active = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        active.retain(|s| s.owner.strong_count() > 0);
        let owner = Arc::downgrade(ledger);
        if active.len() < 32 && !active.iter().any(|s| s.owner.ptr_eq(&owner)) {
            active.push(Source {
                data: data.to_path_buf(),
                owner,
            });
        }
    }

    pub(crate) fn collect(
        &self,
        since: Option<i64>,
        checked: Option<crate::session::runner::success::Window>,
    ) -> Learning {
        let Some(since) = since else {
            return Learning::default();
        };
        let active: Vec<_> = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter_map(|s| Some((s.data.clone(), s.owner.upgrade()?)))
            .collect();
        let Some((data, _)) = active.first() else {
            return Learning::default();
        };
        let mut owners = Vec::new();
        let mut comparison = Comparison::default();
        let mut keys = BTreeSet::new();
        let mut rows = Vec::new();
        for (root, ledger) in &active {
            let Some(key) = ledger.usage_key(data) else {
                continue;
            };
            if root != data || !keys.insert(key) {
                continue;
            }
            owners.push(Arc::downgrade(ledger));
            if ledger.accumulate_since(since, &mut comparison).is_err() {
                comparison.incomplete = true;
            }
        }
        if let Some(value) = lesson_comparison(&comparison) {
            rows.push(value);
        }
        match refinement::latest_discovery(data, &keys, since) {
            Ok(Some(cycle)) => rows.extend(discovery_comparison(&cycle)),
            Ok(None) => {}
            Err(_) => {
                if let Some(mut value) = row(
                    "learning.discovery",
                    "local_paired",
                    "source_check",
                    "Local discovery history unavailable. No effect can be inferred.",
                ) {
                    value.status = "unavailable".into();
                    value.reason = Some("history_unavailable".into());
                    rows.push(value);
                }
            }
        }
        match refinement::latest(data, &keys, since) {
            Ok(Some(latest)) => rows.extend(trial_comparison(&latest)),
            Ok(None) => {}
            Err(_) => {
                if let Some(mut value) = row(
                    "service.harness_trial",
                    "paired_holdout",
                    "held_out_task",
                    "Trial history unavailable; no outcome or cost can be inferred.",
                ) {
                    value.status = "unavailable".into();
                    value.reason = Some("history_unavailable".into());
                    rows.push(value);
                }
            }
        }
        if let Some(summary) =
            checked.and_then(|w| w.summary(&keys, since, chrono::Utc::now().timestamp_millis()))
        {
            rows.extend(comparison::verified_comparison(&summary));
        }
        Learning { rows, owners }
    }
}

pub(crate) struct Publication {
    report: Report,
    privacy: AnalyticsPrivacyFence,
    learning: Learning,
    base: Option<Report>,
}

#[derive(Default)]
pub(crate) struct Cache(ArcSwap<Vec<Arc<Publication>>>);

impl Cache {
    pub(crate) fn contains(
        &self,
        client: &Client,
        revision: &LosslessString,
        as_of: NonNegativeInt,
        learning: &Learning,
    ) -> bool {
        self.0.load().iter().any(|value| {
            &value.report.revision == revision
                && value.report.as_of == as_of
                && value.learning.current()
                && value.learning.rows == learning.rows
                && client.analytics_privacy_current(&value.privacy)
        })
    }

    pub(crate) fn baseline(
        &self,
        client: &Client,
        revision: &LosslessString,
        as_of: NonNegativeInt,
    ) -> Option<Report> {
        let cached = self.0.load();
        let value = cached
            .iter()
            .find(|value| &value.report.revision == revision && value.report.as_of == as_of)?;
        client
            .analytics_privacy_current(&value.privacy)
            .then(|| value.base.as_ref().unwrap_or(&value.report).clone())
    }

    pub(crate) fn get(&self, client: &Client, revision: &LosslessString) -> Option<Report> {
        let cached = self.0.load();
        let value = cached
            .iter()
            .find(|value| &value.report.revision == revision)?;
        let report = value.report.clone();
        if !value.learning.current() {
            return None;
        }
        client
            .analytics_privacy_current(&value.privacy)
            .then_some(report)
    }

    pub(crate) fn get_for(
        &self,
        client: &Client,
        revision: &LosslessString,
        as_of: NonNegativeInt,
    ) -> Option<Report> {
        let cached = self.0.load();
        let value = cached
            .iter()
            .find(|value| &value.report.revision == revision && value.report.as_of == as_of)?;
        let report = value.report.clone();
        if !value.learning.current() {
            return None;
        }
        client
            .analytics_privacy_current(&value.privacy)
            .then_some(report)
    }

    pub(crate) fn stage(
        &self,
        client: &Client,
        data: &UsageData,
        candidate: Candidate,
        reused: Option<Report>,
    ) -> Option<Option<Arc<Vec<Arc<Publication>>>>> {
        let Candidate {
            privacy,
            versions,
            projection,
            learning,
            checked: _,
        } = candidate;
        if !client.versions_current(&versions) || !client.analytics_privacy_current(&privacy) {
            return None;
        }
        let report = match reused {
            Some(report) => Report {
                revision: data.revision.clone(),
                as_of: data.as_of,
                ..report
            },
            None => {
                let Some(report) = projection.finish(data) else {
                    return Some(None);
                };
                report
            }
        };
        let previous = self.0.load();
        let base = (!learning.rows.is_empty()).then(|| report.clone());
        let report = learning.merge(report);
        let mut publications = vec![Arc::new(Publication {
            report,
            privacy,
            learning,
            base,
        })];
        if let Some(last) = previous.first()
            && (last.report.revision != data.revision || last.report.as_of != data.as_of)
            && client.analytics_privacy_current(&last.privacy)
        {
            publications.push(last.clone());
        }
        Some(Some(Arc::new(publications)))
    }

    pub(crate) fn commit(&self, publications: Arc<Vec<Arc<Publication>>>) {
        self.0.store(publications);
    }
}

pub(crate) struct Candidate {
    privacy: AnalyticsPrivacyFence,
    versions: Versions,
    pub(crate) projection: Projection,
    pub(crate) learning: Learning,
    pub(crate) checked: Option<crate::session::runner::success::Window>,
}

impl Candidate {
    pub(crate) fn capture(snapshot: &Snapshot) -> Option<Self> {
        let privacy = snapshot.analytics_privacy_fence()?;
        let versions = ycoding_store::analytics::UsageStageFence::versions(
            snapshot,
            &[
                UsageAnalyticsRequestTable::NAME,
                AdmissionReceiptTable::NAME,
                TaskTable::NAME,
                MessageTable::NAME,
                PendingTable::NAME,
                ConsentTable::NAME,
                resources::RequestTable::NAME,
            ],
        )?;
        let consent = snapshot
            .get::<ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))
            .ok()?;
        let (collection, consent_start) = match consent {
            None => ("undecided", None),
            Some(row) if resources::telemetry_allowed(snapshot, &[]).ok()? => {
                ("enabled", Some(row.decided_at))
            }
            Some(_) => ("disabled", None),
        };
        Some(Self {
            privacy,
            versions,
            learning: Learning::default(),
            checked: consent_start
                .and_then(|_| crate::session::runner::success::Window::read(snapshot)),
            projection: Projection {
                collection,
                consent_start,
                ..Default::default()
            },
        })
    }
}

#[derive(Default)]
pub(crate) struct Projection {
    collection: &'static str,
    pub(crate) consent_start: Option<i64>,
    range: Option<(i64, i64)>,
    pub(crate) skipped: u64,
    requests: BTreeMap<&'static str, requests::Totals>,
    context: context::Context,
    outcomes: outcomes::Outcomes,
}

impl Projection {
    fn observe(&mut self, time: i64) {
        self.range = Some(
            self.range
                .map_or((time, time), |(from, to)| (from.min(time), to.max(time))),
        );
    }

    fn finish(mut self, data: &UsageData) -> Option<Report> {
        let provider = self.requests.remove("service.provider").unwrap_or_default();
        let legacy = provider.legacy;
        let unknown = self.context.unknown();
        let mut partial = self.skipped > 0 || unknown > 0 || provider.partial();
        let mut rows = vec![provider.finish("service.provider", self.skipped)?];
        rows.extend(self.context.rows(legacy)?);
        let mut telemetry = row(
            "analytics.telemetry",
            "collection",
            "client_sample",
            "Client latency belongs to telemetry.list, not provider accounting.",
        )?;
        if self.collection != "enabled" {
            telemetry.status = "disabled".into();
            telemetry.reason = Some(
                if self.collection == "undecided" {
                    "consent_undecided"
                } else {
                    "collection_disabled"
                }
                .into(),
            );
        } else {
            telemetry.status = "unavailable".into();
            telemetry.reason = Some("separate_retention_window".into());
        }
        rows.push(telemetry);
        for (id, totals) in self.requests {
            rows.push(totals.finish(id, 0)?);
        }
        self.outcomes.append(&mut rows)?;
        if rows.len() > MAX_ROWS {
            partial = true;
            rows.truncate(MAX_ROWS);
        }
        let status = if partial {
            "partial"
        } else if self.range.is_none() {
            "no_observations"
        } else if legacy != 0 {
            "legacy"
        } else {
            "insufficient_evidence"
        };
        Some(Report {
            scope: "backend".into(),
            status: status.into(),
            collection: self.collection.into(),
            revision: data.revision.clone(),
            as_of: data.as_of,
            legacy: count(legacy)?,
            unknown: count(unknown)?,
            rows,
            from: self
                .range
                .and_then(|(from, _)| NonNegativeInt::new(from).ok()),
            to: self.range.and_then(|(_, to)| NonNegativeInt::new(to).ok()),
            dropped_samples: None,
        })
    }
}
