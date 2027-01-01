use super::{BATCH_SIZE, Delivery, Error};
use crate::{Client, Decimal, Versions};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use ycoding_schema::{
    DomainEncode, JsonValue, LosslessString, ObjectEncoder, model, provider_request,
    schema::NonNegativeInt, usage_anchor,
};

#[derive(Clone)]
pub struct UsagePresentation {
    pub summary: Option<provider_request::Summary>,
    pub reports: Vec<provider_request::Report>,
    pub revision: LosslessString,
    pub as_of: NonNegativeInt,
    pub price_refs: Vec<UsagePriceKey>,
}

pub type UsagePriceKey = (
    LosslessString,
    Option<LosslessString>,
    LosslessString,
    LosslessString,
    Option<LosslessString>,
);

pub const USAGE_PROMOTED: &str = "session.input.promoted.1";
pub const USAGE_REVERTED: &str = "session.revert.committed.1";

pub(crate) fn attribution_event<T: crate::TableSpec>(record: &T::Record) -> bool {
    (record as &dyn std::any::Any)
        .downcast_ref::<crate::session::Event>()
        .is_none_or(|row| matches!(row.type_.as_str(), Some(USAGE_PROMOTED | USAGE_REVERTED)))
}

pub(crate) fn same_usage_session<T: crate::TableSpec>(
    old: Option<&T::Record>,
    new: &T::Record,
) -> bool {
    let Some(old) =
        old.and_then(|row| (row as &dyn std::any::Any).downcast_ref::<crate::session::Session>())
    else {
        return false;
    };
    let Some(new) = (new as &dyn std::any::Any).downcast_ref::<crate::session::Session>() else {
        return false;
    };
    old.id == new.id
        && old.parent_id == new.parent_id
        && old.directory == new.directory
        && old.workspace_id == new.workspace_id
        && old.project_id == new.project_id
        && old.time_created == new.time_created
        && old.usage_pruned_through == new.usage_pruned_through
}

pub struct UsageData {
    pub revision: LosslessString,
    pub source_revision: String,
    pub as_of: NonNegativeInt,
    pub(super) aggregates: Arc<UsageAggregates>,
    pub(super) feature_digest: Option<[u8; 32]>,
}

impl std::ops::Deref for UsageData {
    type Target = UsageAggregates;
    fn deref(&self) -> &Self::Target {
        &self.aggregates
    }
}

#[derive(Default)]
pub struct UsageAggregates {
    pub(super) digests: Option<(String, String)>,
    pub range: Option<(i64, i64)>,
    pub hints: BTreeMap<String, UsageHint>,
    pub prices: BTreeMap<UsagePriceKey, UsageCosts>,
    pub corrections: BTreeMap<Vec<u8>, UsageCorrection>,
    pub buckets: BTreeMap<(LosslessString, i64, LosslessString), BTreeSet<i64>>,
    pub sessions: BTreeMap<LosslessString, UsageSession>,
    pub tasks: BTreeMap<LosslessString, UsageTask>,
    pub projects: BTreeMap<LosslessString, (Option<LosslessString>, LosslessString)>,
    pub representatives: BTreeMap<(LosslessString, LosslessString), UsageRepresentative>,
    pub cost_scopes: BTreeMap<LosslessString, UsageCostScope>,
    pub cost_prompts: BTreeMap<(LosslessString, LosslessString), UsageCostPrompt>,
}

#[derive(Clone, Default)]
pub struct UsageCost {
    pub requests: i64,
    pub tokens: [Decimal; 5],
    pub known: Decimal,
    pub priced: i64,
    pub partial: i64,
    pub unpriced: i64,
    pub catalog: bool,
}

#[derive(Clone, Default)]
pub struct UsageCostUnit {
    pub total: UsageCost,
    pub main: UsageCost,
    pub children: UsageCost,
    pub helpers: BTreeMap<LosslessString, UsageCost>,
}

pub struct UsageCostScope {
    pub unit: Arc<UsageCostUnit>,
    pub unattributed: Arc<UsageCost>,
    pub oldest: i64,
    pub pruned_through: Option<i64>,
    pub task_active: bool,
}

#[derive(Default)]
pub struct UsageCostPrompt {
    pub unit: UsageCostUnit,
    pub holders: Vec<LosslessString>,
}

impl Default for UsageData {
    fn default() -> Self {
        Self {
            revision: "".into(),
            source_revision: String::new(),
            as_of: NonNegativeInt::new(0).expect("nonnegative time"),
            aggregates: Arc::default(),
            feature_digest: None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Publication {
    pub fence: UsageStageFence,
    pub revision: LosslessString,
    pub data: Arc<UsageData>,
    pub revocation: u64,
}

impl Publication {
    pub fn epoch_current(&self) -> bool {
        *self
            .fence
            .epoch
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            == self.fence.expected_epoch
    }
    pub fn current(&self, store: &Client) -> bool {
        self.epoch_current() && self.servable(store)
    }
    pub fn servable(&self, store: &Client) -> bool {
        self.revocation == store.analytics_revocation() && self.fence.servable(store)
    }
    pub fn unrevoked(&self, snapshot: &crate::Snapshot, store: &Client) -> bool {
        !store.is_fenced()
            && snapshot
                .analytics_revocation()
                .is_none_or(|seen| seen == self.revocation)
            && store.analytics_revocation() == self.revocation
    }
    pub fn verified(&self, value: &UsagePresentation) -> bool {
        let epochs = self
            .fence
            .price_epochs
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        value.price_refs.iter().all(|key| {
            epochs
                .get(key)
                .is_none_or(|epoch| *epoch <= self.fence.expected_epoch)
        })
    }
}

#[derive(Clone)]
pub struct UsageStageFence {
    pub delivery: Delivery,
    pub source_versions: Versions,
    pub epoch: Arc<Mutex<u64>>,
    pub expected_epoch: u64,
    pub price_epochs: Arc<Mutex<BTreeMap<UsagePriceKey, u64>>>,
}

impl UsageStageFence {
    pub fn capture_delivery(
        snapshot: &crate::Snapshot,
        store: &Client,
    ) -> Result<Option<Delivery>, crate::Error> {
        let delivery = snapshot
            .get::<super::DeliveryTable>(&[])?
            .unwrap_or_else(|| Delivery::initial(store.metadata()));
        Ok((delivery.matches(store.metadata()) && !delivery.pending_purge()).then_some(delivery))
    }

    pub fn versions(snapshot: &crate::Snapshot, tables: &[&'static str]) -> Option<Versions> {
        let mut versions = snapshot.versions(tables)?;
        versions.exclude::<super::DeliveryTable>();
        versions.exclude::<super::facts::CursorTable>();
        Some(versions)
    }

    pub(super) fn unchanged(&self, store: &Client) -> bool {
        store
            .snapshot()
            .is_ok_and(|snapshot| self.source_versions.current(&snapshot))
    }

    pub(super) fn servable(&self, store: &Client) -> bool {
        !store.is_fenced()
            && store.snapshot().is_ok_and(|snapshot| {
                self.privacy_current_in(&snapshot, store)
                    && (snapshot
                        .table_version::<super::facts::CursorTable>()
                        .is_none()
                        || matches!(
                            super::facts::behind_floor(&snapshot, crate::usage_cells::CONSUMER),
                            Ok(false)
                        ))
            })
    }

    pub(super) fn privacy_current_in(&self, snapshot: &crate::Snapshot, store: &Client) -> bool {
        !store.is_fenced()
            && Self::capture_delivery(snapshot, store).is_ok_and(|delivery| {
                delivery.is_some_and(|current| current.privacy == self.delivery.privacy)
            })
    }

    pub(super) fn current(&self, store: &Client) -> bool {
        *self.epoch.lock().unwrap_or_else(|error| error.into_inner()) == self.expected_epoch
            && !store.is_fenced()
            && store.snapshot().is_ok_and(|snapshot| {
                self.privacy_current_in(&snapshot, store)
                    && (snapshot
                        .table_version::<super::facts::CursorTable>()
                        .is_none()
                        || matches!(
                            super::facts::behind_floor(&snapshot, crate::usage_cells::CONSUMER),
                            Ok(false)
                        ))
                    && self.source_versions.current(&snapshot)
            })
    }
}

#[derive(Clone, Copy)]
pub enum UsageFamily {
    Backend,
    Session,
}
impl UsageFamily {
    fn name(self) -> &'static str {
        match self {
            Self::Backend => "backend",
            Self::Session => "session",
        }
    }
}

pub struct UsageRepresentative {
    pub family: UsageFamily,
    pub source_key: Vec<u8>,
    pub session_id: LosslessString,
    pub session_updated: Option<i64>,
    pub request: i64,
    pub time_created: i64,
    pub invalidation: LosslessString,
    pub namespace: LosslessString,
    pub timing: Option<provider_request::Timing>,
}

pub struct UsageHint {
    pub input: usage_anchor::Ref,
    pub resolved: Option<usage_anchor::Ref>,
    pub started: Option<i64>,
}

pub struct UsageSession {
    pub id: LosslessString,
    pub directory: LosslessString,
    pub workspace_id: Option<LosslessString>,
    pub parent: Option<LosslessString>,
    pub time_created: i64,
    pub pruned_through: Option<i64>,
    pub current_anchor: Option<usage_anchor::Ref>,
}

pub struct UsageTask {
    pub id: LosslessString,
    pub time_created: i64,
    pub state: LosslessString,
    pub anchor: Option<usage_anchor::Ref>,
}

pub struct UsageCosts {
    pub provider: Vec<model::Cost>,
    pub router: Vec<model::Cost>,
}

pub struct UsageCorrection {
    pub amount: Decimal,
    pub requests: i64,
    pub price_ref: UsagePriceKey,
}

pub struct UsagePrice {
    pub directory: LosslessString,
    pub workspace_id: Option<LosslessString>,
    pub provider: LosslessString,
    pub model: LosslessString,
    pub profile: Option<LosslessString>,
    pub costs: Option<UsageCosts>,
}

#[derive(Default)]
pub struct UsageStagePage {
    pub representatives: Vec<UsageRepresentative>,
    pub hints: Vec<UsageHint>,
    pub prices: Vec<UsagePrice>,
    pub sessions: Vec<UsageSession>,
    pub tasks: Vec<UsageTask>,
    pub projects: Vec<(LosslessString, Option<LosslessString>, LosslessString)>,
    pub corrections: Vec<(Vec<u8>, UsageCorrection)>,
    pub buckets: Vec<(LosslessString, i64, LosslessString, i64)>,
    pub cost_scopes: Vec<(LosslessString, UsageCostScope)>,
    pub cost_prompts: Vec<((LosslessString, LosslessString), UsageCostPrompt)>,
    pub range: Option<(i64, i64)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct UsageBuild(u64);

#[derive(Default)]
pub(super) struct Stage {
    sequence: u64,
    candidate: Option<(UsageBuild, UsageStageFence, UsageData)>,
    active: Option<Publication>,
    failed: bool,
}

fn price_key(key: &UsagePriceKey) -> JsonValue {
    JsonValue::Array(vec![
        key.0.encode(),
        key.1.as_ref().map_or(JsonValue::Null, DomainEncode::encode),
        key.2.encode(),
        key.3.encode(),
        key.4.as_ref().map_or(JsonValue::Null, DomainEncode::encode),
    ])
}

pub(super) fn prices(data: &UsageData, key: &UsagePriceKey) -> String {
    let value = data
        .prices
        .get(key)
        .map(|costs| JsonValue::Array(vec![costs.provider.encode(), costs.router.encode()]))
        .unwrap_or(JsonValue::Null);
    let mut hash = crate::digest::Digest::new();
    hash.update(ycoding_schema::stringify_json(&value).as_bytes());
    hash.finish()
}

fn digests(data: &UsageData) -> (String, String) {
    let mut source = crate::digest::Digest::new();
    for (id, (name, worktree)) in &data.projects {
        source.update(
            ycoding_schema::stringify_json(&JsonValue::Array(vec![
                id.encode(),
                name.as_ref().map_or(JsonValue::Null, DomainEncode::encode),
                worktree.encode(),
            ]))
            .as_bytes(),
        );
    }
    for (key, row) in &data.hints {
        source.update(
            ycoding_schema::stringify_json(&JsonValue::Array(vec![
                key.encode(),
                row.resolved
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
                row.started
                    .map_or(JsonValue::Null, |time| JsonValue::Number(time as f64)),
            ]))
            .as_bytes(),
        );
    }
    for row in data.sessions.values() {
        source.update(
            ycoding_schema::stringify_json(&JsonValue::Array(vec![
                row.id.encode(),
                row.directory.encode(),
                row.workspace_id
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
                row.parent
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
                JsonValue::Number(row.time_created as f64),
                row.pruned_through
                    .map_or(JsonValue::Null, |time| JsonValue::Number(time as f64)),
                row.current_anchor
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
            ]))
            .as_bytes(),
        );
    }
    for row in data.tasks.values() {
        source.update(
            ycoding_schema::stringify_json(&JsonValue::Array(vec![
                row.id.encode(),
                JsonValue::Number(row.time_created as f64),
                row.state.encode(),
                row.anchor
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
            ]))
            .as_bytes(),
        );
    }
    for ((family, _), row) in &data.representatives {
        source.update(
            ycoding_schema::stringify_json(&JsonValue::Array(vec![
                family.encode(),
                row.session_id.encode(),
                row.session_updated
                    .map_or(JsonValue::Null, |time| JsonValue::Number(time as f64)),
                JsonValue::Number(row.request as f64),
                JsonValue::Number(row.time_created as f64),
                row.invalidation.encode(),
                row.namespace.encode(),
                row.timing
                    .as_ref()
                    .map_or(JsonValue::Null, DomainEncode::encode),
            ]))
            .as_bytes(),
        );
    }
    for ((family, span, session), buckets) in &data.buckets {
        source.update(
            ycoding_schema::stringify_json(&JsonValue::Array(vec![
                family.encode(),
                JsonValue::Number(*span as f64),
                session.encode(),
            ]))
            .as_bytes(),
        );
        source.update(&(buckets.len() as u64).to_be_bytes());
        for bucket in buckets {
            source.update(&bucket.to_be_bytes());
        }
    }
    let mut pricing = crate::digest::Digest::new();
    for key in data.prices.keys() {
        pricing.update(ycoding_schema::stringify_json(&price_key(key)).as_bytes());
        pricing.update(prices(data, key).as_bytes());
    }
    (source.finish(), pricing.finish())
}

pub(super) fn payload(data: &UsageData, value: &UsagePresentation) -> String {
    let prices = value
        .price_refs
        .iter()
        .map(|key| {
            JsonValue::Array(vec![
                price_key(key),
                JsonValue::String(prices(data, key).into()),
            ])
        })
        .collect();
    ycoding_schema::stringify_json(
        &ObjectEncoder::new()
            .optional("summary", &value.summary)
            .field("reports", &value.reports)
            .field("asOf", &value.as_of)
            .field("prices", &JsonValue::Array(prices))
            .finish(),
    )
}

impl Stage {
    pub(super) fn failed(&mut self) {
        self.failed = true;
        self.candidate = None;
    }
    pub(super) fn is_failed(&self) -> bool {
        self.failed
    }
    pub(super) fn published(&self) -> Result<&Publication, Error> {
        self.active.as_ref().ok_or(if self.failed {
            Error::Preparation
        } else {
            Error::Unavailable
        })
    }
    pub(super) fn candidate(&self, build: UsageBuild) -> Result<&UsageStageFence, Error> {
        self.candidate
            .as_ref()
            .filter(|(id, _, _)| *id == build)
            .map(|(_, fence, _)| fence)
            .ok_or(Error::Invalid)
    }
    pub(super) fn candidate_data(&self, build: UsageBuild) -> Result<&UsageData, Error> {
        self.candidate
            .as_ref()
            .filter(|(id, _, _)| *id == build)
            .map(|(_, _, data)| data)
            .ok_or(Error::Invalid)
    }
    pub(super) fn begin(&mut self, fence: UsageStageFence) -> Result<UsageBuild, Error> {
        if self.candidate.is_some() {
            return Err(Error::Busy);
        }
        self.sequence = self.sequence.checked_add(1).ok_or(Error::Limit)?;
        let build = UsageBuild(self.sequence);
        self.candidate = Some((build, fence, UsageData::default()));
        Ok(build)
    }
    pub(super) fn features(&mut self, build: UsageBuild, digest: [u8; 32]) -> Result<(), Error> {
        let (_, _, data) = self
            .candidate
            .as_mut()
            .filter(|(id, _, _)| *id == build)
            .ok_or(Error::Invalid)?;
        data.feature_digest = Some(digest);
        Ok(())
    }

    pub(super) fn reuse(&mut self, build: UsageBuild) -> Result<bool, Error> {
        let next = self.candidate(build)?;
        let Some(active) = &self.active else {
            return Ok(false);
        };
        let previous = &active.fence;
        if self.failed
            || previous.expected_epoch != next.expected_epoch
            || !Arc::ptr_eq(&previous.epoch, &next.epoch)
            || !Arc::ptr_eq(&previous.price_epochs, &next.price_epochs)
            || previous.delivery.privacy != next.delivery.privacy
            || previous.delivery.source_generation != next.delivery.source_generation
            || !previous
                .source_versions
                .same_usage_inputs(&next.source_versions)
        {
            return Ok(false);
        }
        self.candidate.as_mut().ok_or(Error::Invalid)?.2.aggregates =
            active.data.aggregates.clone();
        Ok(true)
    }

    pub(super) fn append(&mut self, build: UsageBuild, page: UsageStagePage) -> Result<(), Error> {
        self.candidate(build)?;
        if [
            page.representatives.len(),
            page.hints.len(),
            page.prices.len(),
            page.sessions.len(),
            page.tasks.len(),
            page.projects.len(),
            page.corrections.len(),
            page.buckets.len(),
            page.cost_scopes.len(),
            page.cost_prompts.len(),
        ]
        .into_iter()
        .any(|length| length > BATCH_SIZE)
        {
            return Err(Error::Limit);
        }
        let (_, _, data) = self.candidate.as_mut().ok_or(Error::Invalid)?;
        let data = Arc::get_mut(&mut data.aggregates).ok_or(Error::Invalid)?;
        for row in page.representatives {
            let key = (
                LosslessString::from(row.family.name()),
                row.session_id.clone(),
            );
            if data.representatives.get(&key).is_none_or(|current| {
                (
                    current.time_created,
                    current.session_updated,
                    current.request,
                ) < (row.time_created, row.session_updated, row.request)
            }) {
                data.representatives.insert(key, row);
            }
        }
        for row in page.hints {
            let key = ycoding_schema::stringify_json(&JsonValue::Array(vec![
                row.input.session_id.encode(),
                row.input.input_id.encode(),
            ]));
            data.hints.insert(key, row);
        }
        for row in page.prices {
            let key = (
                row.directory,
                row.workspace_id,
                row.provider,
                row.model,
                row.profile,
            );
            if let Some(costs) = row.costs {
                data.prices.insert(key, costs);
            }
        }
        for row in page.sessions {
            data.sessions.insert(row.id.clone(), row);
        }
        for row in page.tasks {
            data.tasks.insert(row.id.clone(), row);
        }
        for (id, name, worktree) in page.projects {
            data.projects.insert(id, (name, worktree));
        }
        for (key, row) in page.corrections {
            if row.requests < 0 {
                return Err(Error::Invalid);
            }
            let current = data
                .corrections
                .entry(key)
                .or_insert_with(|| UsageCorrection {
                    amount: Decimal::default(),
                    requests: 0,
                    price_ref: row.price_ref.clone(),
                });
            if current.price_ref != row.price_ref {
                return Err(Error::Invalid);
            }
            let amount = current
                .amount
                .checked_add(&row.amount)
                .map_err(|_| Error::Limit)?;
            let requests = current
                .requests
                .checked_add(row.requests)
                .ok_or(Error::Limit)?;
            current.amount = amount;
            current.requests = requests;
        }
        for (family, span, session, bucket) in page.buckets {
            if !matches!(family.as_str(), Some("backend" | "session"))
                || ![1, 60_000, 900_000].contains(&span)
                || bucket.rem_euclid(span) != 0
            {
                return Err(Error::Invalid);
            }
            data.buckets
                .entry((family, span, session))
                .or_default()
                .insert(bucket);
        }
        data.cost_scopes.extend(page.cost_scopes);
        data.cost_prompts.extend(page.cost_prompts);
        if let Some((first, last)) = page.range {
            data.range = Some(
                data.range
                    .map_or((first, last), |(a, b)| (a.min(first), b.max(last))),
            );
        }
        Ok(())
    }
    pub(super) fn publish(&mut self, store: &Client, build: UsageBuild) -> Result<(), Error> {
        self.publish_with(store, build, |_| Some(|| {}))
    }
    pub(super) fn publish_with<C: FnOnce()>(
        &mut self,
        store: &Client,
        build: UsageBuild,
        prepare: impl FnOnce(&UsageData) -> Option<C>,
    ) -> Result<(), Error> {
        let fence = self.candidate(build)?.clone();
        let revocation = store.analytics_revocation();
        if !fence.current(store) {
            return Err(Error::Unavailable);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::Invalid)?
            .as_millis();
        let now = i64::try_from(now).map_err(|_| Error::Limit)?;
        let (_, _, mut data) = self.candidate.take().ok_or(Error::Invalid)?;
        if data.digests.is_none() {
            let hashes = digests(&data);
            Arc::get_mut(&mut data.aggregates)
                .ok_or(Error::Invalid)?
                .digests = Some(hashes);
        }
        let (source, pricing) = data.digests.as_ref().ok_or(Error::Invalid)?;
        let bound = data.feature_digest.map(|feature_digest| {
            let mut digest = crate::digest::Digest::new();
            digest.update(source.as_bytes());
            digest.update(&feature_digest);
            digest.finish()
        });
        let source = if let Some(previous) = &self.active
            && previous.revocation == revocation
            && previous.fence.delivery.privacy == fence.delivery.privacy
            && previous.fence.delivery.source_generation == fence.delivery.source_generation
            && previous.data.feature_digest == data.feature_digest
            && previous
                .data
                .digests
                .as_ref()
                .is_some_and(|(old, _)| old == source)
            && previous
                .fence
                .source_versions
                .same_accounting_inputs(&fence.source_versions)
        {
            previous.data.source_revision.clone()
        } else {
            format!(
                "native-usage-4-{}-{}-{}",
                fence.delivery.source_generation,
                fence.delivery.order,
                bound.as_ref().unwrap_or(source)
            )
        };
        data.revision = format!("{source}-{pricing}").into();
        data.source_revision = source;
        data.as_of = NonNegativeInt::new(now).map_err(|_| Error::Invalid)?;
        let revision = data.revision.clone();
        if !fence.current(store) {
            return Err(Error::Unavailable);
        }
        let Some(commit) = prepare(&data) else {
            return Err(Error::Unavailable);
        };
        if !fence.current(store) {
            return Err(Error::Unavailable);
        }
        commit();
        self.active = Some(Publication {
            fence,
            revision,
            data: Arc::new(data),
            revocation,
        });
        self.failed = false;
        Ok(())
    }
    pub(super) fn abort(&mut self, build: UsageBuild, failed: bool) -> Result<(), Error> {
        if self.candidate.is_some() {
            self.candidate(build)?;
        }
        self.candidate = None;
        if failed {
            self.failed();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Metadata, Options, Store, TableSpec, native};

    #[test]
    fn idle_session_cost_scope_has_a_bounded_inline_footprint() {
        let bytes = size_of::<UsageCostScope>();
        assert!(
            bytes <= 64,
            "retained {bytes} bytes per Session before any usage"
        );
    }

    #[test]
    fn stage_failed_preserves_last_valid_active_publication() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([71; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let mut stage = Stage::default();
        assert!(matches!(stage.published(), Err(Error::Unavailable)));
        stage.failed();
        assert!(stage.is_failed());
        assert!(matches!(stage.published(), Err(Error::Preparation)));

        let snapshot = client.snapshot().unwrap();
        let versions = snapshot
            .versions(&[crate::session::SessionTable::NAME])
            .unwrap();
        let fence = UsageStageFence {
            delivery: UsageStageFence::capture_delivery(&snapshot, &client)
                .unwrap()
                .unwrap(),
            source_versions: versions.clone(),
            epoch: Arc::new(Mutex::new(0)),
            expected_epoch: 0,
            price_epochs: Arc::new(Mutex::new(BTreeMap::new())),
        };
        let build = stage.begin(fence).unwrap();
        stage.publish(&client, build).unwrap();
        let published_rev = stage.published().unwrap().revision.clone();
        assert!(!stage.is_failed());

        stage.failed();
        assert!(stage.is_failed());
        assert_eq!(stage.published().unwrap().revision, published_rev);
        store.shutdown().unwrap();
    }

    #[test]
    fn stage_fence_survives_unrelated_analytics_record_and_fences_source_and_privacy_changes() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([73; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let snapshot = client.snapshot().unwrap();
        let versions =
            UsageStageFence::versions(&snapshot, &[crate::session::SessionTable::NAME]).unwrap();
        let fence = UsageStageFence {
            delivery: UsageStageFence::capture_delivery(&snapshot, &client)
                .unwrap()
                .unwrap(),
            source_versions: versions,
            epoch: Arc::new(Mutex::new(0)),
            expected_epoch: 0,
            price_epochs: Arc::new(Mutex::new(BTreeMap::new())),
        };
        assert!(fence.servable(&client));

        client
            .submit(|tx| {
                super::super::record(
                    tx,
                    super::super::Change {
                        source: "provider_quota_snapshot",
                        identity: b"openai/unbound/provider_internal_api".to_vec(),
                        delete: false,
                    },
                )
                .map(|_| ())
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(fence.servable(&client));

        client
            .submit(|tx| super::super::privacy_changed(tx, Vec::new(), false))
            .unwrap()
            .wait()
            .unwrap();
        assert!(!fence.servable(&client));
        store.shutdown().unwrap();
    }

    #[test]
    fn publication_revoked_by_a_row_delete_outside_its_tables_is_not_current() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([72; 16], 1),
        )
        .unwrap();
        let client = store.client();
        client
            .submit(|tx| {
                let mut delivery = super::super::state::current(tx)?;
                delivery.valid = true;
                tx.put::<crate::analytics::DeliveryTable>(&delivery)
            })
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = client.snapshot().unwrap();
        let versions =
            UsageStageFence::versions(&snapshot, &[crate::session::SessionTable::NAME]).unwrap();
        let fence = UsageStageFence {
            delivery: UsageStageFence::capture_delivery(&snapshot, &client)
                .unwrap()
                .unwrap(),
            source_versions: versions,
            epoch: Arc::new(Mutex::new(0)),
            expected_epoch: 0,
            price_epochs: Arc::new(Mutex::new(BTreeMap::new())),
        };
        drop(snapshot);
        let mut stage = Stage::default();
        let build = stage.begin(fence).unwrap();
        stage.publish(&client, build).unwrap();
        assert!(stage.published().unwrap().current(&client));

        client
            .submit(super::super::rows_deleted)
            .unwrap()
            .wait()
            .unwrap();
        assert!(!stage.published().unwrap().current(&client));
        store.shutdown().unwrap();
    }

    #[test]
    fn publish_with_rejected_leaves_active_publication_and_failed_flag_unchanged() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([74; 16], 1),
        )
        .unwrap();
        let client = store.client();
        client
            .submit(|tx| {
                let mut delivery = super::super::state::current(tx)?;
                delivery.valid = true;
                tx.put::<crate::analytics::DeliveryTable>(&delivery)
            })
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = client.snapshot().unwrap();
        let fence = UsageStageFence {
            delivery: UsageStageFence::capture_delivery(&snapshot, &client)
                .unwrap()
                .unwrap(),
            source_versions: UsageStageFence::versions(
                &snapshot,
                &[crate::session::SessionTable::NAME],
            )
            .unwrap(),
            epoch: Arc::new(Mutex::new(0)),
            expected_epoch: 0,
            price_epochs: Arc::new(Mutex::new(BTreeMap::new())),
        };
        drop(snapshot);
        let mut stage = Stage::default();
        let first = stage.begin(fence.clone()).unwrap();
        let committed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = committed.clone();
        stage
            .publish_with(&client, first, |_| {
                Some(move || {
                    flag.store(true, std::sync::atomic::Ordering::Release);
                })
            })
            .unwrap();
        assert!(committed.load(std::sync::atomic::Ordering::Acquire));
        let baseline = stage.published().unwrap().data.clone();

        let second = stage.begin(fence).unwrap();
        let rejected = stage.publish_with(&client, second, |_| None::<fn()>);
        assert!(matches!(rejected, Err(Error::Unavailable)));
        assert!(!stage.is_failed());
        assert_eq!(stage.published().unwrap().data.revision, baseline.revision);
        assert_eq!(stage.published().unwrap().data.as_of, baseline.as_of);
        store.shutdown().unwrap();
    }

    #[test]
    fn stage_fence_current_rejects_source_write_while_publication_stays_servable() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([75; 16], 1),
        )
        .unwrap();
        let client = store.client();
        client
            .submit(|tx| {
                let mut delivery = super::super::state::current(tx)?;
                delivery.valid = true;
                tx.put::<crate::analytics::DeliveryTable>(&delivery)
            })
            .unwrap()
            .wait()
            .unwrap();
        let snapshot = client.snapshot().unwrap();
        let fence = UsageStageFence {
            delivery: UsageStageFence::capture_delivery(&snapshot, &client)
                .unwrap()
                .unwrap(),
            source_versions: UsageStageFence::versions(
                &snapshot,
                &[crate::session::SessionTable::NAME],
            )
            .unwrap(),
            epoch: Arc::new(Mutex::new(0)),
            expected_epoch: 0,
            price_epochs: Arc::new(Mutex::new(BTreeMap::new())),
        };
        drop(snapshot);
        let mut stage = Stage::default();
        let first = stage.begin(fence.clone()).unwrap();
        stage.publish(&client, first).unwrap();
        assert!(stage.published().unwrap().current(&client));

        let second = stage.begin(fence.clone()).unwrap();
        client
            .submit(|tx| {
                tx.put::<crate::session::SessionTable>(&crate::session::Session {
                    id: "ses_fence".into(),
                    project_id: "proj_fence".into(),
                    workspace_id: None,
                    parent_id: None,
                    fork_session_id: None,
                    fork_message_id: None,
                    fork_seq: None,
                    directory: "/project".into(),
                    path: None,
                    title: "renamed".into(),
                    cost: 0.0,
                    tokens_input: 0,
                    tokens_output: 0,
                    tokens_reasoning: 0,
                    tokens_cache_read: 0,
                    tokens_cache_write: 0,
                    revert: None,
                    permission: None,
                    autonomy: None,
                    autonomy_revision: 0,
                    orchestration_revision: 0,
                    agent: None,
                    model: None,
                    profile_binding: None,
                    daybreak: None,
                    time_created: 1,
                    time_updated: 1,
                    time_archived: None,
                    time_removed: None,
                    time_active: None,
                    time_pinned: None,
                    time_suspended: None,
                    usage_pruned_through: None,
                    origin: None,
                    scope: "bound".into(),
                })
            })
            .unwrap()
            .wait()
            .unwrap();
        assert!(fence.servable(&client));
        assert!(!fence.current(&client));
        assert!(matches!(
            stage.publish(&client, second),
            Err(Error::Unavailable)
        ));
        assert!(stage.published().unwrap().current(&client));
        store.shutdown().unwrap();
    }
}
