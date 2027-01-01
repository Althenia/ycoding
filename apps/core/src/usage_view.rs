use crate::exec::governor::{BatchPolicy, Governor, OptionalCpuPermit, SliceTracker};
use crate::feature_value;
use crate::resources::{catalog::Catalog, credential};
use crate::session::{
    store,
    usage_read::{self, Pricing, PricingRef},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, location, model, provider,
    provider_request, session, session_message_id, usage_anchor,
};
use ycoding_store::Decimal;
use ycoding_store::{
    Error, KeyPart, Snapshot, TableSpec,
    analytics::{
        self, UsageFamily, UsageHint, UsagePrice, UsageRepresentative, UsageSession,
        UsageStageFence, UsageStagePage, UsageTask,
    },
    resources::{RequestTable, UsageAnalyticsRequestTable},
    session::{AdmissionReceiptTable, MessageTable, PendingTable, SessionTable, TaskTable},
    tuple_key,
    usage_cells::UnpricedTable,
};

const BUILD_STEPS: u8 = 4;
const MINIMUM_REFRESH: Duration = Duration::from_secs(1);

pub const USAGE_SOURCE_TABLES: &[&str] = &[
    RequestTable::NAME,
    UsageAnalyticsRequestTable::NAME,
    ycoding_store::usage_cells::CellTable::NAME,
    ycoding_store::usage_cells::SampleTable::NAME,
    UnpricedTable::NAME,
    ycoding_store::usage_cells::BackfillTable::NAME,
    ycoding_store::project::ProjectTable::NAME,
    SessionTable::NAME,
    TaskTable::NAME,
    AdmissionReceiptTable::NAME,
    PendingTable::NAME,
];

pub type PricingReader = Arc<dyn Fn(&PricingRef) -> Result<Option<Pricing>, Error> + Send + Sync>;
type PriceCache = BTreeMap<PricingRef, (Instant, Option<Pricing>)>;
type PriceList = Vec<(PricingRef, Option<Pricing>)>;

impl PricingRef {
    pub fn resolve(&self, catalog: &Catalog, saved: &[credential::Info]) -> Option<Pricing> {
        let selection = model::Ref {
            provider_id: provider::Id(self.provider.clone()),
            id: self.model.clone(),
            profile: self.profile.clone().map(model::ProfileName),
            variant: None,
        };
        if crate::tools::builtin::antigravity::selected(&selection) {
            let mut provider = catalog.antigravity_cost(&selection.id);
            provider.retain(|cost| cost.tier.is_none());
            return (!provider.is_empty()).then_some(Pricing {
                provider,
                router: Vec::new(),
            });
        }
        let profile = selection.profile.as_ref();
        let model = catalog.get(&selection.provider_id, &selection.id, profile, saved);
        let (provider, router) = catalog.accounting_costs(
            &selection.provider_id,
            &selection.id,
            model.as_ref(),
            profile,
            saved,
        );
        (!provider.is_empty() || !router.is_empty()).then_some(Pricing { provider, router })
    }
}

#[derive(Clone)]
pub struct Service {
    sessions: store::Service,
    pricing: Option<PricingReader>,
    epoch: Arc<Mutex<u64>>,
    prices: Arc<Mutex<PriceCache>>,
    price_epochs: Arc<Mutex<BTreeMap<analytics::UsagePriceKey, u64>>>,
    canonical_capacity_blocked: Arc<AtomicBool>,
    last_standard_now: Arc<Mutex<Option<i64>>>,
    last_build: Arc<Mutex<Option<(Instant, Duration)>>>,
    retry_pending: Arc<AtomicBool>,
    retained_prices: Arc<Mutex<Option<PriceList>>>,
    features: Arc<feature_value::Cache>,
    harness: Arc<feature_value::Sources>,
    stage: Arc<AtomicU8>,
    governor: Option<Arc<Governor>>,
}

#[derive(Clone)]
pub struct Prepared {
    pub summary: provider_request::Summary,
    pub reports: Vec<provider_request::Report>,
    pub revision: LosslessString,
    pub as_of: ycoding_schema::schema::NonNegativeInt,
    pub backfilling: bool,
}

#[derive(Clone)]
pub(crate) struct PreparedDashboard {
    pub summary: provider_request::Summary,
    pub reports: Vec<Option<provider_request::Report>>,
    pub revision: LosslessString,
    pub as_of: ycoding_schema::schema::NonNegativeInt,
    pub backfilling: bool,
}

impl Service {
    pub fn new(sessions: store::Service, pricing: Option<PricingReader>) -> Self {
        Self {
            sessions,
            pricing,
            epoch: Arc::new(Mutex::new(0)),
            prices: Arc::default(),
            price_epochs: Arc::default(),
            canonical_capacity_blocked: Arc::default(),
            last_standard_now: Arc::default(),
            last_build: Arc::default(),
            retry_pending: Arc::default(),
            retained_prices: Arc::default(),
            features: Arc::default(),
            harness: Arc::default(),
            stage: Arc::default(),
            governor: None,
        }
    }

    pub fn with_governor(mut self, governor: Arc<Governor>) -> Self {
        self.governor = Some(governor);
        self
    }

    fn governor(&self) -> &Governor {
        match self.governor.as_deref() {
            Some(governor) => governor,
            None => Governor::global(),
        }
    }

    pub fn invalidate(&self) {
        self.catalog_changed(None, || {});
    }

    pub fn catalog_changed<T>(
        &self,
        location: Option<&location::Ref>,
        change: impl FnOnce() -> T,
    ) -> T {
        let result = {
            let mut epoch = self.epoch.lock().unwrap_or_else(PoisonError::into_inner);
            let result = change();
            *epoch = epoch.wrapping_add(1);
            let mut prices = self.prices.lock().unwrap_or_else(PoisonError::into_inner);
            let mut epochs = self
                .price_epochs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            prices.retain(|reference, _| {
                let matches = location.is_none_or(|location| {
                    reference.directory == *location.directory.as_lossless()
                        && reference.workspace_id.as_ref()
                            == location.workspace_id.as_ref().map(|id| id.as_lossless())
                });
                if matches {
                    epochs.insert(reference.key(), *epoch);
                }
                !matches
            });

            result
        };
        self.hold_retained();
        result
    }

    fn hold_retained(&self) {
        if self
            .retained_prices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|prices| !prices.is_empty())
            && let Ok(handle) = self.sessions.client.analytics()
            && let Err(error) = handle.hold_retained()
        {
            tracing::warn!("Retained Usage figures could not be withheld ({error})");
        }
    }

    pub fn retain(&self) -> Result<(), Error> {
        let handle = self
            .sessions
            .client
            .analytics()
            .map_err(usage_read::analytics_error)?;
        handle
            .keep_prices(self.encoded_prices())
            .and_then(|()| handle.retain_presentations())
            .map_err(usage_read::analytics_error)
    }

    pub fn rebuilding_notice(&self) -> Option<LosslessString> {
        let after_update = self
            .sessions
            .client
            .analytics()
            .ok()?
            .usage_rebuild()
            .ok()??;
        let update = if after_update {
            " after the update"
        } else {
            ""
        };
        let step = match self.stage.load(Ordering::Relaxed) {
            0 => String::new(),
            step => format!(" Step {step} of {BUILD_STEPS}."),
        };
        Some(format!("Usage is being rebuilt{update}. Nothing was lost.{step}").into())
    }

    fn encoded_prices(&self) -> JsonValue {
        let mut prices = self
            .retained_prices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .flatten()
            .cloned()
            .collect::<BTreeMap<_, _>>();
        prices.extend(
            self.prices
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .map(|(reference, (_, value))| (reference.clone(), value.clone())),
        );
        JsonValue::Array(prices.iter().map(encode_price).collect())
    }

    pub fn restore(&self) -> Result<(), Error> {
        let handle = self
            .sessions
            .client
            .analytics()
            .map_err(usage_read::analytics_error)?;
        let Some(stored) = handle
            .restore_presentations()
            .map_err(usage_read::analytics_error)?
        else {
            return Ok(());
        };
        let Some(prices) = decode_prices(&stored) else {
            return handle
                .forget_retained()
                .map_err(usage_read::analytics_error);
        };
        *self
            .retained_prices
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(prices);
        self.recheck_retained()
    }

    pub fn recheck_retained(&self) -> Result<(), Error> {
        let handle = self
            .sessions
            .client
            .analytics()
            .map_err(usage_read::analytics_error)?;
        if !handle
            .retained_held()
            .map_err(usage_read::analytics_error)?
        {
            return Ok(());
        }
        let prices = self
            .retained_prices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_default();
        for (reference, value) in &prices {
            match self.pricing.as_ref().map(|reader| reader(reference)) {
                Some(Ok(current)) if current == *value => {}
                Some(Err(_)) => return Ok(()),
                Some(Ok(_)) | None => {
                    *self
                        .retained_prices
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = None;
                    return handle
                        .forget_retained()
                        .map_err(usage_read::analytics_error);
                }
            }
        }
        handle
            .release_retained()
            .map_err(usage_read::analytics_error)
    }

    pub fn location_changed(&self, location: &location::Ref) {
        let cached = self
            .prices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(reference, _)| {
                reference.directory == *location.directory.as_lossless()
                    && reference.workspace_id.as_ref()
                        == location.workspace_id.as_ref().map(|id| id.as_lossless())
            })
            .map(|(reference, (_, value))| (reference.clone(), value.clone()))
            .collect::<Vec<_>>();
        let unchanged = self.pricing.as_ref().is_some_and(|reader| {
            cached
                .iter()
                .all(|(reference, value)| reader(reference).is_ok_and(|current| current == *value))
        });
        if !unchanged {
            self.catalog_changed(Some(location), || {});
        }
    }

    pub fn epoch(&self) -> u64 {
        *self.epoch.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn epoch_handle(&self) -> Arc<Mutex<u64>> {
        self.epoch.clone()
    }

    pub fn read_prepared(
        &self,
        inputs: &[provider_request::ReportInput],
    ) -> Result<Option<Prepared>, Error> {
        match usage_read::prepared(&self.sessions.client, inputs) {
            Ok(value) => Ok(Some(value)),
            Err(Error::Domain {
                kind: "Usage.PreparedUnavailable",
                ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn refresh_prepared(&self, inputs: &[provider_request::ReportInput]) -> Result<(), Error> {
        self.dashboard(inputs, true).map(|_| ())
    }

    pub fn dashboard(
        &self,
        inputs: &[provider_request::ReportInput],
        refresh: bool,
    ) -> Result<Option<Prepared>, Error> {
        match usage_read::presentation(&self.sessions.client, None, None, inputs, refresh) {
            Ok(value) => Ok(Some(value)),
            Err(Error::Domain {
                kind: "Usage.PreparedUnavailable",
                ..
            }) => {
                if self.canonical_capacity_blocked.load(Ordering::Acquire)
                    && self
                        .sessions
                        .client
                        .analytics()
                        .map_err(usage_read::analytics_error)?
                        .prepared_revision_latest()
                        .map_err(usage_read::analytics_error)?
                        .is_none()
                {
                    return Err(Error::StorageBudgetExceeded);
                }
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn dashboard_isolated(
        &self,
        inputs: &[provider_request::ReportInput],
        refresh: bool,
    ) -> Result<Option<PreparedDashboard>, Error> {
        match usage_read::presentation_isolated(&self.sessions.client, None, inputs, refresh) {
            Ok(value) => Ok(Some(value)),
            Err(Error::Domain {
                kind: "Usage.PreparedUnavailable",
                ..
            }) => {
                if self.canonical_capacity_blocked.load(Ordering::Acquire)
                    && self
                        .sessions
                        .client
                        .analytics()
                        .map_err(usage_read::analytics_error)?
                        .prepared_revision_latest()
                        .map_err(usage_read::analytics_error)?
                        .is_none()
                {
                    return Err(Error::StorageBudgetExceeded);
                }
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn canonical_capacity_blocked(&self, blocked: bool) {
        self.canonical_capacity_blocked
            .store(blocked, Ordering::Release);
    }

    pub fn track_harness(&self, data: &std::path::Path, ledger: &Arc<crate::harness::Ledger>) {
        self.harness.track(data, ledger);
    }

    pub fn features(
        &self,
        revision: &LosslessString,
    ) -> Option<ycoding_schema::feature_value::Report> {
        self.features.get(&self.sessions.client, revision)
    }

    pub(crate) fn features_for(
        &self,
        revision: &LosslessString,
        as_of: ycoding_schema::schema::NonNegativeInt,
    ) -> Option<ycoding_schema::feature_value::Report> {
        self.features
            .get_for(&self.sessions.client, revision, as_of)
    }

    pub fn publish(&self) -> Result<bool, Error> {
        let result = self.publish_inner();
        if result.is_err() {
            self.sessions
                .client
                .analytics()
                .map_err(usage_read::analytics_error)?
                .fail_usage()
                .map_err(usage_read::analytics_error)?;
        }
        result
    }

    pub fn register_standard(&self, now: i64) -> Result<(), Error> {
        let mut configured_now = self
            .last_standard_now
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *configured_now = Some(now);
        self.warm_standard_presentations(*configured_now)
    }

    fn warm_standard_presentations(&self, now: Option<i64>) -> Result<(), Error> {
        let client = &self.sessions.client;
        let mut active = BTreeSet::from([usage_read::register_standard_summary(client)?]);
        if let Some(now) = now {
            let environment = std::env::var("TZ").ok().filter(|value| !value.is_empty());
            let local = std::fs::read_link("/etc/localtime").ok().and_then(|path| {
                path.to_str().and_then(|path| {
                    path.split_once("zoneinfo/")
                        .map(|(_, zone)| zone.to_owned())
                })
            });
            let server = environment.or(local).or_else(|| {
                std::fs::read_to_string("/etc/timezone")
                    .ok()
                    .map(|zone| zone.trim().to_owned())
                    .filter(|zone| !zone.is_empty())
            });
            let zones = standard_zones(server.as_deref());
            for time in [now, now.saturating_add(3_600_000)] {
                for zone in &zones {
                    for input in usage_read::standard(time, zone.clone())? {
                        active.insert(usage_read::register_standard_report(client, &input)?);
                    }
                }
                for input in ycoding_schema::usage_reports::prepared_inputs(time) {
                    active.insert(usage_read::register_standard_report(client, &input)?);
                }
            }
        }
        usage_read::retain_standard_presentations(client, &active)
    }

    pub fn last_publication(&self) -> Option<Instant> {
        self.last_build
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map(|(built, _)| built)
    }

    pub fn refresh_in(&self) -> Result<Option<Duration>, Error> {
        if self.retry_pending.load(Ordering::Acquire) {
            return Ok(None);
        }
        let Some((built, took)) = *self
            .last_build
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        else {
            return Ok(None);
        };
        let handle = self
            .sessions
            .client
            .analytics()
            .map_err(usage_read::analytics_error)?;
        if !handle
            .usage_outdated()
            .map_err(usage_read::analytics_error)?
        {
            return Ok(None);
        }
        let wait = (took * 4)
            .max(MINIMUM_REFRESH)
            .saturating_sub(built.elapsed());
        if !wait.is_zero() {
            return Ok(Some(wait));
        }
        Ok(handle
            .presentations_pending()
            .map_err(usage_read::analytics_error)?
            .then_some(MINIMUM_REFRESH))
    }

    fn publish_inner(&self) -> Result<bool, Error> {
        let handle = self
            .sessions
            .client
            .analytics()
            .map_err(usage_read::analytics_error)?;
        let published = match handle.usage_data() {
            Ok(value) => value,
            Err(analytics::Error::Preparation | analytics::Error::StorageBudgetExceeded) => None,
            Err(error) => return Err(usage_read::analytics_error(error)),
        };
        let expired_price = self
            .prices
            .lock()
            .map_err(|_| Error::Rejected("Usage prices unavailable"))?
            .values()
            .any(|(at, value)| value.is_none() && at.elapsed() >= Duration::from_secs(60));
        if expired_price {
            let mut epoch = self
                .epoch
                .lock()
                .map_err(|_| Error::Rejected("Usage epoch unavailable"))?;
            *epoch = epoch.wrapping_add(1);
        }
        let started = Instant::now();
        let (fence, mut evidence) = {
            let snapshot = self.sessions.client.snapshot()?;
            if !ycoding_store::usage_cells::ready(&snapshot)? {
                return Ok(false);
            }
            let Some(delivery) =
                UsageStageFence::capture_delivery(&snapshot, &self.sessions.client)?
            else {
                return Ok(false);
            };
            let Some(versions) = UsageStageFence::versions(&snapshot, USAGE_SOURCE_TABLES) else {
                return Ok(false);
            };
            let fence = UsageStageFence {
                delivery,
                source_versions: versions,
                epoch: self.epoch_handle(),
                expected_epoch: self.epoch(),
                price_epochs: self.price_epochs.clone(),
            };
            (fence, feature_value::Candidate::capture(&snapshot))
        };
        let mut fingerprint = None;
        if let Some(candidate) = evidence.as_mut() {
            candidate.learning = self
                .harness
                .collect(candidate.projection.consent_start, candidate.checked.take());
            if !expired_price
                && published.as_ref().is_some_and(|data| {
                    self.features.contains(
                        &self.sessions.client,
                        &data.revision,
                        data.as_of,
                        &candidate.learning,
                    )
                })
                && !handle
                    .usage_outdated()
                    .map_err(usage_read::analytics_error)?
            {
                self.retry_pending.store(false, Ordering::Release);
                let _ = usage_read::register_standard_summary(&self.sessions.client);
                return Ok(true);
            }
            fingerprint = candidate.learning.digest();
        }
        let previous = published.as_ref().and_then(|data| {
            self.features
                .baseline(&self.sessions.client, &data.revision, data.as_of)
        });
        let build = match handle.begin_usage(fence) {
            Ok(build) => build,
            Err(analytics::Error::Unavailable) => return Ok(false),
            Err(error) => return Err(usage_read::analytics_error(error)),
        };
        let mut report = None;
        let result = previous
            .as_ref()
            .map_or(Ok(false), |_| handle.reuse_usage(build))
            .map_err(usage_read::analytics_error)
            .and_then(|reused| {
                if reused {
                    report = previous;
                    return Ok(());
                }
                self.stage.store(1, Ordering::Relaxed);
                self.prepare(
                    &handle,
                    &build,
                    evidence.as_mut().map(|candidate| &mut candidate.projection),
                )?;
                self.stage.store(2, Ordering::Relaxed);
                self.prepare_prices(
                    &handle,
                    &build,
                    evidence.as_mut().map(|candidate| &mut candidate.projection),
                )?;
                self.stage.store(3, Ordering::Relaxed);
                self.prepare_buckets(&handle, &build)?;
                self.stage.store(4, Ordering::Relaxed);
                prepare_costs(&self.sessions.client, &handle, &build, self.governor())
            })
            .and_then(|()| {
                if let Some(digest) = fingerprint {
                    handle
                        .bind_usage_features(build, digest)
                        .map_err(usage_read::analytics_error)?;
                }
                let features = self.features.clone();
                let client = self.sessions.client.clone();
                handle
                    .keep_prices(self.encoded_prices())
                    .and_then(|()| {
                        handle.publish_usage_with(build, |data| {
                            let staged = match evidence {
                                Some(candidate) => {
                                    match features.stage(&client, data, candidate, report) {
                                        Some(staged) => staged,
                                        None => return None,
                                    }
                                }
                                None => None,
                            };
                            Some(move || {
                                if let Some(publications) = staged {
                                    features.commit(publications);
                                }
                            })
                        })
                    })
                    .map_err(usage_read::analytics_error)
            });
        self.stage.store(0, Ordering::Relaxed);
        match result {
            Ok(()) => {
                self.retry_pending.store(false, Ordering::Release);
                *self
                    .last_build
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) =
                    Some((Instant::now(), started.elapsed()));
                let now = self
                    .last_standard_now
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if let Err(error) = self.warm_standard_presentations(*now) {
                    tracing::warn!(%error, "Usage standard presentations could not be registered");
                }
                Ok(true)
            }
            Err(Error::Domain {
                kind: "Usage.PreparedUnavailable",
                ..
            }) => {
                handle
                    .abort_usage(build, false)
                    .map_err(usage_read::analytics_error)?;
                self.retry_pending.store(true, Ordering::Release);
                Ok(false)
            }
            Err(error) => {
                handle
                    .abort_usage(build, true)
                    .map_err(usage_read::analytics_error)?;
                Err(error)
            }
        }
    }

    fn prepare(
        &self,
        handle: &analytics::Handle,
        build: &analytics::UsageBuild,
        mut features: Option<&mut feature_value::Projection>,
    ) -> Result<(), Error> {
        let mut after = None;
        loop {
            let (permit, batch) = acquire_optional_slice(self.governor())?;
            let limit = batch.analytics_facts.clamp(1, analytics::BATCH_SIZE);
            let mut slice =
                SliceTracker::new(limit, batch.max_bytes, batch.max_slice, Instant::now());
            let (rows, next) = {
                let snapshot = self.sessions.client.snapshot()?;
                let rows = readable::<UsageAnalyticsRequestTable>(
                    &snapshot,
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )?;
                let mut selected = Vec::with_capacity(rows.len());
                let mut last_key = None;
                for (source, row) in rows {
                    let est = std::mem::size_of_val(&row).saturating_add(256);
                    if !slice.can_hold(est) {
                        break;
                    }
                    last_key = Some(source.clone());
                    slice.record(est);
                    let Some(row) = row else {
                        if let Some(features) = &mut features {
                            features.skipped += 1;
                        }
                        continue;
                    };
                    selected.push(row);
                }
                (selected, last_key)
            };
            if next.is_none() {
                drop(permit);
                break;
            }
            after = next;
            let range = rows.iter().fold(None, |range, row| {
                let time = row.time_created;
                Some(range.map_or((time, time), |(first, last): (i64, i64)| {
                    (first.min(time), last.max(time))
                }))
            });
            let page = UsageStagePage {
                range,
                representatives: rows
                    .into_iter()
                    .filter_map(|row| {
                        let source = UsageAnalyticsRequestTable::primary_key(&row);
                        let read = (|| -> Result<_, Error> {
                            for value in
                                [&row.session_id, &row.project_id, &row.directory, &row.agent]
                            {
                                usage_read::identity(value)?;
                            }
                            if let Some(workspace) = &row.workspace_id {
                                usage_read::identity(workspace)?;
                            }
                            let model = row.model.domain()?;
                            validate_model(&model)?;
                            if let Some(anchor) = &row.usage_anchor {
                                validate_anchor(&anchor.domain()?)?;
                            }
                            let timing = row
                                .timing
                                .as_ref()
                                .map(|value| value.domain())
                                .transpose()?;
                            if let Some(features) = &mut features {
                                features.request(&row, &model, timing.as_ref());
                            }
                            let key = UsageAnalyticsRequestTable::primary_key(&row);
                            Ok(UsageRepresentative {
                                family: UsageFamily::Backend,
                                source_key: key,
                                session_id: row.session_id,
                                session_updated: Some(row.session_updated),
                                request: row.request,
                                time_created: row.time_created,
                                invalidation: row.invalidation,
                                namespace: namespace(&row.prompt_cache_key),
                                timing,
                            })
                        })();
                        if read.is_err()
                            && let Some(features) = &mut features
                        {
                            features.skipped += 1;
                        }
                        crate::skip::usable(
                            read,
                            STAGE,
                            &crate::skip::item(&source),
                            crate::skip::UNUSABLE,
                        )
                        .transpose()
                    })
                    .collect::<Result<_, Error>>()?,
                ..Default::default()
            };
            drop(permit);
            handle
                .append_usage(build, page)
                .map_err(usage_read::analytics_error)?;
            std::thread::yield_now();
        }
        after = None;
        loop {
            let (permit, batch) = acquire_optional_slice(self.governor())?;
            let limit = batch.analytics_facts.clamp(1, analytics::BATCH_SIZE);
            let mut slice =
                SliceTracker::new(limit, batch.max_bytes, batch.max_slice, Instant::now());
            let (page, next, empty) = {
                let mut snapshot = self.sessions.client.snapshot()?;
                let rows = readable::<RequestTable>(
                    &snapshot,
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )?;
                if rows.is_empty() {
                    (UsageStagePage::default(), None, true)
                } else {
                    let mut next = None;
                    let mut page = UsageStagePage::default();
                    for (source, row) in rows {
                        let est = std::mem::size_of_val(&row).saturating_add(256);
                        if !slice.can_hold(est) {
                            break;
                        }
                        next = Some(source.clone());
                        slice.record(est);
                        let Some(row) = row else { continue };
                        let done = (|| -> Result<(), Error> {
                            let Some(_) = snapshot
                                .get::<SessionTable>(&super::session::key(&row.session_id))?
                            else {
                                return Ok(());
                            };
                            usage_read::identity(&row.session_id)?;
                            usage_read::identity(&row.agent)?;
                            validate_model(&row.model.domain()?)?;
                            if let Some(anchor) = &row.usage_anchor {
                                validate_anchor(&anchor.domain()?)?;
                            }
                            if row.usage_anchor.is_none()
                                && let Some(input) = &row.input_id
                            {
                                page.hints
                                    .push(hint(&mut snapshot, &row.session_id, input)?);
                            }
                            if let Some(features) = &mut features {
                                features.route(&row.route_id);
                            }
                            page.representatives.push(UsageRepresentative {
                                family: UsageFamily::Session,
                                source_key: RequestTable::primary_key(&row),
                                session_id: row.session_id,
                                session_updated: None,
                                request: row.request,
                                time_created: row.time_created,
                                invalidation: row.invalidation,
                                namespace: namespace(&row.prompt_cache_key),
                                timing: row.timing.map(|value| value.domain()).transpose()?,
                            });
                            Ok(())
                        })();
                        crate::skip::usable(
                            done,
                            STAGE,
                            &crate::skip::item(&source),
                            crate::skip::UNUSABLE,
                        )?;
                    }
                    (page, next, false)
                }
            };
            drop(permit);
            if empty {
                break;
            }
            after = next;
            handle
                .append_usage(build, page)
                .map_err(usage_read::analytics_error)?;
            std::thread::yield_now();
        }
        after = None;
        loop {
            let (permit, batch) = acquire_optional_slice(self.governor())?;
            let limit = batch.analytics_facts.clamp(1, analytics::BATCH_SIZE);
            let mut slice =
                SliceTracker::new(limit, batch.max_bytes, batch.max_slice, Instant::now());
            let (page, next, empty) = {
                let mut snapshot = self.sessions.client.snapshot()?;
                let rows = readable::<SessionTable>(
                    &snapshot,
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )?;
                if rows.is_empty() {
                    (UsageStagePage::default(), None, true)
                } else {
                    let mut next = None;
                    let mut page = UsageStagePage::default();
                    for (source, row) in rows {
                        let est = std::mem::size_of_val(&row).saturating_add(256);
                        if !slice.can_hold(est) {
                            break;
                        }
                        next = Some(source.clone());
                        slice.record(est);
                        let Some(row) = row else { continue };
                        let done = (|| -> Result<(), Error> {
                            for value in [&row.id, &row.project_id, &row.directory] {
                                usage_read::identity(value)?;
                            }
                            if let Some(workspace) = &row.workspace_id {
                                usage_read::identity(workspace)?;
                            }
                            if let Some(parent) = &row.parent_id {
                                usage_read::identity(parent)?;
                            }
                            let current_anchor =
                                crate::session::usage_attribution::current(&mut snapshot, &row.id)?;
                            page.sessions.push(UsageSession {
                                id: row.id,
                                parent: row.parent_id,
                                time_created: row.time_created,
                                directory: row.directory,
                                workspace_id: row.workspace_id,
                                pruned_through: row.usage_pruned_through,
                                current_anchor,
                            });
                            Ok(())
                        })();
                        crate::skip::usable(
                            done,
                            STAGE,
                            &crate::skip::item(&source),
                            crate::skip::UNUSABLE,
                        )?;
                    }
                    (page, next, false)
                }
            };
            drop(permit);
            if empty {
                break;
            }
            after = next;
            handle
                .append_usage(build, page)
                .map_err(usage_read::analytics_error)?;
            std::thread::yield_now();
        }
        after = None;
        loop {
            let (permit, batch) = acquire_optional_slice(self.governor())?;
            let limit = batch.analytics_facts.clamp(1, analytics::BATCH_SIZE);
            let mut slice =
                SliceTracker::new(limit, batch.max_bytes, batch.max_slice, Instant::now());
            let (rows, next) = {
                let snapshot = self.sessions.client.snapshot()?;
                let rows = readable::<ycoding_store::project::ProjectTable>(
                    &snapshot,
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )?;
                let mut selected = Vec::with_capacity(rows.len());
                let mut last_key = None;
                for (source, row) in rows {
                    let est = std::mem::size_of_val(&row).saturating_add(128);
                    if !slice.can_hold(est) {
                        break;
                    }
                    last_key = Some(source.clone());
                    slice.record(est);
                    let Some(row) = row else { continue };
                    selected.push(row);
                }
                (selected, last_key)
            };
            drop(permit);
            if next.is_none() {
                break;
            }
            after = next;
            let page = UsageStagePage {
                projects: rows
                    .into_iter()
                    .map(|row| (row.id, row.name, row.worktree))
                    .collect(),
                ..UsageStagePage::default()
            };
            handle
                .append_usage(build, page)
                .map_err(usage_read::analytics_error)?;
            std::thread::yield_now();
        }
        after = None;
        loop {
            let (permit, batch) = acquire_optional_slice(self.governor())?;
            let limit = batch.analytics_facts.clamp(1, analytics::BATCH_SIZE);
            let mut slice =
                SliceTracker::new(limit, batch.max_bytes, batch.max_slice, Instant::now());
            let (page, next, empty) = {
                let mut snapshot = self.sessions.client.snapshot()?;
                let rows = readable::<TaskTable>(
                    &snapshot,
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )?;
                if rows.is_empty() {
                    (UsageStagePage::default(), None, true)
                } else {
                    let mut next = None;
                    let mut page = UsageStagePage::default();
                    for (source, row) in rows {
                        let est = std::mem::size_of_val(&row).saturating_add(256);
                        if !slice.can_hold(est) {
                            break;
                        }
                        next = Some(source.clone());
                        slice.record(est);
                        let Some(row) = row else { continue };
                        let done = (|| -> Result<(), Error> {
                            let hint = hint(&mut snapshot, &row.session_id, &row.input_id)?;
                            let anchor = match &row.usage_anchor {
                                Some(anchor) => Some(anchor.domain()?),
                                None => hint.resolved.clone(),
                            };
                            if let Some(features) = &mut features {
                                features.task(&row);
                            }
                            page.hints.push(hint);
                            page.tasks.push(UsageTask {
                                id: row.session_id,
                                time_created: row.time_created,
                                state: row.state,
                                anchor,
                            });
                            Ok(())
                        })();
                        crate::skip::usable(
                            done,
                            STAGE,
                            &crate::skip::item(&source),
                            crate::skip::UNUSABLE,
                        )?;
                    }
                    (page, next, false)
                }
            };
            drop(permit);
            if empty {
                break;
            }
            after = next;
            handle
                .append_usage(build, page)
                .map_err(usage_read::analytics_error)?;
            std::thread::yield_now();
        }
        after = None;
        loop {
            let (permit, batch) = acquire_optional_slice(self.governor())?;
            let limit = batch.analytics_facts.clamp(1, analytics::BATCH_SIZE);
            let mut slice =
                SliceTracker::new(limit, batch.max_bytes, batch.max_slice, Instant::now());
            let (page, next, empty) = {
                let mut snapshot = self.sessions.client.snapshot()?;
                let rows = readable::<MessageTable>(
                    &snapshot,
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )?;
                if rows.is_empty() {
                    (UsageStagePage::default(), None, true)
                } else {
                    let mut next = None;
                    let mut page = UsageStagePage::default();
                    for (source, row) in rows {
                        let est = std::mem::size_of_val(&row).saturating_add(128);
                        if !slice.can_hold(est) {
                            break;
                        }
                        next = Some(source.clone());
                        slice.record(est);
                        let Some(row) = row else { continue };
                        let done = (|| -> Result<(), Error> {
                            page.hints
                                .push(hint(&mut snapshot, &row.session_id, &row.id)?);
                            if let Some(features) = &mut features {
                                features.message(&row);
                            }
                            Ok(())
                        })();
                        crate::skip::usable(
                            done,
                            STAGE,
                            &crate::skip::item(&source),
                            crate::skip::UNUSABLE,
                        )?;
                    }
                    (page, next, false)
                }
            };
            drop(permit);
            if empty {
                break;
            }
            after = next;
            handle
                .append_usage(build, page)
                .map_err(usage_read::analytics_error)?;
            std::thread::yield_now();
        }
        after = None;
        loop {
            let (permit, batch) = acquire_optional_slice(self.governor())?;
            let limit = batch.analytics_facts.clamp(1, analytics::BATCH_SIZE);
            let mut slice =
                SliceTracker::new(limit, batch.max_bytes, batch.max_slice, Instant::now());
            let (page, next, empty) = {
                let mut snapshot = self.sessions.client.snapshot()?;
                let rows = readable::<AdmissionReceiptTable>(
                    &snapshot,
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )?;
                if rows.is_empty() {
                    (UsageStagePage::default(), None, true)
                } else {
                    let mut next = None;
                    let mut page = UsageStagePage::default();
                    for (source, row) in rows {
                        let est = std::mem::size_of_val(&row).saturating_add(128);
                        if !slice.can_hold(est) {
                            break;
                        }
                        next = Some(source.clone());
                        slice.record(est);
                        let Some(row) = row else { continue };
                        let done = (|| -> Result<(), Error> {
                            page.hints
                                .push(hint(&mut snapshot, &row.session_id, &row.id)?);
                            if let Some(features) = &mut features {
                                features.admission(&snapshot, &row);
                            }
                            Ok(())
                        })();
                        crate::skip::usable(
                            done,
                            STAGE,
                            &crate::skip::item(&source),
                            crate::skip::UNUSABLE,
                        )?;
                    }
                    (page, next, false)
                }
            };
            drop(permit);
            if empty {
                break;
            }
            after = next;
            handle
                .append_usage(build, page)
                .map_err(usage_read::analytics_error)?;
            std::thread::yield_now();
        }
        Ok(())
    }

    fn prepare_prices(
        &self,
        handle: &analytics::Handle,
        build: &analytics::UsageBuild,
        mut features: Option<&mut feature_value::Projection>,
    ) -> Result<(), Error> {
        let mut after = None;
        let mut prices = BTreeMap::<PricingRef, Option<Pricing>>::new();
        loop {
            let (permit, batch) = acquire_optional_slice(self.governor())?;
            let limit = batch.rebuild_rows.clamp(1, analytics::BATCH_SIZE);
            let mut slice =
                SliceTracker::new(limit, batch.max_bytes, batch.max_slice, Instant::now());
            let (rows, next, complete) = {
                let snapshot = self.sessions.client.snapshot()?;
                let rows = readable::<UnpricedTable>(
                    &snapshot,
                    after.as_deref().map_or(Bound::Unbounded, Bound::Excluded),
                    Bound::Unbounded,
                    limit,
                )?;
                let complete = rows.is_empty();
                let mut next = None;
                let mut bounded_rows = Vec::with_capacity(rows.len());
                for (source, row) in rows {
                    let est = std::mem::size_of_val(&row).saturating_add(256);
                    if !slice.can_hold(est) {
                        break;
                    }
                    next = Some(source.clone());
                    slice.record(est);
                    let Some(row) = row else { continue };
                    bounded_rows.push(row);
                }
                let rows = bounded_rows
                    .into_iter()
                    .filter(|row| {
                        let dimensions = &row.cell.dimensions;
                        row.usage_reported()
                            && dimensions.source.as_str() != Some("decision")
                            && !(dimensions.source.as_str() == Some(crate::voice_usage::SOURCE)
                                && dimensions.agent.as_str() == Some(crate::voice_usage::AGENT))
                    })
                    .filter_map(|row| {
                        let source = UnpricedTable::primary_key(&row);
                        let read = (|| -> Result<_, Error> {
                            let dimensions = &row.cell.dimensions;
                            let model = dimensions.model.domain()?;
                            if dimensions.source.as_str() == Some("prompt")
                                && dimensions.agent.as_str() == Some("image_gen")
                                && model.profile.is_none()
                                && model.variant.is_none()
                                && matches!(
                                    (model.provider_id.0.as_str(), model.id.as_str()),
                                    (Some("openai"), Some("gpt-image-2"))
                                        | (Some("antigravity"), Some("image-generator"))
                                )
                            {
                                return Ok(None);
                            }
                            let (directory, workspace_id) =
                                if row.cell.family.as_str() == Some("session") {
                                    let session = snapshot
                                        .get::<SessionTable>(&crate::session::key(
                                            &dimensions.session_id,
                                        ))?
                                        .ok_or(Error::Rejected("Usage Session is missing"))?;
                                    (session.directory, session.workspace_id)
                                } else {
                                    (
                                        dimensions.directory.clone(),
                                        dimensions.workspace_id.clone(),
                                    )
                                };
                            Ok(Some((
                                row,
                                PricingRef {
                                    directory,
                                    workspace_id,
                                    provider: model.provider_id.0,
                                    model: model.id,
                                    profile: model.profile.map(|value| value.0),
                                },
                            )))
                        })();
                        crate::skip::usable(
                            read,
                            STAGE,
                            &crate::skip::item(&source),
                            crate::skip::UNUSABLE,
                        )
                        .map(Option::flatten)
                        .transpose()
                    })
                    .collect::<Result<Vec<_>, Error>>()?;
                (rows, next, complete)
            };
            if complete {
                drop(permit);
                break;
            }
            after = next;
            let mut page = UsageStagePage::default();
            let mut totals = BTreeMap::<Vec<u8>, analytics::UsageCorrection>::new();
            for (row, reference) in rows {
                if reference.provider.as_str() == Some("google")
                    && reference.model.as_str().is_some_and(|model| {
                        crate::session::usage::gemini_write_schedule(model, row.cell.bucket)
                    })
                    && row.tokens[0] > Decimal::default()
                {
                    continue;
                }
                let key = row.cell.key();
                if !prices.contains_key(&reference) {
                    let cached = self
                        .prices
                        .lock()
                        .map_err(|_| Error::Rejected("Usage prices unavailable"))?
                        .get(&reference)
                        .filter(|(at, value)| {
                            value.is_some() || at.elapsed() < Duration::from_secs(60)
                        })
                        .map(|(_, value)| value.clone());
                    let pricing = if let Some(value) = cached {
                        value
                    } else {
                        let before = self.epoch();
                        let value = match self
                            .pricing
                            .as_ref()
                            .map(|reader| reader(&reference))
                            .transpose()
                        {
                            Ok(value) => value.flatten(),
                            Err(_) => {
                                tracing::warn!("Usage catalog pricing is unavailable");
                                None
                            }
                        };
                        let epoch = self
                            .epoch
                            .lock()
                            .map_err(|_| Error::Rejected("Usage epoch unavailable"))?;
                        if *epoch == before {
                            self.prices
                                .lock()
                                .map_err(|_| Error::Rejected("Usage prices unavailable"))?
                                .insert(reference.clone(), (Instant::now(), value.clone()));
                        }
                        value
                    };
                    page.prices.push(UsagePrice {
                        directory: reference.directory.clone(),
                        workspace_id: reference.workspace_id.clone(),
                        provider: reference.provider.clone(),
                        model: reference.model.clone(),
                        profile: reference.profile.clone(),
                        costs: pricing.as_ref().map(|pricing| analytics::UsageCosts {
                            provider: pricing.provider.clone(),
                            router: pricing.router.clone(),
                        }),
                    });
                    prices.insert(reference.clone(), pricing);
                }
                let choose = |costs: &[ycoding_schema::model::Cost]| {
                    costs
                        .iter()
                        .filter(|cost| {
                            cost.tier.as_ref().is_some_and(|tier| {
                                row.context > Decimal::from_i64(tier.size.get())
                            })
                        })
                        .min_by_key(|cost| {
                            std::cmp::Reverse(cost.tier.as_ref().map(|tier| tier.size.get()))
                        })
                        .or_else(|| costs.iter().find(|cost| cost.tier.is_none()))
                        .cloned()
                };
                let price = prices
                    .get(&reference)
                    .and_then(Option::as_ref)
                    .and_then(|pricing| {
                        choose(&pricing.provider).or_else(|| choose(&pricing.router))
                    });
                let (amount, requests) = if let Some(price) = price {
                    price_unpriced_row(&price, &row.tokens, row.requests)?
                } else {
                    (Decimal::default(), 0)
                };
                if requests > 0
                    && row.cell.family.as_str() == Some("backend")
                    && row.cell.span == 900_000
                    && let Some(features) = &mut features
                {
                    features.corrected(&row.cell, &amount, requests as u64);
                }
                if row.cell.family.as_str() == Some("session") && row.cell.span == 900_000 {
                    let total = totals
                        .entry(row.cell.session_total().key())
                        .or_insert_with(|| analytics::UsageCorrection {
                            amount: Decimal::default(),
                            requests: 0,
                            price_ref: reference.key(),
                        });
                    total.amount = total.amount.checked_add(&amount)?;
                    total.requests = total
                        .requests
                        .checked_add(requests)
                        .ok_or(Error::Rejected("Usage count overflow"))?;
                }
                page.corrections.push((
                    key,
                    analytics::UsageCorrection {
                        amount,
                        requests,
                        price_ref: reference.key(),
                    },
                ));
            }
            drop(permit);
            handle
                .append_usage(build, page)
                .map_err(usage_read::analytics_error)?;
            let mut totals = totals.into_iter();
            loop {
                let corrections = totals.by_ref().take(limit).collect::<Vec<_>>();
                if corrections.is_empty() {
                    break;
                }
                handle
                    .append_usage(
                        build,
                        UsageStagePage {
                            corrections,
                            ..UsageStagePage::default()
                        },
                    )
                    .map_err(usage_read::analytics_error)?;
            }
            std::thread::yield_now();
        }
        let _epoch = self
            .epoch
            .lock()
            .map_err(|_| Error::Rejected("Usage epoch unavailable"))?;
        self.prices
            .lock()
            .map_err(|_| Error::Rejected("Usage prices unavailable"))?
            .retain(|reference, _| prices.contains_key(reference));
        let keys = prices.keys().map(PricingRef::key).collect::<BTreeSet<_>>();
        self.price_epochs
            .lock()
            .map_err(|_| Error::Rejected("Usage prices unavailable"))?
            .retain(|key, _| keys.contains(key));
        drop(_epoch);
        Ok(())
    }

    fn prepare_buckets(
        &self,
        handle: &analytics::Handle,
        build: &analytics::UsageBuild,
    ) -> Result<(), Error> {
        let session = "session".into();
        let start = tuple_key(&[KeyPart::String(&session), KeyPart::I64(1)]);
        let end = usage_read::upper(&tuple_key(&[KeyPart::String(&session)]));
        let mut after = None;
        loop {
            let (permit, batch) = acquire_optional_slice(self.governor())?;
            let limit = batch.analytics_facts.clamp(1, analytics::BATCH_SIZE);
            let mut slice =
                SliceTracker::new(limit, batch.max_bytes, batch.max_slice, Instant::now());
            let (rows, next) = {
                let snapshot = self.sessions.client.snapshot()?;
                let rows = readable::<ycoding_store::usage_cells::CellTable>(
                    &snapshot,
                    after
                        .as_deref()
                        .map_or(Bound::Included(start.as_slice()), Bound::Excluded),
                    Bound::Excluded(&end),
                    limit,
                )?;
                let mut selected = Vec::with_capacity(rows.len());
                let mut last_key = None;
                for (source, row) in rows {
                    let est = std::mem::size_of_val(&row).saturating_add(128);
                    if !slice.can_hold(est) {
                        break;
                    }
                    last_key = Some(source.clone());
                    slice.record(est);
                    let Some(row) = row else { continue };
                    selected.push(row);
                }
                (selected, last_key)
            };
            drop(permit);
            if next.is_none() {
                break;
            }
            after = next;
            let mut page = UsageStagePage::default();
            for row in rows {
                page.buckets
                    .push((row.family, row.span, row.dimensions.session_id, row.bucket));
            }
            handle
                .append_usage(build, page)
                .map_err(usage_read::analytics_error)?;
            std::thread::yield_now();
        }
        Ok(())
    }
}

const STAGE: &str = "usage projection";

type Readable<R> = Vec<(Vec<u8>, Option<R>)>;

fn readable<T: TableSpec>(
    snapshot: &Snapshot,
    lower: Bound<&[u8]>,
    upper: Bound<&[u8]>,
    limit: usize,
) -> Result<Readable<T::Record>, Error> {
    Ok(snapshot
        .scan_each::<T>(lower, upper, limit)?
        .into_iter()
        .map(|(key, row)| {
            let row = row
                .inspect_err(|_| {
                    crate::skip::report(STAGE, &crate::skip::item(&key), crate::skip::UNREADABLE)
                })
                .ok();
            (key, row)
        })
        .collect())
}

fn encode_price((reference, value): (&PricingRef, &Option<Pricing>)) -> JsonValue {
    let optional = |value: &Option<LosslessString>| {
        value.as_ref().map_or(JsonValue::Null, DomainEncode::encode)
    };
    let costs =
        |costs: &[model::Cost]| JsonValue::Array(costs.iter().map(DomainEncode::encode).collect());
    JsonValue::Array(vec![
        reference.directory.encode(),
        optional(&reference.workspace_id),
        reference.provider.encode(),
        reference.model.encode(),
        optional(&reference.profile),
        value.as_ref().map_or(JsonValue::Null, |pricing| {
            JsonValue::Array(vec![costs(&pricing.provider), costs(&pricing.router)])
        }),
    ])
}

fn decode_prices(stored: &JsonValue) -> Option<Vec<(PricingRef, Option<Pricing>)>> {
    let JsonValue::Array(rows) = stored else {
        return None;
    };
    rows.iter()
        .map(|row| {
            let JsonValue::Array(parts) = row else {
                return None;
            };
            let [directory, workspace, provider, model, profile, value] = parts.as_slice() else {
                return None;
            };
            let required = |value: &JsonValue| LosslessString::decode(value).ok();
            let optional = |value: &JsonValue| match value {
                JsonValue::Null => Some(None),
                value => required(value).map(Some),
            };
            let costs = |value: &JsonValue| {
                let JsonValue::Array(costs) = value else {
                    return None;
                };
                costs
                    .iter()
                    .map(|cost| model::Cost::decode(cost).ok())
                    .collect::<Option<Vec<_>>>()
            };
            let pricing = match value {
                JsonValue::Null => None,
                JsonValue::Array(sides) => {
                    let [provider, router] = sides.as_slice() else {
                        return None;
                    };
                    Some(Pricing {
                        provider: costs(provider)?,
                        router: costs(router)?,
                    })
                }
                _ => return None,
            };
            Some((
                PricingRef {
                    directory: required(directory)?,
                    workspace_id: optional(workspace)?,
                    provider: required(provider)?,
                    model: required(model)?,
                    profile: optional(profile)?,
                },
                pricing,
            ))
        })
        .collect()
}

fn acquire_optional_slice(
    governor: &Governor,
) -> Result<(OptionalCpuPermit<'_>, BatchPolicy), Error> {
    governor
        .acquire_optional_blocking(Duration::from_millis(5))
        .map_err(|_| Error::Rejected("Usage analytics CPU permit re-entry blocked"))
}

fn prepare_costs(
    client: &ycoding_store::Client,
    handle: &analytics::Handle,
    build: &analytics::UsageBuild,
    governor: &Governor,
) -> Result<(), Error> {
    let (permit, batch) = acquire_optional_slice(governor)?;
    let limit = batch.rebuild_rows.clamp(1, analytics::BATCH_SIZE);
    let (scopes, prompts) = handle
        .read_usage_candidate(build, |data| {
            let snapshot = client.snapshot()?;
            crate::session::usage_accounting::stage(&snapshot, data)
        })
        .map_err(usage_read::analytics_error)??;
    drop(permit);
    let mut scopes = scopes.into_iter();
    let mut prompts = prompts.into_iter();
    loop {
        let (permit, batch) = acquire_optional_slice(governor)?;
        let chunk = batch.rebuild_rows.min(limit).max(1);
        let page = UsageStagePage {
            cost_scopes: scopes.by_ref().take(chunk).collect(),
            cost_prompts: prompts.by_ref().take(chunk).collect(),
            ..UsageStagePage::default()
        };
        drop(permit);
        if page.cost_scopes.is_empty() && page.cost_prompts.is_empty() {
            return Ok(());
        }
        handle
            .append_usage(build, page)
            .map_err(usage_read::analytics_error)?;
        std::thread::yield_now();
    }
}

fn hint(
    snapshot: &mut Snapshot,
    session: &LosslessString,
    input: &LosslessString,
) -> Result<UsageHint, Error> {
    usage_read::identity(session)?;
    usage_read::identity(input)?;
    let input = usage_anchor::Ref {
        session_id: session::Id::new(session.clone())
            .map_err(|error| Error::Record(Box::new(error)))?,
        input_id: session_message_id::Id::new(input.clone())
            .map_err(|error| Error::Record(Box::new(error)))?,
    };
    let resolved = crate::session::usage_attribution::resolve(snapshot, &input)?;
    if let Some(anchor) = &resolved {
        validate_anchor(anchor)?;
    }
    let started = crate::session::usage_attribution::started(snapshot, &input)?;
    Ok(UsageHint {
        input,
        resolved,
        started,
    })
}

fn validate_model(model: &ycoding_schema::model::Ref) -> Result<(), Error> {
    usage_read::identity(&model.provider_id.0)?;
    usage_read::identity(&model.id)?;
    if let Some(profile) = &model.profile {
        usage_read::identity(&profile.0)?;
    }
    if let Some(variant) = &model.variant {
        usage_read::identity(variant)?;
    }
    Ok(())
}

fn validate_anchor(anchor: &usage_anchor::Ref) -> Result<(), Error> {
    usage_read::identity(anchor.session_id.as_lossless())?;
    usage_read::identity(anchor.input_id.as_lossless())?;
    Ok(())
}

fn price_unpriced_row(
    price: &ycoding_schema::model::Cost,
    tokens: &[Decimal],
    requests: i64,
) -> Result<(Decimal, i64), Error> {
    let amount = tokens[0]
        .checked_mul(&Decimal::from_f64(price.input.get())?)?
        .checked_add(
            &tokens[1]
                .checked_add(&tokens[2])?
                .checked_mul(&Decimal::from_f64(price.output.get())?)?,
        )?
        .checked_add(&tokens[3].checked_mul(&Decimal::from_f64(price.cache.read.get())?)?)?
        .checked_add(&tokens[4].checked_mul(&Decimal::from_f64(price.cache.write.get())?)?)?
        .scale10(6)?;
    Ok((amount, requests))
}

fn standard_zones(server: Option<&str>) -> Vec<Option<LosslessString>> {
    let mut zones = vec![None];
    if let Some(zone) = server
        .map(|zone| zone.trim().trim_start_matches(':'))
        .filter(|zone| !zone.is_empty())
    {
        zones.push(Some(LosslessString::from(zone)));
    }
    zones
}

fn namespace(value: &LosslessString) -> LosslessString {
    value
        .to_utf8()
        .unwrap_or_else(|_| String::from_utf16_lossy(&value.code_units().collect::<Vec<_>>()))
        .chars()
        .take(8)
        .collect::<String>()
        .into()
}

#[cfg(test)]
pub(crate) static ANALYTICS_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use ycoding_schema::{DomainDecode, model, parse_json};

    #[test]
    fn media_telemetry_prices_only_ordinary_requests_not_subscription_helpers() {
        use ycoding_store::{
            Metadata, Options, Store, native, resources::UsageAnalyticsRequest, session::Document,
        };

        let _serial = ANALYTICS_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([79; 16], 1),
        )
        .unwrap();
        let client = store.client();
        client.submit(|tx| {
            for (i, (agent, source, provider, id, profile)) in [
                ("image_gen", "prompt", "openai", "gpt-image-2", None),
                ("image_gen", "prompt", "antigravity", "image-generator", None),
                ("voice", "prompt", "fixture", "live-model", None),
                ("build", "step", "antigravity", "image-generator", None),
                ("image_gen", "prompt", "openai", "gpt-image-2", Some("paid")),
                ("prompt", "prompt", "openai", "text", None),
            ].into_iter().enumerate() {
                let n = i as i64 + 1;
                UsageAnalyticsRequestTable::insert(tx, &UsageAnalyticsRequest {
                    id: format!("prq_price_{n}").into(), session_id:"ses_price".into(),
                    project_id:"prj_price".into(), directory:"/synthetic".into(), workspace_id: None,
                    session_updated: 1, agent: agent.into(), source: source.into(), request: n, attempts: 1,
                    model: Document::from_domain(&model::Ref {
                        provider_id: provider::Id(provider.into()), id:id.into(),
                        variant:None, profile:profile.map(|p| model::ProfileName(p.into())),
                    })?,
                    usage_anchor: None, task_path: Document::new(parse_json("[]").unwrap())?,
                    continuation:"full".into(), invalidation:"provider-not-reported".into(),
                    prompt_cache_key:"synthetic".into(), cache_read_reported:None, cache_write_reported:None,
                    usage_reported:Some(1), cost:None, timing:None,
                    tokens:Document::new(parse_json(r#"{"input":1000000,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}"#).unwrap())?,
                    time_created: n*1000, outcome:Some("completed".into()),
                })?;
            }
            Ok(())
        }).unwrap().wait().unwrap();
        let root = std::env::temp_dir().join(format!(
            "ycoding-media-pricing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let engine = analytics::reports::start(client.clone(), &root).unwrap();
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
        let reads = Arc::new(Mutex::new(Vec::new()));
        let observed = reads.clone();
        let rate = model::Cost::decode(
            &parse_json(r#"{"input":2,"output":6,"cache":{"read":0.5,"write":2.5}}"#).unwrap(),
        )
        .unwrap();
        let sessions = store::Service::new(client.clone());
        let views = Service::new(
            sessions.clone(),
            Some(Arc::new(move |reference| {
                observed
                    .lock()
                    .unwrap()
                    .push((reference.model.clone(), reference.profile.clone()));
                Ok(Some(Pricing {
                    provider: vec![rate.clone()],
                    router: vec![],
                }))
            })),
        );
        assert!(views.publish().unwrap());
        sessions.request_usage(None, None, None).unwrap();
        client.analytics().unwrap().prepare_presentations().unwrap();
        let summary = sessions.usage_all().unwrap();
        engine.shutdown().unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        store.shutdown().unwrap();
        let mut reads = reads.lock().unwrap();
        reads.sort();
        assert_eq!(
            *reads,
            [
                ("gpt-image-2".into(), Some("paid".into())),
                ("image-generator".into(), None),
                ("text".into(), None)
            ]
        );
        let coverage = summary.cost_coverage.unwrap();
        assert_eq!(coverage.priced_requests.get(), 3);
        assert_eq!(coverage.unpriced_requests.get(), 3);
        assert_eq!(summary.cost.unwrap().get(), 6.0);
    }

    #[test]
    fn reported_zero_token_rows_can_be_priced_at_paid_and_free_rates() {
        let paid = model::Cost::decode(
            &parse_json(r#"{"input":2,"output":6,"cache":{"read":0.5,"write":2.5}}"#).unwrap(),
        )
        .unwrap();
        let free = model::Cost::decode(
            &parse_json(r#"{"input":0,"output":0,"cache":{"read":0,"write":0}}"#).unwrap(),
        )
        .unwrap();
        let zero_tokens = vec![Decimal::default(); 5];
        assert_eq!(
            price_unpriced_row(&paid, &zero_tokens, 3).unwrap(),
            (Decimal::default(), 3)
        );
        assert_eq!(
            price_unpriced_row(&free, &zero_tokens, 3).unwrap(),
            (Decimal::default(), 3)
        );
        let reported_tokens = vec![
            Decimal::from_i64(1_000_000),
            Decimal::from_i64(500_000),
            Decimal::default(),
            Decimal::default(),
            Decimal::default(),
        ];
        let (amount, requests) = price_unpriced_row(&paid, &reported_tokens, 2).unwrap();
        assert_eq!(requests, 2);
        assert!((amount.to_f64().unwrap() - 5.0).abs() < 1e-12);
    }

    #[test]
    fn usage_source_tables_fence_receipts_but_not_event_message_or_credential_tables() {
        assert!(
            USAGE_SOURCE_TABLES.contains(&AdmissionReceiptTable::NAME),
            "restored or replaced admission receipts change request attribution"
        );
        for excluded in [
            ycoding_store::session::EventTable::NAME,
            MessageTable::NAME,
            ycoding_store::resources::CredentialTable::NAME,
        ] {
            assert!(
                !USAGE_SOURCE_TABLES.contains(&excluded),
                "{excluded} should not invalidate UsageData"
            );
        }
    }

    #[test]
    fn standard_zones_registers_utc_once_without_duplicating_missing_server_zone() {
        assert_eq!(standard_zones(None), vec![None]);
        assert_eq!(standard_zones(Some("")), vec![None]);
        assert_eq!(standard_zones(Some(":")), vec![None]);
        assert_eq!(
            standard_zones(Some(":Asia/Bangkok")),
            vec![None, Some("Asia/Bangkok".into())]
        );
    }

    #[test]
    fn register_standard_prunes_expired_day_rollover_keys() {
        use ycoding_store::{Metadata, Options, Store, analytics, native};

        let _serial = ANALYTICS_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([77; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let root = std::env::temp_dir().join(format!(
            "ycoding-register-standard-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let engine = analytics::reports::start(client.clone(), &root).unwrap();
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
        let views = Service::new(store::Service::new(client.clone()), None);
        assert!(views.publish().unwrap());

        let day_one = 1_789_000_000_000_i64;
        let day_three = day_one + 2 * 86_400_000_i64;
        views.register_standard(day_one).unwrap();
        let old_input = usage_read::standard(day_one, None).unwrap().remove(0);
        let old_key = usage_read::presentation_key(None, Some(&old_input)).unwrap();
        assert!(engine.is_standard_presentation(&old_key).unwrap());

        views.register_standard(day_three).unwrap();
        assert!(!engine.is_standard_presentation(&old_key).unwrap());

        engine.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        store.shutdown().unwrap();
    }

    #[test]
    fn usage_view_publish_respects_governor_batch_limits_and_starvation_free_progress() {
        use crate::exec::{budgets::MIB, governor::GaugeSample};
        use ycoding_store::{Metadata, Options, Store, analytics, native};

        let active_gov = Arc::new(Governor::new(12));
        active_gov.evaluate(
            GaugeSample {
                managed_bytes: 30 * MIB,
                active_sessions: 2,
                ..GaugeSample::default()
            },
            Instant::now(),
        );
        let (active_permit, active_batch) = acquire_optional_slice(&active_gov).unwrap();
        assert!(!active_permit.is_starvation_fallback());
        assert_eq!(
            active_batch.analytics_facts,
            BatchPolicy::PILOT.analytics_facts
        );
        drop(active_permit);

        let critical_gov = Arc::new(Governor::new(12));
        critical_gov.evaluate(
            GaugeSample {
                managed_bytes: 146 * MIB,
                active_sessions: 2,
                ..GaugeSample::default()
            },
            Instant::now(),
        );
        assert_eq!(critical_gov.current().optional_cpu_permits, 0);
        let (starved_permit, starved_batch) = acquire_optional_slice(&critical_gov).unwrap();
        assert!(starved_permit.is_starvation_fallback());
        assert!(starved_batch.analytics_facts < BatchPolicy::PILOT.analytics_facts);
        assert!(starved_batch.rebuild_rows < BatchPolicy::PILOT.rebuild_rows);
        drop(starved_permit);

        let _serial = ANALYTICS_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([78; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let root = std::env::temp_dir().join(format!(
            "ycoding-usage-governor-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let engine = analytics::reports::start(client.clone(), &root).unwrap();
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
        let views = Service::new(store::Service::new(client.clone()), None)
            .with_governor(Arc::clone(&critical_gov));
        assert!(views.publish().unwrap());

        engine.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        store.shutdown().unwrap();
    }

    #[derive(Clone, Copy)]
    enum ConcurrentMutation {
        WithdrawPending,
        InsertMessage,
        DisableConsent,
    }

    fn exercise_concurrent_feature_change(mutation: ConcurrentMutation) {
        use crate::session::pending::{Control, Request};
        use ring::rand::{SecureRandom, SystemRandom};
        use ycoding_schema::{
            ObjectEncoder, event, schema::AbsolutePath, session_delivery::Delivery,
            session_message, session_pending,
        };
        use ycoding_store::{
            Metadata, Options, Store, native,
            project::Project,
            resources::{Consent, ConsentTable, UsageAnalyticsRequest},
            session::{Document, Message, NewEvent},
        };

        let _serial = ANALYTICS_TEST_LOCK
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut identity = [0; 16];
        SystemRandom::new().fill(&mut identity).unwrap();
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new(identity, 1),
        )
        .unwrap();
        let client = store.client();
        let sessions = store::Service::new(client.clone());
        let runtime = compio::runtime::Runtime::new().unwrap();
        let now = 1_700_000_000_000_i64;
        let project_dir = std::env::temp_dir().join(format!(
            "ycoding-usage-race-proj-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&project_dir).unwrap();
        let project_path = AbsolutePath::new(project_dir.to_str().unwrap()).unwrap();
        let location = location::Ref {
            directory: project_path.clone(),
            workspace_id: None,
        };
        let event_id = || {
            let mut bytes = [0; 14];
            SystemRandom::new().fill(&mut bytes).unwrap();
            event::Id::create(&mut Default::default(), now as f64, bytes).unwrap()
        };
        let ses_id = session::Id::new("ses_usage_race").unwrap();
        runtime
            .block_on(sessions.record_project(
                Project {
                    id: "prj_usage_race".into(),
                    worktree: project_path.as_lossless().clone(),
                    vcs: None,
                    name: None,
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: now,
                    time_updated: now,
                    time_initialized: None,
                    sandboxes: Vec::new(),
                    commands: None,
                },
                Some(project_path.as_lossless().clone()),
            ))
            .unwrap();
        runtime
            .block_on(
                sessions.create(NewEvent {
                    id: event_id().into_lossless(),
                    aggregate_id: ses_id.as_lossless().clone(),
                    type_: "session.created.2".into(),
                    created: now,
                    data: ObjectEncoder::new()
                        .field("sessionID", &ses_id)
                        .field("projectID", "prj_usage_race")
                        .field("location", &location)
                        .field("scope", &session::Scope::Bound)
                        .field("title", "Usage publish race")
                        .field("created", &(now as f64))
                        .finish(),
                }),
            )
            .unwrap();
        let admit_event = event_id();
        let input_id = session_message::Id::from_event(&admit_event);
        runtime
            .block_on(sessions.admit_input(Request {
                id: input_id.clone(),
                session_id: ses_id.clone(),
                event_id: admit_event,
                created: now,
                input: session_pending::Message::User(session_pending::UserMessage {
                    delivery: Delivery::Queue,
                    data: session_pending::UserData {
                        text: "Queued before concurrent mutation".into(),
                        files: None,
                        agents: None,
                        metadata: None,
                    },
                }),
            }))
            .unwrap();
        let req1_session_id = ses_id.as_lossless().clone();
        let req1_directory = project_path.as_lossless().clone();
        client
            .submit(move |tx| {
                UsageAnalyticsRequestTable::insert(
                    tx,
                    &UsageAnalyticsRequest {
                        id: "prq_usage_race_1".into(),
                        session_id: req1_session_id,
                        project_id: "prj_usage_race".into(),
                        directory: req1_directory,
                        workspace_id: None,
                        session_updated: now,
                        agent: "prompt".into(),
                        source: "prompt".into(),
                        request: 1,
                        attempts: 1,
                        model: Document::from_domain(&model::Ref {
                            provider_id: provider::Id("openai".into()),
                            id: "gpt-race".into(),
                            variant: None,
                            profile: None,
                        })?,
                        usage_anchor: None,
                        task_path: Document::new(parse_json("[]").unwrap())?,
                        continuation: "full".into(),
                        invalidation: "provider-not-reported".into(),
                        prompt_cache_key: "synthetic".into(),
                        cache_read_reported: None,
                        cache_write_reported: None,
                        usage_reported: Some(1),
                        cost: None,
                        timing: None,
                        tokens: Document::new(
                            parse_json(r#"{"input":1000,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}"#)
                                .unwrap(),
                        )?,
                        time_created: now,
                        outcome: Some("completed".into()),
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        let root = std::env::temp_dir().join(format!(
            "ycoding-usage-race-analytics-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let engine = analytics::reports::start(client.clone(), &root).unwrap();
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}

        let arm = Arc::new(AtomicBool::new(false));
        let fired = Arc::new(AtomicBool::new(false));
        let hook_arm = arm.clone();
        let hook_fired = fired.clone();
        let hook_client = client.clone();
        let hook_sessions = sessions.clone();
        let hook_ses_id = ses_id.clone();
        let hook_input_id = input_id.clone();
        let pricing: PricingReader = Arc::new(move |_| {
            if hook_arm.load(Ordering::Acquire) && !hook_fired.swap(true, Ordering::AcqRel) {
                match mutation {
                    ConcurrentMutation::WithdrawPending => {
                        let rt = compio::runtime::Runtime::new().unwrap();
                        assert!(
                            rt.block_on(hook_sessions.control_pending(
                                &hook_ses_id,
                                &hook_input_id,
                                Control::Remove,
                                now + 1,
                            ))
                            .unwrap()
                        );
                    }
                    ConcurrentMutation::InsertMessage => {
                        hook_client
                            .submit(move |tx| {
                                MessageTable::put(
                                    tx,
                                    &Message {
                                        id: "msg_concurrent_race".into(),
                                        session_id: "ses_usage_race".into(),
                                        type_: "user".into(),
                                        seq: 1,
                                        time_created: now + 1,
                                        time_updated: now + 1,
                                        data: parse_json(r#"{"text":"concurrent"}"#).unwrap(),
                                    },
                                )
                            })?
                            .wait()?;
                    }
                    ConcurrentMutation::DisableConsent => {
                        hook_client
                            .submit(move |tx| {
                                ConsentTable::put(
                                    tx,
                                    &Consent {
                                        id: 1,
                                        enabled: 0,
                                        notice_version: 1,
                                        decided_at: now + 1,
                                    },
                                )
                            })?
                            .wait()?;
                    }
                }
            }
            Ok(None)
        });
        let views = Service::new(sessions.clone(), Some(pricing));
        assert!(views.publish().unwrap());
        let baseline = engine.usage_data().unwrap().unwrap();
        let baseline_pub = views.last_publication();
        let baseline_features = views
            .features(&baseline.revision)
            .expect("baseline features missing");
        assert_eq!(baseline_features.as_of, baseline.as_of);
        assert_eq!(baseline_features.collection.as_str(), Some("undecided"));
        fn admission_row(
            report: &ycoding_schema::feature_value::Report,
        ) -> &ycoding_schema::feature_value::Row {
            report
                .rows
                .iter()
                .find(|row| row.id.as_str() == Some("run.admission"))
                .expect("missing run.admission")
        }
        assert_eq!(admission_row(&baseline_features).pending.unwrap().get(), 1);
        assert_eq!(admission_row(&baseline_features).unknown.unwrap().get(), 0);

        // Trigger a second rebuild where the mutation fires inside prepare_prices.
        let req2_session_id = ses_id.as_lossless().clone();
        let req2_directory = project_path.as_lossless().clone();
        client
            .submit(move |tx| {
                UsageAnalyticsRequestTable::insert(
                    tx,
                    &UsageAnalyticsRequest {
                        id: "prq_usage_race_2".into(),
                        session_id: req2_session_id,
                        project_id: "prj_usage_race".into(),
                        directory: req2_directory,
                        workspace_id: None,
                        session_updated: now + 2,
                        agent: "prompt".into(),
                        source: "prompt".into(),
                        request: 2,
                        attempts: 1,
                        model: Document::from_domain(&model::Ref {
                            provider_id: provider::Id("openai".into()),
                            id: "gpt-race-2".into(),
                            variant: None,
                            profile: None,
                        })?,
                        usage_anchor: None,
                        task_path: Document::new(parse_json("[]").unwrap())?,
                        continuation: "full".into(),
                        invalidation: "provider-not-reported".into(),
                        prompt_cache_key: "synthetic".into(),
                        cache_read_reported: None,
                        cache_write_reported: None,
                        usage_reported: Some(1),
                        cost: None,
                        timing: None,
                        tokens: Document::new(
                            parse_json(r#"{"input":2000,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}"#)
                                .unwrap(),
                        )?,
                        time_created: now + 2,
                        outcome: Some("completed".into()),
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
        let _ = ycoding_store::usage_cells::consume(&client).unwrap();
        arm.store(true, Ordering::Release);

        let first = views.publish().unwrap();
        assert!(fired.load(Ordering::Acquire), "hook must have fired");
        assert!(
            !first,
            "stale feature candidate must retry cleanly instead of completing"
        );
        assert_eq!(
            views.last_publication(),
            baseline_pub,
            "must not advance last_publication on retry (would emit torn notice)"
        );
        assert!(
            views.refresh_in().unwrap().is_none(),
            "retry must not be delayed behind refresh_in cooldown"
        );
        if matches!(mutation, ConcurrentMutation::DisableConsent) {
            assert!(
                engine.usage_data().unwrap().is_none(),
                "revoked consent publication must expose exactly None"
            );
            assert!(
                views.features(&baseline.revision).is_none(),
                "old consent feature report must not be served after consent change"
            );
        } else {
            let after_retry = engine.usage_data().unwrap().unwrap();
            assert_eq!(
                after_retry.as_of, baseline.as_of,
                "must not advance UsageData as_of without matching feature report"
            );
            assert_eq!(
                views.features(&after_retry.revision).as_ref(),
                Some(&baseline_features),
                "previous consistent feature report must remain intact"
            );
        }

        // Retry publishes the updated accounting and feature evidence atomically.
        assert!(views.publish().unwrap());
        let recovered = engine.usage_data().unwrap().unwrap();
        assert!(recovered.as_of > baseline.as_of);
        let recovered_features = views
            .features(&recovered.revision)
            .expect("recovered features missing");
        assert_eq!(recovered_features.as_of, recovered.as_of);
        assert_eq!(recovered_features.revision, recovered.revision);
        match mutation {
            ConcurrentMutation::WithdrawPending => {
                assert_eq!(admission_row(&recovered_features).pending.unwrap().get(), 0);
                assert_eq!(admission_row(&recovered_features).unknown.unwrap().get(), 1);
            }
            ConcurrentMutation::InsertMessage => {
                assert_eq!(admission_row(&recovered_features).pending.unwrap().get(), 1);
            }
            ConcurrentMutation::DisableConsent => {
                assert_eq!(recovered_features.collection.as_str(), Some("disabled"));
                let telemetry = recovered_features
                    .rows
                    .iter()
                    .find(|row| row.id.as_str() == Some("analytics.telemetry"))
                    .expect("missing analytics.telemetry");
                assert_eq!(telemetry.status.as_str(), Some("disabled"));
                assert_eq!(
                    telemetry.reason.as_ref().and_then(|r| r.as_str()),
                    Some("collection_disabled")
                );
                assert_eq!(admission_row(&recovered_features).pending.unwrap().get(), 1);
            }
        }

        engine.shutdown().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&project_dir);
        store.shutdown().unwrap();
    }

    #[test]
    fn concurrent_pending_change_during_publish_retries_without_torn_features() {
        exercise_concurrent_feature_change(ConcurrentMutation::WithdrawPending);
    }

    #[test]
    fn concurrent_message_change_during_publish_retries_without_torn_features() {
        exercise_concurrent_feature_change(ConcurrentMutation::InsertMessage);
    }

    #[test]
    fn concurrent_consent_change_during_publish_retries_without_stale_consent() {
        exercise_concurrent_feature_change(ConcurrentMutation::DisableConsent);
    }
}
