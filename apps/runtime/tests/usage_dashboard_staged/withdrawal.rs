#[path = "../support/launcher.rs"]
mod launcher;

use futures_util::FutureExt;
use std::{
    fs,
    panic::AssertUnwindSafe,
    path::Path,
    time::{Duration, Instant},
};
use ycoding_client::{Client, Endpoint, Location, Scope, Subscription, from_json, to_json};
use ycoding_core::{
    exec::{timeout, timeout_at},
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonObject, JsonPath, JsonValue, ObjectDecoder, ObjectEncoder,
        feature_value::Report, parse_json, provider_request, session_delivery::Delivery,
        session_pending, stringify_json, telemetry, usage_accounting, usage_dashboard,
        usage_reports,
    },
};
use ycoding_runtime::launch::{namespace, service_filename};

const INPUT: &str = "Trace this locally queued input through Usage and verify its withdrawal.";

async fn call<T: DomainDecode>(client: &Client, op: &str, scope: Scope, body: &str) -> T {
    let result = client
        .call(op, scope, from_json(parse_json(body).unwrap()))
        .await
        .unwrap_or_else(|error| panic!("{op}: {error}"));
    ObjectDecoder::new(&to_json(result).unwrap(), &JsonPath::default())
        .unwrap()
        .field("data")
        .unwrap_or_else(|error| panic!("{op}: {error}"))
}

async fn check_empty(client: &Client) {
    let page: JsonObject = call(
        client,
        "session.list",
        Scope::Machine,
        r#"{"query":{"limit":1}}"#,
    )
    .await;
    assert!(matches!(page.get(&"data".into()), Some(JsonValue::Array(items)) if items.is_empty()));
    let consent: telemetry::ConsentState =
        call(client, "telemetry.consent.get", Scope::Machine, "{}").await;
    assert!(consent.consent.is_none());
}

async fn dashboard(client: &Client) -> Option<Box<usage_dashboard::Ready>> {
    dashboard_query(client, r#"{"payload":{}}"#).await
}

async fn dashboard_query(client: &Client, body: &str) -> Option<Box<usage_dashboard::Ready>> {
    match call(client, "usage.dashboard", Scope::Machine, body).await {
        usage_dashboard::Info::Preparing { .. } => None,
        usage_dashboard::Info::Error { .. } => panic!("Usage preparation failed"),
        usage_dashboard::Info::Ready(ready) => {
            assert_eq!(ready.summary.logical.get(), 0);
            assert_eq!(ready.summary.physical.get(), 0);
            assert_eq!(ready.live.active.get(), 0);
            if let Some(report) = &ready.features {
                assert!(!ready.revision.is_empty());
                assert_eq!(report.revision, ready.revision);
                assert_eq!(report.as_of, ready.as_of);
            }
            Some(ready)
        }
    }
}

async fn publication(client: &Client, index: &mut Subscription, after: i64) -> Report {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut expired = false;
    loop {
        let ready = dashboard(client).await;
        if let Some(ready) = ready.as_ref()
            && ready.as_of.get() > after
            && let Some(report) = &ready.features
            && report
                .rows
                .iter()
                .any(|row| row.id.as_str() == Some("run.admission"))
        {
            return report.clone();
        }
        if expired {
            let ready = ready.expect("Usage never became ready");
            assert!(ready.as_of.get() > after, "stale admission publication");
            assert!(
                ready.features.is_some(),
                "new Usage asOf lost the feature report"
            );
            panic!("missing run.admission in the new feature report");
        }
        expired = timeout_at(deadline, async {
            loop {
                let event = index.next().await.unwrap().expect("local index ended");
                let notice = to_json(event).unwrap();
                if launcher::string(&notice, "kind") == "INDEX_NOTICE_USAGE_UPDATED" {
                    break;
                }
            }
        })
        .await
        .is_err();
    }
}

fn check_admission(report: &Report, private: &[&str], pending: i64, unknown: i64, status: &str) {
    let raw = stringify_json(&report.encode());
    for value in private {
        assert!(
            !raw.contains(value),
            "private admission data leaked into Usage"
        );
    }
    assert_eq!(report.collection.as_str(), Some("undecided"));
    let mut rows = report
        .rows
        .iter()
        .filter(|row| row.id.as_str() == Some("run.admission"));
    let row = rows.next().expect("missing run.admission");
    assert!(rows.next().is_none(), "duplicate run.admission");
    assert_eq!(row.observations.unwrap().get(), 1);
    assert_eq!(row.pending.unwrap().get(), pending);
    assert_eq!(row.unknown.unwrap().get(), unknown);
    assert_eq!(row.verified.unwrap().get(), 0);
    assert_eq!(row.status.as_str(), Some(status));
    assert!(row.cost_per_verified.is_none());
}

async fn usage_notice(index: &mut Subscription) {
    loop {
        let event = index.next().await.unwrap().expect("local index ended");
        let notice = to_json(event).unwrap();
        if launcher::string(&notice, "kind") == "INDEX_NOTICE_USAGE_UPDATED"
            && matches!(&notice, JsonValue::Object(fields) if fields.get(&"session_id".into()).is_none())
        {
            return;
        }
    }
}

async fn warm_queue(client: &Client, index: &mut Subscription) -> Box<usage_dashboard::Ready> {
    timeout(Duration::from_secs(15), async {
        loop {
            if let Some(ready) = dashboard(client).await
                && let Some(report) = &ready.features
                && report
                    .rows
                    .iter()
                    .any(|row| row.id.as_str() == Some("run.admission"))
            {
                let warm = dashboard(client).await.expect("queued summary disappeared");
                assert_eq!(warm.summary, ready.summary);
                assert!(
                    warm.features == ready.features,
                    "queued report changed on reread"
                );
                return warm;
            }
            usage_notice(index).await;
        }
    })
    .await
    .expect("queued Usage publication did not warm")
}

async fn notified_withdrawal(
    client: &Client,
    index: &mut Subscription,
    warm: &usage_dashboard::Ready,
    deadline: Instant,
) -> Report {
    let mut notices = 0;
    let mut newer_summary = false;
    timeout_at(deadline, async {
        loop {
            usage_notice(index).await;
            notices += 1;
            let Some(ready) = dashboard(client).await else {
                continue;
            };
            assert_eq!(ready.summary, warm.summary);
            assert_eq!(ready.revision, warm.revision, "accounting revision changed");
            if ready.as_of > warm.as_of {
                newer_summary = true;
                if let Some(report) = ready.features {
                    return report;
                }
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "withdrawal not published within 5s: {notices} machine INDEX_NOTICE_USAGE_UPDATED notices, newer summary: {newer_summary}"
        )
    })
}

async fn check_monitoring(client: &Client, private: &[&str], reread: bool) {
    let start = Instant::now();
    let data: JsonValue = call(client, "monitoring.get", Scope::Machine, "{}").await;
    let elapsed = start.elapsed();
    let raw = stringify_json(&data);
    assert!(private.iter().all(|value| !raw.contains(*value)));
    assert_eq!(launcher::string(&data, "scope"), "machine");
    let path = JsonPath::default();
    let data = ObjectDecoder::new(&data, &path).unwrap();
    let live: JsonValue = data.field("live").unwrap();
    let live = ObjectDecoder::new(&live, &path).unwrap();
    live.tag("state", &["healthy", "stalled"]).unwrap();
    assert!(live.field::<f64>("observedAtMs").unwrap() > 0.0);
    let cpu = live.optional::<f64>("cpuPct").unwrap();
    assert!(cpu.is_none_or(|value| value.is_finite() && value >= 0.0));
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        assert!(live.field::<f64>("rssBytes").unwrap() > 0.0);
        if reread {
            assert!(cpu.is_some(), "missing CPU after a prior process reading");
        }
    }
    eprintln!("monitoring.get local round trip: {elapsed:?}; runtime cpuPct: {cpu:?}");
    let history: JsonValue = data.field("historical").unwrap();
    let rows: Vec<JsonValue> = ObjectDecoder::new(&history, &path)
        .unwrap()
        .field("rows")
        .unwrap();
    assert!(
        rows.iter()
            .all(|row| launcher::string(row, "metric") != "tui_render")
    );
    let provider: JsonValue = data.field("provider").unwrap();
    let available = match launcher::string(&provider, "availability").as_str() {
        "unavailable" => false,
        "fresh" | "stale" => true,
        _ => panic!("unknown provider monitoring availability"),
    };
    let provider = ObjectDecoder::new(&provider, &path).unwrap();
    for key in [
        "samples",
        "firstTokenSamples",
        "totalSamples",
        "generationSamples",
    ] {
        assert_eq!(
            provider.optional::<f64>(key).unwrap(),
            available.then_some(0.0),
            "{key}"
        );
    }
    for key in ["firstTokenP95Ms", "totalP95Ms", "generationTokensPerSecond"] {
        assert!(provider.optional::<f64>(key).unwrap().is_none(), "{key}");
    }
    let page: telemetry::Page =
        call(client, "telemetry.list", Scope::Machine, r#"{"query":{}}"#).await;
    assert!(page.data.is_empty() && page.cursor.next.is_none());
}

async fn check_prompt_view(client: &Client, index: &mut Subscription, features: &Report) {
    let usage_reports::Query::Dashboard(input) =
        usage_reports::default_query(usage_reports::View::Prompts, features.as_of.get())
    else {
        panic!("Prompts view is not a dashboard query")
    };
    let body = stringify_json(
        &ObjectEncoder::new()
            .field("payload", input.as_ref())
            .finish(),
    );
    let ready = timeout(Duration::from_secs(15), async {
        loop {
            if let Some(ready) = dashboard_query(client, &body).await
                && ready.as_of >= features.as_of
                && ready.breakdown.is_some()
                && ready.features.is_some()
            {
                return ready;
            }
            usage_notice(index).await;
        }
    })
    .await
    .expect("Prompts view never published the report and features together");
    assert!(
        ready.features.as_ref().unwrap().rows == features.rows,
        "Prompts view changed feature evidence"
    );
    assert_eq!(ready.live.streaming.get(), 0);
    assert!(ready.live.models.is_empty() && ready.live.output_tokens_per_second.is_none());
    assert_eq!(features.scope.as_str(), Some("backend"));
    let feature = |id: &str| {
        let mut rows = features
            .rows
            .iter()
            .filter(|row| row.id.as_str() == Some(id));
        let row = rows.next().unwrap_or_else(|| panic!("missing {id}"));
        assert!(rows.next().is_none(), "duplicate {id}");
        row
    };
    let provider = feature("service.provider");
    assert_eq!(provider.status.as_str(), Some("no_observations"));
    assert_eq!(provider.logical.unwrap().get(), 0);
    assert_eq!(provider.physical.unwrap().get(), 0);
    assert!(provider.known_cost.is_none() && provider.tokens.is_none());
    assert!(
        provider.latency_samples.is_none()
            && provider.p50_ms.is_none()
            && provider.p95_ms.is_none()
            && provider.p99_ms.is_none()
    );
    let collection = feature("analytics.telemetry");
    assert_eq!(collection.status.as_str(), Some("disabled"));
    assert_eq!(
        collection.reason.as_ref().unwrap().as_str(),
        Some("consent_undecided")
    );

    let query = stringify_json(
        &ObjectEncoder::new()
            .field("query", input.breakdown.as_ref().unwrap())
            .finish(),
    );
    let report: provider_request::Report =
        call(client, "usage.report", Scope::Machine, &query).await;
    assert_eq!(report.group.0.as_str(), Some("prompt"));
    assert_eq!(report.scope.as_ref().unwrap().0.as_str(), Some("backend"));
    assert_eq!(report.row_count.get(), 0);
    assert!(report.rows.is_empty() && report.next_offset.is_none() && report.speed.is_none());
    assert!(
        ready.breakdown.as_ref() == Some(&report),
        "dashboard and usage.report disagree"
    );
    let total = &report.total;
    assert_eq!(total.logical.get(), 0);
    assert_eq!(total.physical.get(), 0);
    assert_eq!(total.usage_reported_requests.unwrap().get(), 0);
    assert!(total.cost.is_none() && total.cost_provenance.is_none());
    assert!(total.cache_read_reported.is_none() && total.cache_write_reported.is_none());
    let coverage = total.cost_coverage.as_ref().unwrap();
    assert_eq!(coverage.priced_requests.get(), 0);
    assert_eq!(coverage.unpriced_requests.get(), 0);
    let backend: provider_request::Summary = call(client, "usage.get", Scope::Machine, "{}").await;
    assert!(backend == ready.summary, "dashboard and usage.get disagree");
    assert_eq!(backend.scope, report.scope);
    assert_eq!(backend.cost_coverage, total.cost_coverage);
    assert!(backend.cost.is_none() && backend.latest_timing.is_none());
}

async fn check_session_costs(client: &Client, id: &str, message: &str) {
    let scope = Scope::Session(id.into());
    let params = format!(r#"{{"sessionID":"{id}"}}"#);
    let own: provider_request::Summary = call(
        client,
        "session.usage",
        scope.clone(),
        &format!(r#"{{"params":{params}}}"#),
    )
    .await;
    assert_eq!(own.scope.as_ref().unwrap().0.as_str(), Some("session"));
    assert_eq!(own.logical.get(), 0);
    assert_eq!(own.physical.get(), 0);
    assert!(own.cost.is_none() && own.latest_timing.is_none());
    let coverage = own.cost_coverage.unwrap();
    assert_eq!(coverage.priced_requests.get(), 0);
    assert_eq!(coverage.unpriced_requests.get(), 0);
    let costs: usage_accounting::PromptCosts = call(
        client,
        "session.promptCosts",
        scope,
        &format!(r#"{{"params":{params},"query":{{"inputIDs":["{message}"]}}}}"#),
    )
    .await;
    assert_eq!(costs.history.0.as_str(), Some("retained"));
    let [unit] = costs.units.as_slice() else {
        panic!("expected one admission cost unit")
    };
    assert!(unit.anchor.session_id.as_lossless().as_str() == Some(id));
    assert!(unit.anchor.input_id.as_lossless().as_str() == Some(message));
    assert_eq!(unit.status.0.as_str(), Some("settled"));
    assert_eq!(unit.history.0.as_str(), Some("retained"));
    assert_eq!(unit.attribution.0.as_str(), Some("complete"));
    assert!(unit.helpers.is_empty());
    for part in [&unit.total, &unit.main, &unit.children, &costs.unattributed] {
        assert_eq!(part.requests.get(), 0);
        assert_eq!(part.cost.priced_requests.get(), 0);
        assert_eq!(part.cost.unpriced_requests.get(), 0);
        assert!(part.cost.partial_requests.is_none());
        assert!(
            part.cost.total.is_none()
                && part.cost.known.is_none()
                && part.cost.provenance.is_none()
        );
    }
}

enum Check {
    Publication,
    FreshNotice,
    Accounting,
}

async fn exercise(client: &Client, project: &str, check: Check) {
    check_empty(client).await;
    let mut index = client.subscribe_index().await.unwrap();
    let directory = stringify_json(&project.encode());
    let created: JsonValue = call(
        client,
        "session.create",
        Scope::Location(Location { directory: project.into(), workspace_id: None }),
        &format!(r#"{{"payload":{{"title":"Queued withdrawal","location":{{"directory":{directory}}}}}}}"#),
    ).await;
    let id = launcher::string(&created, "id");
    let scope = Scope::Session(id.clone());
    let params = format!(r#"{{"sessionID":"{id}"}}"#);
    let receipt: JsonValue = call(
        client,
        "session.prompt",
        scope.clone(),
        &format!(r#"{{"params":{params},"payload":{{"text":"{INPUT}","delivery":"queue","resume":false}}}}"#),
    ).await;
    let message = launcher::string(&receipt, "id");
    assert_eq!(launcher::string(&receipt, "sessionID"), id);
    assert_eq!(launcher::string(&receipt, "type"), "user");
    assert_eq!(launcher::string(&receipt, "delivery"), "queue");
    let request = format!(r#"{{"params":{params}}}"#);
    let pending = || {
        call::<Vec<session_pending::Info>>(client, "session.pending.list", scope.clone(), &request)
    };
    let active = || call::<JsonObject>(client, "session.active", Scope::Machine, "{}");
    let listed = pending().await;
    let [session_pending::Info::User(user)] = listed.as_slice() else {
        panic!("expected one queued user input")
    };
    assert_eq!(user.id.as_lossless().as_str(), Some(message.as_str()));
    assert_eq!(user.session_id.as_lossless().as_str(), Some(id.as_str()));
    assert_eq!(user.delivery, Delivery::Queue);
    assert!(user.data.text.as_str() == Some(INPUT));
    assert_eq!(
        ObjectDecoder::new(&receipt, &JsonPath::default())
            .unwrap()
            .field::<JsonValue>("admittedSeq")
            .unwrap(),
        user.admitted_seq.encode()
    );
    assert!(active().await.is_empty());
    let private = [id.as_str(), message.as_str(), INPUT, project];
    let warm = match check {
        Check::Publication | Check::Accounting => None,
        Check::FreshNotice => Some(warm_queue(client, &mut index).await),
    };
    let queued = match &warm {
        None => publication(client, &mut index, 0).await,
        Some(ready) => ready.features.clone().unwrap(),
    };
    check_admission(&queued, &private, 1, 0, "measured");
    if matches!(check, Check::Accounting) {
        check_monitoring(client, &private, false).await;
        check_prompt_view(client, &mut index, &queued).await;
        check_session_costs(client, &id, &message).await;
        assert!(
            pending().await == listed,
            "accounting reads changed the queued input"
        );
        assert!(active().await.is_empty());
    }
    if warm.is_some() {
        drop(index);
        index = client.subscribe_index().await.unwrap();
    }

    let removed: JsonObject = call(
        client,
        "session.pending.remove",
        scope.clone(),
        &format!(r#"{{"params":{{"sessionID":"{id}","messageID":"{message}"}}}}"#),
    )
    .await;
    assert!(removed.is_empty());
    let deadline = Instant::now() + Duration::from_secs(5);
    assert!(pending().await.is_empty());
    let withdrawn = match warm {
        None => publication(client, &mut index, queued.as_of.get()).await,
        Some(ready) => notified_withdrawal(client, &mut index, &ready, deadline).await,
    };
    assert!(withdrawn.as_of > queued.as_of);
    check_admission(&withdrawn, &private, 0, 1, "partial");
    if matches!(check, Check::Accounting) {
        check_prompt_view(client, &mut index, &withdrawn).await;
        check_session_costs(client, &id, &message).await;
        check_monitoring(client, &private, true).await;
    }
    let repeated = dashboard(client)
        .await
        .expect("Usage disappeared on reread");
    assert!(
        repeated.features.as_ref() == Some(&withdrawn),
        "withdrawal changed on reread"
    );
    if matches!(check, Check::Accounting) {
        check_prompt_view(client, &mut index, &withdrawn).await;
        check_session_costs(client, &id, &message).await;
        check_monitoring(client, &private, true).await;
    }
    assert!(pending().await.is_empty());
    assert!(active().await.is_empty());
    let deleted: JsonObject = call(client, "session.remove", scope, &request).await;
    assert!(deleted.is_empty());
    check_empty(client).await;
}

#[test]
fn withdrawn_queue_republishes_admission_without_execution() {
    run(Check::Publication);
}

#[test]
fn warmed_queue_withdrawal_notifies_an_idle_usage_reader() {
    run(Check::FreshNotice);
}

#[test]
fn native_withdrawal_keeps_prompt_costs_and_render_samples_absent() {
    run(Check::Accounting);
}

fn run(check: Check) {
    assert_eq!(
        launcher::runtime_binary(),
        Path::new(env!("CARGO_BIN_EXE_ycoding-runtime"))
    );
    let directory = launcher::Directory::new();
    let root = directory.0.clone();
    assert!(root.read_dir().unwrap().next().is_none());
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    let registration = root
        .join("state")
        .join(namespace("local"))
        .join(service_filename("local"));
    let mut command = directory.command(env!("CARGO_PKG_VERSION"), "local");
    command
        .current_dir(&project)
        .env("CFFIXED_USER_HOME", root.join("home"))
        .env("YCODING_DISABLE_AUTOUPDATE", "1")
        .env("YCODING_DISABLE_UPDATE_CHECK", "1");
    let mut runtime = launcher::Runtime::spawn(
        command,
        &[
            "serve",
            "--service",
            "--hostname",
            "127.0.0.1",
            "--port",
            "0",
        ],
    );
    assert!(
        runtime
            .ready()
            .starts_with("server listening on http://127.0.0.1:")
    );
    let endpoint = Endpoint::registered(&registration).unwrap();
    let result = compio::runtime::Runtime::new().unwrap().block_on(async {
        let client = Client::connect(endpoint.clone()).await.unwrap();
        assert_eq!(client.pid(), runtime.child.id());
        assert!(client.has_matching_contract() && client.supports_tracks());
        let result = AssertUnwindSafe(timeout(
            Duration::from_secs(60),
            exercise(&client, project.to_str().unwrap(), check),
        ))
        .catch_unwind()
        .await;
        client.shutdown().await.unwrap();
        endpoint.stop_service(client.source_epoch()).await.unwrap();
        result
    });
    assert!(runtime.wait().success());
    assert!(!registration.try_exists().unwrap());
    drop(runtime);
    drop(directory);
    assert!(!root.try_exists().unwrap());
    result
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        .expect("withdrawal flow timed out");
}
