mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

#[path = "../../core/tests/report_support/prepared.rs"]
mod prepared_support;
mod support;
mod telemetry_support;

use prost::Message;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, mpsc},
    time::Duration,
};
use support::{CATALOG, Client, machine, record, rejected, session_scope, success, text, units};
use telemetry_support::{batch, consent, query};
use ycoding_core::exec::timeout;
use ycoding_core::process::guardrails::{Limits, Settings};
use ycoding_core::resources::{agent, model::quota};
use ycoding_core::session::{
    execution::{Execution, Locations, Runner},
    run_coordinator, store,
};
use ycoding_core::ycoding_schema::{
    DomainDecode, LosslessString, model, parse_json, provider, provider_usage,
    schema::NonNegativeInt,
};
use ycoding_core::ycoding_store::{
    KeyPart, Metadata, Options, Store, analytics, project,
    resources::{Request, RequestTable, UsageAnalyticsRequest, UsageAnalyticsRequestTable},
    session::{Document, NewEvent, SessionTable},
    tuple_key,
};
use ycoding_protocol::{connection::Budgets, connection::Outcome, v5};
use ycoding_runtime::{
    Configuration, Core, Identity, LocalAuth, ProviderUsageServices, Services, SnapshotSettings,
    serve_with, standard,
};

const FIRST_ROWS: usize = 6;
const OVERFLOW_ROWS: usize = analytics::INTENT_LIMIT + 1;
const HEAVY: &str = "SELECT sum(i::HUGEINT * (i % 97)) FROM range(1000000000000) t(i)";

struct NoRunner;
impl Locations for NoRunner {
    fn get(
        &self,
        _: &ycoding_core::ycoding_schema::session::Info,
    ) -> Result<Arc<dyn Runner>, run_coordinator::Error> {
        Err(run_coordinator::Error::Closed)
    }
}

struct Flow {
    core: Core,
    store: ycoding_core::ycoding_store::Client,
    quota: Arc<quota::Service>,
    views: ycoding_core::usage_view::Service,
}

const QUOTA_GENERATION: u64 = 1;

impl Flow {
    fn prepare_usage(&self) {
        prepared_support::publish(&self.store, &self.views);
        let input = ycoding_core::ycoding_schema::provider_request::ReportInput::decode(
            &parse_json(r#"{"group":"session","from":1761438600000}"#).unwrap(),
        )
        .unwrap();
        self.views
            .refresh_prepared(std::slice::from_ref(&input))
            .unwrap();
        self.store
            .analytics()
            .unwrap()
            .prepare_presentations()
            .unwrap();
        assert!(self.views.read_prepared(&[input]).unwrap().is_some());
    }

    async fn publish(&self) {
        let reference = ycoding_core::ycoding_schema::location::Ref {
            directory: ycoding_core::ycoding_schema::schema::AbsolutePath::new("/project").unwrap(),
            workspace_id: None,
        };
        assert!(
            self.quota
                .publish(
                    &self.views,
                    &reference,
                    QUOTA_GENERATION,
                    &[provider::Id("fixture-quota".into())],
                    NonNegativeInt::new(1_791_875_000_000).unwrap(),
                )
                .await
                .unwrap()
        );
        let publication = self
            .quota
            .prepared(&reference, QUOTA_GENERATION)
            .unwrap()
            .expect("current quota publication");
        if self
            .store
            .analytics()
            .ok()
            .and_then(|handle| handle.prepared_revision().ok().flatten())
            .is_none()
        {
            assert!(publication.accounting_revision.is_none());
        }
    }
}

fn flow() -> &'static Flow {
    static FLOW: OnceLock<Flow> = OnceLock::new();
    FLOW.get_or_init(|| {
        let path = match std::env::var_os("YCODING_REPORT_FLOW_STORE") {
            Some(path) => PathBuf::from(path),
            None => std::env::temp_dir()
                .join(format!(
                    "ycoding-report-flow-runtime-{}",
                    std::process::id()
                ))
                .join("runtime.redb"),
        };
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let fresh = !path.exists();
        let store = if fresh {
            Store::initialize(&path, Options::core(), CATALOG, Metadata::new([67; 16], 1)).unwrap()
        } else {
            Store::open(&path, Options::core(), CATALOG).unwrap()
        };
        if fresh {
            store
                .submit(|tx| {
                    project::ProjectTable::insert(
                        tx,
                        &project::Project {
                            id: "prj_one".into(),
                            worktree: "/project".into(),
                            vcs: None,
                            name: None,
                            icon_url: None,
                            icon_url_override: None,
                            icon_color: None,
                            time_created: 1,
                            time_updated: 1,
                            time_initialized: None,
                            sandboxes: vec![],
                            commands: None,
                        },
                    )
                })
                .unwrap()
                .wait()
                .unwrap();
        }
        let client = store.client();
        std::mem::forget(store);
        let execution = Execution::install(
            store::Service::new(client.clone()),
            Arc::new(NoRunner),
            ycoding_core::job::Jobs::new(),
            None,
        )
        .unwrap();
        let credentials = ycoding_core::resources::credential::Service::new(client.clone());
        let quota = Arc::new(
            quota::Service::new(credentials, quota::Endpoints::default())
                .unwrap()
                .with_store(client.clone()),
        );
        let clock: Arc<dyn ycoding_core::session::runner::Clock> =
            Arc::new(ycoding_core::session::runner::WallClock);
        let generation =
            ycoding_core::generation_activity::Service::new(clock.now(), clock.nanos());
        let state = path.parent().unwrap().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let mut core = Core::new(
            client.clone(),
            execution,
            configuration(),
            generation,
            state,
        );
        let views = ycoding_core::usage_view::Service::new(core.sessions.clone(), None);
        core.provider_usage = Some(Arc::new({
            let quota = quota.clone();
            move |_| {
                Ok(ProviderUsageServices {
                    quota: quota.clone(),
                    generation: QUOTA_GENERATION,
                })
            }
        }));
        Flow {
            core,
            store: client,
            quota,
            views,
        }
    })
}

fn configuration() -> Configuration {
    Configuration {
        helpers: None,
        agents: Arc::new(agent::Service::new(vec![agent::empty("build".into())])),
        publisher: Arc::new(|_| Ok(())),
        guardrails: Settings {
            workdir: "".into(),
            custom: Arc::new(Vec::new),
            enabled: true,
            limits: Limits::default(),
        },
        snapshots: SnapshotSettings {
            git: Arc::new(ycoding_core::platform::git::Service::new(16 * 1024 * 1024)),
            data: std::env::temp_dir().join(format!(
                "ycoding-report-flow-snapshots-{}",
                std::process::id()
            )),
            enabled: false,
        },
    }
}

async fn serve() -> (ycoding_runtime::Server, Client) {
    let services = Services {
        identity: Identity {
            version: "9.9.9-test".into(),
            pid: std::process::id() as u64,
            source_epoch: "source-epoch-test".into(),
        },
        auth: LocalAuth::disabled(),
        cors: Vec::new(),
        budgets: Budgets::default(),
        core: Some(flow().core.clone()),
    };
    let listener = compio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = serve_with(listener, services, standard().unwrap())
        .await
        .unwrap();
    let client = Client::open(server.address(), &[]).await.unwrap();
    (server, client)
}

struct Analytics {
    directory: PathBuf,
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Analytics {
    fn start(directory: &Path) -> Self {
        let (ready, started) = mpsc::sync_channel(1);
        let (stop, stopped) = mpsc::channel();
        let client = flow().store.clone();
        let private = directory.to_owned();
        let thread = std::thread::spawn(move || {
            let runtime = compio::runtime::Runtime::new().unwrap();
            let engine = analytics::reports::start(client.clone(), &private).unwrap();
            flow().prepare_usage();
            runtime.block_on(flow().publish());
            ready.send(()).unwrap();
            stopped.recv().unwrap();
            engine.shutdown().unwrap();
        });
        started.recv().unwrap();
        Self {
            directory: directory.to_owned(),
            stop: Some(stop),
            thread: Some(thread),
        }
    }
    fn stop(mut self) -> PathBuf {
        self.stop.take().unwrap().send(()).unwrap();
        self.thread.take().unwrap().join().unwrap();
        self.directory.clone()
    }
}

fn derived_file(directory: &Path) -> PathBuf {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "duckdb")
        })
        .unwrap()
}

#[derive(Clone)]
struct Usage {
    rows: BTreeMap<String, f64>,
}
impl Usage {
    fn logical(&self) -> u64 {
        self.rows.len() as u64
    }
    fn cost(&self) -> f64 {
        self.rows.values().sum()
    }
    fn reasoning(&self) -> f64 {
        3.0 * self.rows.len() as f64
    }
}

fn request(id: &str, session: &str, order: i64, cost: f64) -> Request {
    Request {
        id: id.into(),
        session_id: session.into(),
        input_id: None,
        assistant_message_id: None,
        connection_identity_digest: None,
        source: "step".into(),
        agent: "build".into(),
        model: Document::from_domain(&model::Ref {
            id: "model_flow".into(),
            provider_id: provider::Id("openai".into()),
            variant: None,
            profile: None,
        })
        .unwrap(),
        route_id: "private-route".into(),
        prompt_cache_key: "private-namespace".into(),
        system_digest: "private-system".into(),
        tool_digest: "private-tool".into(),
        request: order,
        attempts: 1,
        invalidation: "first-request".into(),
        continuation: "full".into(),
        usage_reported: Some(1),
        cache_read_reported: Some(1),
        cache_write_reported: None,
        timing: None,
        cost: Some(cost),
        tokens: Document::new(
            parse_json(r#"{"input":10,"output":2,"reasoning":3,"cache":{"read":4,"write":5}}"#)
                .unwrap(),
        )
        .unwrap(),
        time_created: 1_761_438_600_000 + order,
        usage_anchor: None,
        outcome: None,
    }
}

async fn insert_usage(usage: &mut Usage, from: usize, to: usize, sessions: &[&str]) {
    for chunk in (from..to).collect::<Vec<_>>().chunks(256) {
        let rows = chunk
            .iter()
            .map(|index| {
                let session = sessions[index % sessions.len()];
                (
                    format!("prq_flow_{index}"),
                    session.to_owned(),
                    *index as i64 + 1,
                    (*index % 5) as f64,
                )
            })
            .collect::<Vec<_>>();
        for row in &rows {
            usage.rows.insert(row.0.clone(), row.3);
        }
        flow()
            .store
            .submit(move |tx| {
                for row in &rows {
                    let ledger = request(&row.0, &row.1, row.2, row.3);
                    RequestTable::insert(tx, &ledger)?;
                    let session = tx
                        .get::<SessionTable>(&tuple_key(&[KeyPart::String(&ledger.session_id)]))?
                        .unwrap();
                    UsageAnalyticsRequestTable::insert(
                        tx,
                        &UsageAnalyticsRequest {
                            id: ledger.id,
                            session_id: ledger.session_id,
                            project_id: session.project_id,
                            directory: session.directory,
                            workspace_id: session.workspace_id,
                            session_updated: session.time_updated,
                            agent: ledger.agent,
                            source: ledger.source,
                            model: ledger.model,
                            usage_anchor: None,
                            task_path: Document::new(parse_json("[]").unwrap())?,
                            request: ledger.request,
                            attempts: ledger.attempts,
                            continuation: ledger.continuation,
                            invalidation: ledger.invalidation,
                            prompt_cache_key: LosslessString::from_utf16(
                                ledger.prompt_cache_key.code_units().take(8).collect(),
                            ),
                            usage_reported: Some(1),
                            cache_read_reported: ledger.cache_read_reported,
                            cache_write_reported: ledger.cache_write_reported,
                            tokens: ledger.tokens,
                            cost: ledger.cost,
                            timing: ledger.timing,
                            time_created: ledger.time_created,
                            outcome: ledger.outcome,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        settle_cells();
    }
}

fn settle_cells() {
    while ycoding_core::ycoding_store::usage_cells::consume(&flow().store)
        .unwrap()
        .position
        .behind()
        > 0
    {}
}

async fn delete_usage(usage: &mut Usage, ids: &[&str]) {
    for id in ids {
        usage.rows.remove(*id);
        let identity = tuple_key(&[KeyPart::String(&(*id).into())]);
        flow()
            .store
            .submit(move |tx| {
                RequestTable::delete(tx, &identity)?;
                UsageAnalyticsRequestTable::delete(tx, &identity).map(|_| ())
            })
            .unwrap()
            .await
            .unwrap();
        settle_cells();
    }
}

async fn read_usage(client: &mut Client) -> Outcome {
    client
        .call(
            "usage.report",
            machine(),
            v5::UsageReportRequest {
                additions: None,
                query: v5::SessionUsageReportQuery {
                    group: 5,
                    time_zone: None,
                    from: Some(1_761_438_600_000),
                    to: None,
                    offset: None,
                    limit: None,
                    sort: None,
                    order: None,
                    ..Default::default()
                },
            }
            .encode_to_vec(),
        )
        .await
}

fn assert_usage(outcome: Outcome, expected: &Usage) {
    let report: v5::UsageReportResult = success(outcome);
    assert_eq!(report.data.total.logical, expected.logical());
    assert_eq!(report.data.total.physical, expected.logical());
    assert_eq!(report.data.total.helpers, 0);
    assert_eq!(report.data.total.cost, Some(expected.cost()));
    assert_eq!(report.data.total.tokens.reasoning, expected.reasoning());
}

fn sample() -> v5::TelemetrySample {
    v5::TelemetrySample {
        kind: Some(v5::telemetry_sample::Kind::Value1(
            v5::TelemetryRequestSample {
                kind: 1,
                at: text("2026-10-04T12:00:00.000Z"),
                operation: 8,
                outcome: 1,
                reason: None,
                queue_ms: 5,
                settlement_ms: Some(20),
                total_ms: 25,
            },
        )),
    }
}

async fn telemetry_items(client: &mut Client) -> Result<usize, ()> {
    match client
        .call("telemetry.list", machine(), query(Some(60), None))
        .await
    {
        Outcome::Rejected(_) => Err(()),
        other => Ok(success::<v5::TelemetryListResult>(other)
            .data
            .data
            .items
            .len()),
    }
}

fn prompt_request(session: &str, id: &str) -> Vec<u8> {
    v5::SessionPromptRequest {
        params: v5::SessionPromptRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionPromptRequestPayload {
            text_upload: None,
            id: Some(text(id)),
            text: text("admission probe"),
            files: None,
            agents: None,
            metadata: None,
            delivery: Some(v5::SessionPromptRequestPayloadDelivery::Queue as i32),
            resume: Some(false),
        },
    }
    .encode_to_vec()
}

fn snapshot_request(session: &str) -> Vec<u8> {
    v5::SessionSnapshotRequest {
        params: v5::SessionSnapshotRequestParams {
            session_id: text(session),
        },
        query: v5::SessionSnapshotQuery {
            limit: Some(100),
            before: None,
            known_head: None,
            transcript: None,
            ..Default::default()
        },
    }
    .encode_to_vec()
}

fn diagnostics_request(session: &str) -> Vec<u8> {
    v5::SessionDiagnosticsRequest {
        params: v5::SessionDiagnosticsRequestParams {
            session_id: text(session),
        },
    }
    .encode_to_vec()
}

fn messages_request(session: &str) -> Vec<u8> {
    v5::SessionMessagesRequest {
        params: v5::SessionMessagesRequestParams {
            session_id: text(session),
        },
    }
    .encode_to_vec()
}

async fn quota_state(client: &mut Client) -> (i32, i32, i32) {
    let usage: v5::ProviderUsageGetResult = success(
        client
            .call(
                "providerUsage.get",
                v5::Scope {
                    target: Some(v5::scope::Target::Location(text("/project"))),
                },
                v5::ProviderUsageGetRequest {
                    params: v5::ProviderUsageGetRequestParams {
                        provider_id: text("fixture-quota"),
                    },
                    query: v5::ProviderUsageQuery {
                        location: None,
                        refresh: Some(false),
                    },
                }
                .encode_to_vec(),
            )
            .await,
    );
    (usage.data.status, usage.data.source, usage.data.stability)
}

struct Canonical {
    prompts: u32,
}
impl Canonical {
    async fn assert_operations(&mut self, client: &mut Client, session: &str, measured: bool) {
        self.prompts += 1;
        let id = format!("msg_flow_prompt_{}", self.prompts);
        let before = flow()
            .core
            .sessions
            .pending_list(&session.parse_id())
            .unwrap()
            .len();
        let _: v5::SessionPromptResult = success(
            client
                .call(
                    "session.prompt",
                    session_scope(session),
                    prompt_request(session, &id),
                )
                .await,
        );
        assert_eq!(
            flow()
                .core
                .sessions
                .pending_list(&session.parse_id())
                .unwrap()
                .len(),
            before + 1
        );
        assert!(
            flow()
                .core
                .sessions
                .promote_next_queued(&session.parse_id(), 100 + i64::from(self.prompts))
                .await
                .unwrap()
        );
        let history: v5::SessionMessagesResult = success(
            client
                .call(
                    "session.messages",
                    session_scope(session),
                    messages_request(session),
                )
                .await,
        );
        assert_eq!(history.data.data.items.len(), self.prompts as usize + 1);
        let snapshot: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope(session),
                    snapshot_request(session),
                )
                .await,
        );
        assert_eq!(
            snapshot.data.messages.items.len(),
            self.prompts as usize + 1
        );
        assert_eq!(units(&snapshot.data.session.id), session);
        let diagnostics: v5::SessionDiagnosticsResult = success(
            client
                .call(
                    "session.diagnostics",
                    session_scope(session),
                    diagnostics_request(session),
                )
                .await,
        );
        let diagnostics = diagnostics.data.expect("a recorded provider request");
        assert_eq!(diagnostics.requests.as_ref().unwrap().logical, 1);
        let speed = diagnostics
            .generation_speed
            .as_ref()
            .expect("selected model history");
        assert!(speed.model.is_some());
        assert_eq!(speed.latest.is_some(), measured);
        assert_eq!(speed.recent.items.is_empty(), !measured);
        if let Some(latest) = &speed.latest {
            assert_eq!(latest.tokens_per_second, 6.0);
        }
        assert_eq!(snapshot.data.generation_speed, diagnostics.generation_speed);
        flow().publish().await;
        assert_eq!(quota_state(client).await, (1, 6, 3));
    }
}

trait ParseId {
    fn parse_id(&self) -> ycoding_core::ycoding_schema::session::Id;
}
impl ParseId for str {
    fn parse_id(&self) -> ycoding_core::ycoding_schema::session::Id {
        ycoding_core::ycoding_schema::session::Id::decode(
            &ycoding_core::ycoding_schema::JsonValue::String(self.into()),
        )
        .unwrap()
    }
}

async fn seed_session(id: &str) {
    let row = record(id);
    flow()
        .store
        .submit(move |tx| SessionTable::insert(tx, &row))
        .unwrap()
        .await
        .unwrap();
}

async fn record_provider_request(session: &str) {
    let service = store::Service::new(flow().store.clone());
    for (kind, suffix, fields) in [
        (
            "session.step.started.1",
            "started",
            r#""agent":"build","model":{"providerID":"p1","id":"m1"}"#,
        ),
        (
            "session.step.ended.1",
            "ended",
            r#""finish":"stop","cost":0,"tokens":{"input":100,"output":2,"reasoning":3,"cache":{"read":4,"write":5}}"#,
        ),
    ] {
        service
            .publish(NewEvent {
                id: format!("evt_flow_{suffix}_{session}").as_str().into(),
                aggregate_id: session.into(),
                created: 12,
                type_: kind.into(),
                data: parse_json(&format!(
                    r#"{{"sessionID":"{session}","assistantMessageID":"msg_diag_{session}",{fields}}}"#
                ))
                .unwrap(),
            })
            .await
            .unwrap();
    }
    store::Service::new(flow().store.clone())
        .publish(NewEvent {
            id: format!("evt_flow_request_{session}").as_str().into(),
            aggregate_id: session.into(),
            created: 12,
            type_: "session.provider.request.recorded.1".into(),
            data: parse_json(&format!(
                r#"{{"sessionID":"{session}","id":"prq_diag_{session}","source":"step","agent":"build","model":{{"providerID":"p1","id":"m1"}},"routeID":"unknown","promptCacheKey":"namespace","systemDigest":"system","toolDigest":"tools","request":1,"attempts":2,"invalidation":"provider-not-reported","continuation":"full","tokens":{{"input":100,"output":2,"reasoning":3,"cache":{{"read":4,"write":5}}}},"timing":{{"generatedTokens":12,"generationDurationNs":2000000000,"receivedOutput":{{"estimatedTokens":12,"durationNs":2000000000}}}},"time":12}}"#
            ))
            .unwrap(),
        })
        .await
        .unwrap();
}

fn observe_quota() {
    flow()
        .quota
        .observe(
            provider_usage::Observation {
                provider_id: provider::Id("fixture-quota".into()),
                label: "Fixture quota".into(),
                source: "response_stream".into(),
                stability: "observed".into(),
                observed_at: NonNegativeInt::new(100).unwrap(),
                windows: vec![provider_usage::Window {
                    id: "window".into(),
                    label: "5-hour window".into(),
                    group: None,
                    unit: "percent".into(),
                    used: Some(0.0),
                    limit: None,
                    remaining: None,
                    unlimited: None,
                    reset_at: Some(NonNegativeInt::new(1791876076000).unwrap()),
                    period_seconds: Some(NonNegativeInt::new(18000).unwrap()),
                }],
            },
            None,
        )
        .unwrap();
}

fn consent_enabled() -> bool {
    flow()
        .store
        .snapshot()
        .unwrap()
        .get::<ycoding_core::ycoding_store::resources::ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))
        .unwrap()
        .is_some_and(|row| row.enabled == 1)
}

fn delivery() -> analytics::Delivery {
    flow()
        .store
        .snapshot()
        .unwrap()
        .get::<analytics::DeliveryTable>(&[])
        .unwrap()
        .unwrap()
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Observed {
    purges_nonempty: bool,
    purge_all: bool,
    rebuilding: bool,
    generation: u64,
    valid: bool,
    applied_equals_order: bool,
}

fn observed() -> Observed {
    let state = delivery();
    Observed {
        purges_nonempty: !state.purges.is_empty(),
        purge_all: state.purge_all,
        rebuilding: state.rebuilding,
        generation: state.generation,
        valid: state.valid,
        applied_equals_order: state.applied == state.order,
    }
}

fn print_observed(began: std::time::Instant, label: &str, state: Observed) {
    eprintln!(
        "delivery-observer {label} +{}ms purges_nonempty={} purge_all={} rebuilding={} generation={} valid={} applied_equals_order={}",
        began.elapsed().as_millis(),
        state.purges_nonempty,
        state.purge_all,
        state.rebuilding,
        state.generation,
        state.valid,
        state.applied_equals_order
    );
}

struct DeliveryObserver {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DeliveryObserver {
    fn start() -> Self {
        let began = std::time::Instant::now();
        let mut last = observed();
        print_observed(began, "baseline", last);
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            loop {
                match stopped.recv_timeout(Duration::from_millis(50)) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let state = observed();
                        if state != last {
                            print_observed(began, "change", state);
                            last = state;
                        }
                    }
                    _ => {
                        print_observed(began, "final", observed());
                        return;
                    }
                }
            }
        });
        Self {
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    fn finish(mut self) {
        drop(self.stop.take());
        self.thread
            .take()
            .unwrap()
            .join()
            .expect("the delivery observer thread panicked");
    }
}

#[compio::test]
async fn test_067_canonical_operations_and_report_reads_through_duckdb_outage_overflow_hold_and_restore()
 {
    timeout(Duration::from_secs(600), async {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-report-flow-derived-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        for session in [
            "ses_flow_main",
            "ses_flow_use0",
            "ses_flow_use1",
            "ses_flow_use2",
        ] {
            seed_session(session).await;
        }
        let mut usage = Usage {
            rows: BTreeMap::new(),
        };
        insert_usage(
            &mut usage,
            0,
            FIRST_ROWS,
            &["ses_flow_use0", "ses_flow_use1", "ses_flow_use2"],
        )
        .await;
        record_provider_request("ses_flow_main").await;
        observe_quota();
        let _location = flow()
            .core
            .locations
            .location(&"/project".into(), None)
            .unwrap();
        let (server, mut client) = serve().await;
        let mut canonical = Canonical { prompts: 0 };

        let enabled: v5::TelemetryConsentSetResult = success(
            client
                .call("telemetry.consent.set", machine(), consent(true, 1.0))
                .await,
        );
        assert!(enabled.data.enabled);
        let appended: v5::TelemetryAppendResult = success(
            client
                .call(
                    "telemetry.append",
                    machine(),
                    batch(vec![sample(), sample()]),
                )
                .await,
        );
        assert_eq!(appended.accepted, 2);
        rejected(read_usage(&mut client).await);
        assert_eq!(telemetry_items(&mut client).await, Err(()));
        canonical
            .assert_operations(&mut client, "ses_flow_main", true)
            .await;

        let analytics = Analytics::start(&directory);
        client = Client::open(server.address(), &[]).await.unwrap();
        assert_usage(read_usage(&mut client).await, &usage);
        assert_eq!(telemetry_items(&mut client).await, Ok(2));

        let directory = analytics.stop();
        insert_usage(
            &mut usage,
            FIRST_ROWS,
            FIRST_ROWS + OVERFLOW_ROWS,
            &["ses_flow_use0"],
        )
        .await;
        client = Client::open(server.address(), &[]).await.unwrap();
        assert!(!delivery().valid);
        rejected(read_usage(&mut client).await);
        canonical
            .assert_operations(&mut client, "ses_flow_main", true)
            .await;
        let analytics = Analytics::start(&directory);
        client = Client::open(server.address(), &[]).await.unwrap();
        assert!(delivery().valid);
        assert_usage(read_usage(&mut client).await, &usage);

        let analytics_directory = analytics.stop();
        let backup = analytics_directory.with_extension("backup.duckdb");
        std::fs::copy(derived_file(&analytics_directory), &backup).unwrap();
        delete_usage(&mut usage, &["prq_flow_0", "prq_flow_3"]).await;
        let analytics = Analytics::start(&analytics_directory);
        client = Client::open(server.address(), &[]).await.unwrap();
        assert_usage(read_usage(&mut client).await, &usage);
        let analytics_directory = analytics.stop();

        std::fs::copy(&backup, derived_file(&analytics_directory)).unwrap();
        let analytics = Analytics::start(&analytics_directory);
        client = Client::open(server.address(), &[]).await.unwrap();
        assert_usage(read_usage(&mut client).await, &usage);

        let handle = flow().store.analytics().unwrap();
        let hold = analytics::Cancellation::default();
        let held = {
            let handle = handle.clone();
            let hold = hold.clone();
            ycoding_core::exec::spawn_blocking(move || {
                handle.report_cancellable(
                    vec![analytics::Query {
                        sql: HEAVY,
                        parameters: Vec::new(),
                        max_rows: 1,
                    }],
                    hold,
                )
            })
        };
        let signal = hold.clone();
        ycoding_core::exec::spawn_blocking(move || signal.wait_querying())
            .await
            .unwrap()
            .unwrap();
        let mut usage_client = Client::open(server.address(), &[]).await.unwrap();
        let mut telemetry_client = Client::open(server.address(), &[]).await.unwrap();
        let mut revoke_client = Client::open(server.address(), &[]).await.unwrap();
        let (deleted, deletion) = futures_channel::oneshot::channel();
        let control = async {
            while consent_enabled() {
                ycoding_core::exec::yield_now().await;
            }
            let mut after = usage.clone();
            delete_usage(&mut after, &["prq_flow_1", "prq_flow_4"]).await;
            deleted.send(()).unwrap();
            hold.cancel();
            after
        };
        let observer = DeliveryObserver::start();
        let (listed, read, revoked, after) = futures_util::join!(
            telemetry_items(&mut telemetry_client),
            async {
                deletion.await.unwrap();
                read_usage(&mut usage_client).await
            },
            async {
                revoke_client
                    .call("telemetry.consent.set", machine(), consent(false, 1.0))
                    .await
            },
            control,
        );
        observer.finish();
        assert!(matches!(
            held.await.unwrap(),
            Err(analytics::Error::Cancelled)
        ));
        assert!(
            matches!(listed, Err(()) | Ok(0)),
            "revoked facts were returned: {listed:?}"
        );
        let revoked: v5::TelemetryConsentSetResult = success(revoked);
        assert!(!revoked.data.enabled);
        match read {
            Outcome::Rejected(_) => {}
            other => assert_usage(other, &after),
        }
        usage = after;
        while ycoding_core::ycoding_store::resources::telemetry_erasure_owed(
            &flow().store.snapshot().unwrap(),
        )
        .unwrap()
        {
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }
        flow().prepare_usage();
        flow().publish().await;
        client = Client::open(server.address(), &[]).await.unwrap();
        assert_usage(read_usage(&mut client).await, &usage);
        assert_eq!(telemetry_items(&mut client).await, Ok(0));
        let disabled = rejected(
            client
                .call("telemetry.append", machine(), batch(vec![sample()]))
                .await,
        );
        assert_eq!(
            disabled.type_name,
            <v5::TelemetryDisabled as prost::Name>::full_name()
        );
        canonical
            .assert_operations(&mut client, "ses_flow_main", false)
            .await;
        analytics.stop();
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

const HISTORY: usize = 130;
const PAGE: u64 = 100;

fn synthetic_request(session: &str, id: &str, content: &str) -> Vec<u8> {
    v5::SessionSyntheticRequest {
        params: v5::SessionSyntheticRequestParams {
            session_id: text(session),
        },
        payload: v5::SessionSyntheticRequestPayload {
            id: Some(text(id)),
            text: text(content),
            description: None,
            metadata: None,
            delivery: None,
            resume: Some(false),
        },
    }
    .encode_to_vec()
}

fn page_request(session: &str, before: Option<&str>) -> Vec<u8> {
    v5::SessionSnapshotRequest {
        params: v5::SessionSnapshotRequestParams {
            session_id: text(session),
        },
        query: v5::SessionSnapshotQuery {
            limit: Some(PAGE),
            before: before.map(text),
            known_head: None,
            transcript: None,
            ..Default::default()
        },
    }
    .encode_to_vec()
}

fn texts(snapshot: &v5::SessionSnapshotResult) -> Vec<String> {
    snapshot
        .data
        .messages
        .items
        .iter()
        .map(|info| {
            let Some(v5::session_message_info::Kind::Value4(synthetic)) = &info.kind else {
                panic!("expected a synthetic message");
            };
            units(&synthetic.text)
        })
        .collect()
}

fn labels(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|index| format!("h{index:03}")).collect()
}

async fn admit_history(
    client: &mut Client,
    address: std::net::SocketAddr,
    session: &str,
    range: std::ops::Range<usize>,
) {
    for index in range.clone() {
        if index > range.start && (index - range.start).is_multiple_of(60) {
            *client = Client::open(address, &[]).await.unwrap();
        }
        let _: v5::SessionSyntheticResult = success(
            client
                .call(
                    "session.synthetic",
                    session_scope(session),
                    synthetic_request(
                        session,
                        &format!("msg_ctx_{index:03}"),
                        &format!("h{index:03}"),
                    ),
                )
                .await,
        );
    }
    assert_eq!(
        flow()
            .core
            .sessions
            .promote_steers(&session.parse_id(), 1_000 + range.end as i64)
            .await
            .unwrap(),
        range.len()
    );
}

#[compio::test]
#[ignore = "subprocess-only fixture driven by the restart parent test"]
async fn report_flow_history_child() {
    timeout(Duration::from_secs(120), async {
        let write = std::env::var("YCODING_REPORT_FLOW_MODE").unwrap() == "write";
        if write {
            let mut row = record("ses_ctx");
            row.agent = Some("build".into());
            row.model = Some(
                Document::from_domain(
                    &model::Ref::decode(
                        &parse_json(r#"{"providerID":"p1","id":"m1","variant":"high"}"#).unwrap(),
                    )
                    .unwrap(),
                )
                .unwrap(),
            );
            flow()
                .store
                .submit(move |tx| SessionTable::insert(tx, &row))
                .unwrap()
                .await
                .unwrap();
        }
        let (server, mut client) = serve().await;
        if write {
            admit_history(&mut client, server.address(), "ses_ctx", 0..HISTORY).await;
            server.shutdown().await.unwrap();
            return;
        }
        let selected: v5::SessionGetResult = success(
            client
                .call(
                    "session.get",
                    session_scope("ses_ctx"),
                    v5::SessionGetRequest {
                        params: v5::SessionGetRequestParams {
                            session_id: text("ses_ctx"),
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        assert_eq!(units(selected.data.agent.as_ref().unwrap()), "build");
        let chosen = selected.data.model.as_ref().unwrap();
        assert_eq!(
            (
                units(&chosen.provider_id),
                units(&chosen.id),
                chosen.variant.as_ref().map(units)
            ),
            ("p1".to_owned(), "m1".to_owned(), Some("high".to_owned()))
        );

        let newest: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope("ses_ctx"),
                    page_request("ses_ctx", None),
                )
                .await,
        );
        assert_eq!(texts(&newest), labels(HISTORY - PAGE as usize..HISTORY));
        let cursor = units(newest.data.before.as_ref().expect("older history exists"));
        let watermark = newest.data.watermark.seq.unwrap();

        admit_history(
            &mut client,
            server.address(),
            "ses_ctx",
            HISTORY..HISTORY + 1,
        )
        .await;
        let older: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope("ses_ctx"),
                    page_request("ses_ctx", Some(&cursor)),
                )
                .await,
        );
        assert_eq!(texts(&older), labels(0..HISTORY - PAGE as usize));
        assert!(older.data.before.is_none());
        let refreshed: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope("ses_ctx"),
                    page_request("ses_ctx", None),
                )
                .await,
        );
        assert_eq!(
            texts(&refreshed),
            labels(HISTORY + 1 - PAGE as usize..HISTORY + 1)
        );
        assert!(refreshed.data.watermark.seq.unwrap() > watermark);

        let sessions = &flow().core.sessions;
        assert_eq!(
            sessions.transcript(&"ses_ctx".parse_id()).unwrap().len(),
            HISTORY + 1
        );

        let forked: v5::SessionForkResult = success(
            client
                .call(
                    "session.fork",
                    session_scope("ses_ctx"),
                    v5::SessionForkRequest {
                        params: v5::SessionForkRequestParams {
                            session_id: text("ses_ctx"),
                        },
                        payload: v5::SessionForkRequestPayload {
                            message_id: Some(text("msg_ctx_100")),
                        },
                    }
                    .encode_to_vec(),
                )
                .await,
        );
        let fork = units(&forked.data.id);
        assert_ne!(fork, "ses_ctx");
        assert_eq!(sessions.transcript(&fork.parse_id()).unwrap().len(), 100);
        assert_eq!(
            sessions.transcript(&"ses_ctx".parse_id()).unwrap().len(),
            HISTORY + 1
        );
        let fork_page: v5::SessionSnapshotResult = success(
            client
                .call(
                    "session.snapshot",
                    session_scope(&fork),
                    page_request(&fork, None),
                )
                .await,
        );
        assert_eq!(texts(&fork_page), labels(0..100));
        assert!(fork_page.data.before.is_none());
        server.shutdown().await.unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn test_062_restarted_selection_and_history_serve_find_timeline_fork_and_export_reads() {
    let directory = std::env::temp_dir().join(format!(
        "ycoding-report-flow-restart-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    for mode in ["write", "read"] {
        let status = child_output::status(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "report_flow_history_child",
                    "--ignored",
                    "--nocapture",
                ])
                .env("YCODING_REPORT_FLOW_STORE", directory.join("runtime.redb"))
                .env("YCODING_REPORT_FLOW_MODE", mode),
            None,
        )
        .unwrap();
        assert!(status.success(), "{mode} process");
    }
    std::fs::remove_dir_all(&directory).unwrap();
}
