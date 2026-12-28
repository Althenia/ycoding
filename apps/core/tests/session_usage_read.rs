use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use ycoding_core::{
    resources::{config::Roots, tool_output_store},
    session::{
        cleanups::Cleanups,
        retention::Settings,
        runner::Clock,
        store::Service,
        usage_read::{Pricing, PricingRef},
    },
};
use ycoding_schema::{
    DecodeError, DomainDecode, DomainEncode, JsonValue, LosslessString, model,
    money::UsdPerMillionTokens,
    parse_json, provider,
    provider_request::{self, Selection},
    session,
};
use ycoding_store::{
    Error, Store, TableSpec,
    project::{Project, ProjectTable},
    resources::{Request, RequestTable, UsageAnalyticsRequest, UsageAnalyticsRequestTable},
    session::{Document, SessionTable},
};

#[path = "report_support/demand.rs"]
mod demand_support;
#[path = "report_support/prepared.rs"]
mod prepared_support;
#[path = "report_support/mod.rs"]
mod report_support;
#[path = "autonomy_support/mod.rs"]
mod support;

struct ReportStore {
    _reports: report_support::Reports,
    store: Store,
    views: ycoding_core::usage_view::Service,
    pricing: Arc<Mutex<Option<ycoding_core::usage_view::PricingReader>>>,
}

impl ReportStore {
    fn publish(&self) {
        prepared_support::publish(&self.store.client(), &self.views);
    }
    fn price(&self, pricing: Option<ycoding_core::usage_view::PricingReader>) {
        *self.pricing.lock().unwrap() = pricing;
        self.views.invalidate();
    }
}

impl std::ops::Deref for ReportStore {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

fn id(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn json(value: &str) -> JsonValue {
    parse_json(value).unwrap()
}

fn at<'a>(value: &'a JsonValue, path: &str) -> &'a JsonValue {
    path.split('.').fold(value, |value, part| match value {
        JsonValue::Array(items) => &items[part.parse::<usize>().unwrap()],
        JsonValue::Object(object) => object
            .get(&part.into())
            .unwrap_or_else(|| panic!("missing {part} in {path}")),
        _ => panic!("cannot descend into {part} in {path}"),
    })
}

fn has(value: &JsonValue, path: &str) -> bool {
    let (parent, last) = path.rsplit_once('.').unwrap_or(("", path));
    let parent = if parent.is_empty() {
        value
    } else {
        at(value, parent)
    };
    matches!(parent, JsonValue::Object(object) if object.get(&last.into()).is_some())
}

fn number(value: &JsonValue, path: &str) -> f64 {
    match at(value, path) {
        JsonValue::Number(number) => *number,
        other => panic!("number expected at {path}: {other:?}"),
    }
}

fn string(value: &JsonValue, path: &str) -> String {
    match at(value, path) {
        JsonValue::String(text) => text.to_utf8().unwrap(),
        other => panic!("string expected at {path}: {other:?}"),
    }
}

fn keys(report: &JsonValue) -> Vec<String> {
    let JsonValue::Array(rows) = at(report, "rows") else {
        panic!("rows expected");
    };
    (0..rows.len())
        .map(|index| string(report, &format!("rows.{index}.key")))
        .collect()
}

struct Spec<'a> {
    session: &'a str,
    id: String,
    number: i64,
    provider: &'a str,
    model: &'a str,
    variant: Option<&'a str>,
    profile: Option<&'a str>,
    source: &'a str,
    agent: &'a str,
    continuation: &'a str,
    attempts: i64,
    cost: Option<f64>,
    input: f64,
    time: i64,
    reported: Option<i64>,
    timing: Option<&'a str>,
}

impl<'a> Spec<'a> {
    fn new(session: &'a str, id: &str, number: i64) -> Self {
        Self {
            session,
            id: id.into(),
            number,
            provider: "openai",
            model: "gpt",
            variant: None,
            profile: None,
            source: "step",
            agent: "build",
            continuation: "full",
            attempts: 1,
            cost: Some(1.0),
            input: 10.0,
            time: 0,
            reported: Some(1),
            timing: None,
        }
    }

    fn row(&self) -> Request {
        Request {
            id: self.id.as_str().into(),
            session_id: self.session.into(),
            input_id: None,
            assistant_message_id: None,
            connection_identity_digest: None,
            source: self.source.into(),
            agent: self.agent.into(),
            model: Document::from_domain(&model::Ref {
                id: self.model.into(),
                provider_id: provider::Id(self.provider.into()),
                variant: self.variant.map(Into::into),
                profile: self
                    .profile
                    .map(|profile| model::ProfileName(profile.into())),
            })
            .unwrap(),
            route_id: "test".into(),
            prompt_cache_key: format!("cachekey-{}", self.id).as_str().into(),
            system_digest: "system".into(),
            tool_digest: "tools".into(),
            request: self.number,
            attempts: self.attempts,
            invalidation: "first-request".into(),
            continuation: self.continuation.into(),
            usage_reported: Some(1),
            cache_read_reported: self.reported,
            cache_write_reported: None,
            timing: self
                .timing
                .map(|timing| Document::new(parse_json(timing).unwrap()).unwrap()),
            cost: self.cost,
            tokens: Document::new(json(&format!(
                r#"{{"input":{},"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}}"#,
                self.input
            )))
            .unwrap(),
            time_created: self.time,
            usage_anchor: None,
            outcome: None,
        }
    }
}

fn insert(store: &ReportStore, specs: Vec<Spec<'static>>) {
    insert_rows(store, specs.iter().map(Spec::row).collect());
}

fn insert_rows(store: &ReportStore, rows: Vec<Request>) {
    write_rows(&store.client(), rows);
    store.publish();
}

fn write_rows(store: &ycoding_store::Client, rows: Vec<Request>) {
    for rows in rows.chunks(ycoding_store::analytics::BATCH_SIZE) {
        let rows = rows.to_vec();
        store
            .submit(move |tx| {
                rows.iter().try_for_each(|row| {
                    RequestTable::insert(tx, row)?;
                    let session = tx
                        .get::<SessionTable>(&ycoding_store::tuple_key(&[
                            ycoding_store::KeyPart::String(&row.session_id),
                        ]))?
                        .unwrap();
                    UsageAnalyticsRequestTable::insert(
                        tx,
                        &UsageAnalyticsRequest {
                            id: row.id.clone(),
                            session_id: row.session_id.clone(),
                            project_id: session.project_id,
                            directory: session.directory,
                            workspace_id: session.workspace_id,
                            session_updated: session.time_updated,
                            agent: row.agent.clone(),
                            source: row.source.clone(),
                            model: row.model.clone(),
                            usage_anchor: None,
                            task_path: Document::new(parse_json("[]").unwrap())?,
                            request: row.request,
                            attempts: row.attempts,
                            continuation: row.continuation.clone(),
                            invalidation: row.invalidation.clone(),
                            prompt_cache_key: LosslessString::from_utf16(
                                row.prompt_cache_key.code_units().take(8).collect(),
                            ),
                            usage_reported: row.usage_reported,
                            cache_read_reported: row.cache_read_reported,
                            cache_write_reported: row.cache_write_reported,
                            tokens: row.tokens.clone(),
                            cost: row.cost,
                            timing: row.timing.clone(),
                            time_created: row.time_created,
                            outcome: None,
                        },
                    )
                })
            })
            .unwrap()
            .wait()
            .unwrap();
    }
}

fn sessions(store: &ReportStore, rows: Vec<(&'static str, Option<&'static str>, i64)>) {
    store
        .submit(move |tx| {
            rows.iter().try_for_each(|(name, parent, updated)| {
                let mut record = support::record(name);
                record.parent_id = parent.map(Into::into);
                record.time_updated = *updated;
                SessionTable::insert(tx, &record)
            })
        })
        .unwrap()
        .wait()
        .unwrap();
    store.publish();
}

fn report_input(value: &str) -> provider_request::ReportInput {
    provider_request::ReportInput::decode(&json(value)).unwrap()
}

fn report(store: &ReportStore, service: &Service, session: &str, input: &str) -> JsonValue {
    {
        demand_support::prepare(
            &store.client(),
            Some(&id(session)),
            std::slice::from_ref(&report_input(input)),
        )
        .unwrap();
        service.usage_report(&id(session), None, &report_input(input))
    }
    .unwrap()
    .encode()
}

fn unscoped(report: &JsonValue) -> JsonValue {
    provider_request::Report {
        scope: None,
        ..provider_request::Report::decode(report).unwrap()
    }
    .encode()
}

fn selected(
    store: &ReportStore,
    service: &Service,
    session: &str,
    selection: Option<Selection>,
) -> JsonValue {
    service
        .request_usage(Some(&id(session)), selection, None)
        .unwrap();
    store
        .client()
        .analytics()
        .unwrap()
        .prepare_presentations()
        .unwrap();
    service.usage(&id(session), selection).unwrap().encode()
}

fn selected_report(
    store: &ReportStore,
    service: &Service,
    session: &str,
    selection: Option<Selection>,
    input: &str,
) -> JsonValue {
    let input = report_input(input);
    service
        .request_usage(Some(&id(session)), selection, Some(&input))
        .unwrap();
    store
        .client()
        .analytics()
        .unwrap()
        .prepare_presentations()
        .unwrap();
    service
        .usage_report(&id(session), selection, &input)
        .unwrap()
        .encode()
}

fn setup() -> (ReportStore, Service) {
    let store = Store::disposable(
        ycoding_store::Options::core(),
        ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core),
        ycoding_store::Metadata::new([7; 16], 1),
    )
    .unwrap();
    store
        .submit(|tx| {
            ProjectTable::insert(
                tx,
                &Project {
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
                    sandboxes: Vec::new(),
                    commands: None,
                },
            )?;
            SessionTable::insert(tx, &support::record("ses_one"))?;
            SessionTable::insert(tx, &support::record("ses_two"))
        })
        .unwrap()
        .wait()
        .unwrap();
    let service = Service::new(store.client());
    let reports = report_support::start(store.client());
    let pricing = Arc::new(Mutex::new(None::<ycoding_core::usage_view::PricingReader>));
    let current = pricing.clone();
    let views = ycoding_core::usage_view::Service::new(
        service.clone(),
        Some(Arc::new(move |reference| {
            let reader = current.lock().unwrap().clone();
            reader.map_or(Ok(None), |reader| reader(reference))
        })),
    );
    let store = ReportStore {
        _reports: reports,
        store,
        views,
        pricing,
    };
    store.publish();
    (store, service)
}

#[test]
fn a_root_family_pages_high_cardinality_session_groups_with_exact_totals() {
    let (store, service) = setup();
    let names = (0..405)
        .map(|index| &*Box::leak(format!("ses_usage_{index:03}").into_boxed_str()))
        .collect::<Vec<&'static str>>();
    sessions(
        &store,
        [("ses_usage_root", None, 1)]
            .into_iter()
            .chain(names.iter().map(|name| (*name, Some("ses_usage_root"), 1)))
            .collect(),
    );
    insert(
        &store,
        names
            .iter()
            .copied()
            .enumerate()
            .map(|(index, name)| {
                let mut spec = Spec::new(name, &format!("prq_usage_{index}"), 1);
                spec.model = Box::leak(format!("model_{index:03}").into_boxed_str());
                spec.input = 1.0;
                spec.time = index as i64;
                spec.timing = Some(Box::leak(
                    format!(
                        r#"{{"firstOutputMs":{index},"totalMs":{},"generatedTokens":1,"generationDurationNs":1000000000}}"#,
                        index * 2
                    )
                    .into_boxed_str(),
                ));
                spec
            })
            .collect(),
    );

    let root = report(&store, &service, "ses_usage_root", r#"{"group":"session"}"#);
    assert_eq!(string(&root, "scope"), "session");
    assert_eq!(number(&root, "total.logical"), 0.0);
    assert_eq!(number(&root, "rowCount"), 0.0);
    let scoped = selected_report(
        &store,
        &service,
        "ses_usage_root",
        Some(Selection::Subtree),
        r#"{"group":"session","offset":300,"limit":3}"#,
    );
    assert_eq!(string(&scoped, "scope"), "family");
    assert_eq!(number(&scoped, "total.logical"), 405.0);
    assert_eq!(number(&scoped, "total.physical"), 405.0);
    assert_eq!(number(&scoped, "total.cost"), 405.0);
    assert_eq!(number(&scoped, "total.tokens.input"), 405.0);
    assert_eq!(
        at(&scoped, "total.cacheReadReported"),
        &JsonValue::Bool(true)
    );
    assert_eq!(number(&scoped, "rowCount"), 405.0);
    assert_eq!(number(&scoped, "nextOffset"), 303.0);
    assert_eq!(
        keys(&scoped),
        ["ses_usage_300", "ses_usage_301", "ses_usage_302"]
    );
    assert_eq!(
        at(&scoped, "rows.0.speed"),
        &json(
            r#"{"generationSamples":1,"providerTimedSamples":1,"observedSamples":0,"firstOutputP50Ms":300,"firstOutputP95Ms":300,"firstOutputP99Ms":300,"totalP50Ms":600,"totalP95Ms":600,"totalP99Ms":600,"outputTokensPerSecond":1,"samples":1}"#
        )
    );
    let past = selected_report(
        &store,
        &service,
        "ses_usage_root",
        Some(Selection::Subtree),
        r#"{"group":"session","offset":999999,"limit":3}"#,
    );
    assert_eq!(at(&past, "rows"), &json("[]"));
    assert!(!has(&past, "nextOffset"));
    assert_eq!(number(&past, "rowCount"), 405.0);

    let own = report(&store, &service, "ses_usage_007", r#"{"group":"session"}"#);
    assert_eq!(number(&own, "total.logical"), 1.0);
    assert_eq!(keys(&own), ["ses_usage_007"]);
    let global = {
        demand_support::prepare(
            &store.client(),
            None,
            std::slice::from_ref(&report_input(
                r#"{"group":"session","sort":"steps","order":"desc","offset":300,"limit":3}"#,
            )),
        )
        .unwrap();
        service.usage_report_all(&report_input(
            r#"{"group":"session","sort":"steps","order":"desc","offset":300,"limit":3}"#,
        ))
    }
    .unwrap()
    .encode();
    assert_eq!(string(&global, "scope"), "backend");
    assert_eq!(unscoped(&global), unscoped(&scoped));
    for group in ["session", "model"] {
        let wide = {
            demand_support::prepare(
                &store.client(),
                None,
                std::slice::from_ref(&report_input(&format!(
                    r#"{{"group":"{group}","offset":100,"limit":100}}"#
                ))),
            )
            .unwrap();
            service.usage_report_all(&report_input(&format!(
                r#"{{"group":"{group}","offset":100,"limit":100}}"#
            )))
        }
        .unwrap()
        .encode();
        assert_eq!(keys(&wide).len(), 100);
        assert_eq!(number(&wide, "total.logical"), 405.0);
        assert_eq!(number(&wide, "rows.0.speed.samples"), 1.0);
    }
}

#[test]
fn model_keys_use_encode_uri_component_and_sort_bytewise() {
    let (store, service) = setup();
    let models = [
        ("space model", Some("high"), None),
        ("quote'()!*", None, Some("named profile")),
        ("unicode-ไทย-😀", None, None),
        ("slash/model", None, None),
        ("percent%model", None, None),
    ];
    insert(
        &store,
        models
            .iter()
            .enumerate()
            .map(|(index, (name, variant, profile))| {
                let mut spec =
                    Spec::new("ses_one", &format!("prq_encoded_{index}"), index as i64 + 1);
                spec.provider = "custom";
                spec.model = *name;
                spec.variant = *variant;
                spec.profile = *profile;
                spec.cost = Some(0.0);
                spec.input = 0.0;
                spec.time = if index == 0 { -1 } else { index as i64 };
                spec
            })
            .collect(),
    );
    let mut expected = [
        "custom/space%20model/high",
        "custom/quote'()!*//named%20profile",
        "custom/unicode-%E0%B9%84%E0%B8%97%E0%B8%A2-%F0%9F%98%80",
        "custom/slash%2Fmodel",
        "custom/percent%25model",
    ]
    .map(String::from);
    expected.sort();
    let report = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    assert_eq!(keys(&report), expected);
    assert_eq!(string(&report, "rows.0.label"), "custom/percent%model");
    assert!(
        keys(&report)
            .iter()
            .position(|key| key == "custom/space%20model/high")
            .map(|index| string(&report, &format!("rows.{index}.label")))
            == Some("custom/space model (high)".into())
    );
    assert!(
        keys(&report)
            .iter()
            .position(|key| key.ends_with("named%20profile"))
            .map(|index| string(&report, &format!("rows.{index}.label")))
            == Some("custom/quote'()!* · named profile".into())
    );

    let utc = report_days(&store, &service, r#"{"group":"day"}"#);
    assert_eq!(utc, ["1969-12-31", "1970-01-01"]);
    let local = report_days(&store, &service, r#"{"group":"day","timeZone":"+05:30"}"#);
    assert_eq!(local, ["1970-01-01"]);
}

#[test]
fn a_variant_and_a_profile_with_the_same_name_stay_distinct_model_rows() {
    let (store, service) = setup();
    sessions(&store, vec![("ses_encoded_child", Some("ses_one"), 0)]);
    let mut root = Spec::new("ses_one", "prq_variant", 1);
    root.variant = Some("same");
    root.cost = Some(1.0);
    let mut child = Spec::new("ses_encoded_child", "prq_profile", 1);
    child.profile = Some("same");
    child.cost = Some(2.0);
    let mut both = Spec::new("ses_encoded_child", "prq_both", 2);
    both.variant = Some("same");
    both.profile = Some("same");
    both.cost = Some(4.0);
    insert(&store, vec![root, child, both]);
    let expected = [
        ("openai/gpt//same", "openai/gpt · same", 2.0),
        ("openai/gpt/same", "openai/gpt (same)", 1.0),
        ("openai/gpt/same/same", "openai/gpt (same) · same", 4.0),
    ];
    let rows = |report: &JsonValue| {
        (0..3)
            .map(|index| {
                (
                    string(report, &format!("rows.{index}.key")),
                    string(report, &format!("rows.{index}.label")),
                    number(report, &format!("rows.{index}.cost")),
                )
            })
            .collect::<Vec<_>>()
    };
    let expected = expected
        .map(|(key, label, cost)| (key.to_owned(), label.to_owned(), cost))
        .to_vec();
    let scoped = selected_report(
        &store,
        &service,
        "ses_one",
        Some(Selection::Subtree),
        r#"{"group":"model"}"#,
    );
    assert_eq!(number(&scoped, "rowCount"), 3.0);
    assert_eq!(rows(&scoped), expected);
    let encoded = ycoding_schema::stringify_json(&scoped);
    assert!(!encoded.contains("prq_") && !encoded.contains("cachekey"));
    let global = {
        demand_support::prepare(
            &store.client(),
            None,
            std::slice::from_ref(&report_input(r#"{"group":"model"}"#)),
        )
        .unwrap();
        service.usage_report_all(&report_input(r#"{"group":"model"}"#))
    }
    .unwrap()
    .encode();
    assert_eq!(rows(&global), expected);
    let own = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    assert_eq!(keys(&own), ["openai/gpt/same"]);
}

#[test]
fn usage_reads_fail_without_the_canonical_engine() {
    let (fixture, service) = setup();
    insert(&fixture, vec![Spec::new("ses_one", "prq_no_engine", 1)]);
    let ReportStore {
        _reports, store, ..
    } = fixture;
    drop(_reports);
    assert!(service.usage(&id("ses_one"), None).is_err());
    assert!(
        service
            .usage_report(&id("ses_one"), None, &report_input(r#"{"group":"model"}"#))
            .is_err()
    );
    drop(store);
}

#[test]
fn reports_preserve_sqlite_compensated_decimal_cost_totals() {
    let (store, service) = setup();
    insert(
        &store,
        (0..10)
            .map(|index| {
                let mut spec = Spec::new("ses_one", &format!("prq_decimal_{index}"), index);
                spec.cost = Some(0.1);
                spec.input = 0.1;
                spec
            })
            .collect(),
    );
    let result = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    assert_eq!(number(&result, "total.cost"), 1.0);
    assert_eq!(number(&result, "rows.0.cost"), 1.0);
    assert_eq!(number(&result, "total.tokens.input"), 1.0);
    assert_eq!(number(&result, "rows.0.tokens.input"), 1.0);
    let summary = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap()
    .encode();
    assert_eq!(number(&summary, "cost"), 1.0);
    assert_eq!(number(&summary, "models.0.cost"), 1.0);
    assert_eq!(number(&summary, "tokens.input"), 1.0);
}

#[test]
fn native_decimal_addition_preserves_canonical_binary64_values() {
    let (store, service) = setup();
    insert(
        &store,
        [0.1, 0.2]
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                let mut spec = Spec::new("ses_one", &format!("prq_binary_{index}"), index as i64);
                spec.cost = Some(value);
                spec.input = value;
                spec
            })
            .collect(),
    );
    let result = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    for path in ["total.cost", "total.tokens.input"] {
        assert_eq!(number(&result, path).to_bits(), 0x3fd3_3333_3333_3334);
    }
}

#[test]
fn native_decimal_addition_preserves_signed_finite_values() {
    let (store, service) = setup();
    let mut spec = Spec::new("ses_one", "prq_decimal_signed", 1);
    spec.cost = Some(-0.5);
    spec.input = -0.25;
    insert(&store, vec![spec]);
    let result = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    assert_eq!(number(&result, "total.logical"), 1.0);
    assert_eq!(number(&result, "total.cost"), -0.5);
    assert_eq!(number(&result, "rows.0.cost"), -0.5);
    assert_eq!(number(&result, "total.tokens.input"), -0.25);
    assert_eq!(number(&result, "rows.0.tokens.input"), -0.25);
    assert_eq!(number(&result, "total.cacheReportedInput"), -0.25);
    assert_eq!(number(&result, "rows.0.cacheReportedInput"), -0.25);
}

#[test]
fn native_decimal_delete_restores_low_order_contributions() {
    let (store, service) = setup();
    let mut large = Spec::new("ses_one", "prq_decimal_large", 1);
    large.cost = Some(9_007_199_254_740_992.0);
    large.input = 9_007_199_254_740_992.0;
    insert(&store, vec![large]);
    let mut small = Spec::new("ses_one", "prq_decimal_small", 2);
    small.cost = Some(1.0);
    small.input = 1.0;
    insert(&store, vec![small]);
    delete_ledger_row(&store, "prq_decimal_large");
    let result = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    assert_eq!(number(&result, "total.logical"), 1.0);
    for path in [
        "total.cost",
        "total.tokens.input",
        "rows.0.cost",
        "rows.0.tokens.input",
    ] {
        assert_eq!(number(&result, path), 1.0, "{path}");
    }
}

#[test]
fn native_decimal_replacement_preserves_contributions_across_cells() {
    let (store, service) = setup();
    let mut large = Spec::new("ses_one", "prq_decimal_replace", 1);
    large.cost = Some(9_007_199_254_740_992.0);
    large.input = 9_007_199_254_740_992.0;
    let mut small = Spec::new("ses_one", "prq_decimal_retained", 2);
    small.cost = Some(1.0);
    small.input = 1.0;
    insert(&store, vec![large, small]);
    let mut replacement = Spec::new("ses_one", "prq_decimal_replace", 1);
    replacement.model = "moved";
    replacement.cost = Some(0.0);
    replacement.input = 0.0;
    let replacement = replacement.row();
    store
        .submit(move |tx| tx.put::<RequestTable>(&replacement))
        .unwrap()
        .wait()
        .unwrap();
    store.publish();
    let result = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    assert_eq!(number(&result, "total.logical"), 2.0);
    assert_eq!(number(&result, "rowCount"), 2.0);
    for path in ["total.cost", "total.tokens.input"] {
        assert_eq!(number(&result, path), 1.0, "{path}");
    }
}

#[test]
fn native_decimal_cross_cell_totals_are_order_independent() {
    let (store, service) = setup();
    for (session, values) in [
        ("ses_one", [9_007_199_254_740_992.0, 1.0, 1.0]),
        ("ses_two", [1.0, 1.0, 9_007_199_254_740_992.0]),
    ] {
        insert(
            &store,
            ["alpha", "bravo", "delta"]
                .into_iter()
                .zip(values)
                .enumerate()
                .map(|(index, (model, value))| {
                    let mut spec = Spec::new(
                        session,
                        &format!("prq_decimal_order_{session}_{index}"),
                        index as i64,
                    );
                    spec.model = model;
                    spec.cost = Some(value);
                    spec.input = value;
                    spec
                })
                .collect(),
        );
        let result = report(&store, &service, session, r#"{"group":"model"}"#);
        assert_eq!(number(&result, "total.logical"), 3.0);
        for path in ["total.cost", "total.tokens.input"] {
            assert_eq!(
                number(&result, path),
                9_007_199_254_740_994.0,
                "{session}: {path}"
            );
        }
    }
}

#[test]
fn native_decimal_cancellation_preserves_full_finite_input_range() {
    let (store, service) = setup();
    let mut large = Spec::new("ses_one", "prq_decimal_maximum", 1);
    large.cost = Some(f64::MAX);
    large.input = f64::MAX;
    let mut small = Spec::new("ses_one", "prq_decimal_subnormal", 2);
    small.cost = Some(f64::from_bits(1));
    small.input = f64::from_bits(1);
    insert(&store, vec![large, small]);
    let before = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    for path in ["total.cost", "total.tokens.input"] {
        assert_eq!(number(&before, path), f64::MAX, "{path}");
    }
    delete_ledger_row(&store, "prq_decimal_maximum");
    let after = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    assert_eq!(number(&after, "total.logical"), 1.0);
    for path in ["total.cost", "total.tokens.input"] {
        assert_eq!(number(&after, path).to_bits(), 1, "{path}");
    }
}

#[test]
fn report_pricing_selects_strict_context_tiers_before_base_and_router_prices() {
    let (store, service) = setup();
    let mut first = Spec::new("ses_one", "prq_tier_equal", 1);
    first.cost = None;
    first.input = 10.0;
    let mut second = Spec::new("ses_one", "prq_tier_above", 2);
    second.cost = None;
    second.input = 11.0;
    insert(&store, vec![first, second]);
    let pricer = Arc::new(|_: &PricingRef| {
        let mut pricing = catalog(2.0);
        let mut tier = pricing.provider[0].clone();
        tier.tier = Some(model::Tier {
            size: ycoding_schema::schema::Int::new(10).unwrap(),
        });
        tier.input = UsdPerMillionTokens::new(4.0).unwrap();
        pricing.provider.push(tier);
        pricing.router = catalog(100.0).provider;
        Ok(Some(pricing))
    });
    store.price(Some(pricer));
    store.publish();
    let result = {
        demand_support::prepare(
            &store.client(),
            Some(&id("ses_one")),
            std::slice::from_ref(&report_input(r#"{"group":"model"}"#)),
        )
        .unwrap();
        service.usage_report(&id("ses_one"), None, &report_input(r#"{"group":"model"}"#))
    }
    .unwrap()
    .encode();
    assert!((number(&result, "total.cost") - 0.000064).abs() < 1e-12);
    assert_eq!(string(&result, "rows.0.costProvenance"), "current_catalog");
}

#[test]
fn report_pricing_preserves_router_gaps_strict_boundaries_and_tier_order() {
    let (store, service) = setup();
    insert(
        &store,
        [5.0, 10.0, 11.0, 20.0, 21.0, 30.0, 30.0]
            .into_iter()
            .enumerate()
            .map(|(index, input)| {
                let mut spec = Spec::new(
                    "ses_one",
                    &format!("prq_price_ranges_{index}"),
                    index as i64 + 1,
                );
                spec.input = input;
                spec.cost = None;
                if index == 6 {
                    spec.source = "decision";
                }
                spec
            })
            .collect(),
    );
    let pricer = Arc::new(|_: &PricingRef| {
        let tier = |size, rate| {
            let mut cost = catalog(rate).provider.remove(0);
            cost.tier = Some(model::Tier {
                size: ycoding_schema::schema::Int::new(size).unwrap(),
            });
            cost
        };
        Ok(Some(Pricing {
            provider: vec![tier(10, 4.0), tier(20, 6.0), tier(20, 9.0)],
            router: vec![catalog(2.0).provider.remove(0), tier(5, 100.0)],
        }))
    });
    store.price(Some(pricer));
    store.publish();
    let input = report_input(r#"{"group":"model"}"#);
    for report in [
        {
            demand_support::prepare(
                &store.client(),
                Some(&id("ses_one")),
                std::slice::from_ref(&input),
            )
            .unwrap();
            service.usage_report(&id("ses_one"), None, &input)
        }
        .unwrap(),
        {
            demand_support::prepare(&store.client(), None, std::slice::from_ref(&input)).unwrap();
            service.usage_report_all(&input)
        }
        .unwrap(),
    ] {
        let report = report.encode();
        assert_eq!(number(&report, "total.logical"), 7.0);
        assert!((number(&report, "total.cost") - 0.00144).abs() < 1e-12);
        assert_eq!(number(&report, "total.costCoverage.pricedRequests"), 6.0);
        assert_eq!(number(&report, "total.costCoverage.unpricedRequests"), 1.0);
    }
}

fn report_days(store: &ReportStore, service: &Service, input: &str) -> Vec<String> {
    keys(&report(store, service, "ses_one", input))
}

#[test]
fn time_groups_follow_utc_and_fixed_offset_zones_and_reject_unknown_zones() {
    let (store, service) = setup();
    let instant = 1_767_245_400_000_i64;
    insert(&store, {
        let mut spec = Spec::new("ses_one", "prq_time", 1);
        spec.time = instant;
        vec![spec]
    });
    let rows = |input: &str| {
        let report = report(&store, &service, "ses_one", input);
        (
            string(&report, "rows.0.key"),
            string(&report, "rows.0.label"),
        )
    };
    assert_eq!(
        rows(r#"{"group":"hour"}"#),
        (
            "2026-01-01T05:00:00.000Z".into(),
            "2026-01-01T05:00 UTC".into()
        )
    );
    assert_eq!(
        rows(r#"{"group":"hour","timeZone":"UTC"}"#),
        (
            "2026-01-01T05:00:00+00:00".into(),
            "2026-01-01T05:00 +00:00".into()
        )
    );
    assert_eq!(
        rows(r#"{"group":"hour","timeZone":"-08:00"}"#),
        (
            "2025-12-31T21:00:00-08:00".into(),
            "2025-12-31T21:00 -08:00".into()
        )
    );
    assert_eq!(
        rows(r#"{"group":"day","timeZone":"-08:00"}"#),
        ("2025-12-31".into(), "2025-12-31".into())
    );
    assert_eq!(
        rows(r#"{"group":"month"}"#),
        ("2026-01".into(), "2026-01".into())
    );
    assert!(matches!(
        service.usage_report(
            &id("ses_one"),
            None,
            &report_input(r#"{"group":"hour","timeZone":"Mars/Olympus_Mons"}"#),
        ),
        Err(Error::Rejected(_))
    ));
}

fn millis(iso: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(iso)
        .unwrap()
        .timestamp_millis()
}

#[test]
fn iana_reports_match_intl_dst_days_repeated_hours_and_fractional_offset_boundaries() {
    let (store, service) = setup();
    let times = [
        "2026-03-08T04:30:00Z",
        "2026-03-08T05:30:00Z",
        "2026-03-09T03:30:00Z",
        "2026-03-09T04:30:00Z",
        "2027-03-08T18:14:00Z",
        "2027-03-08T18:15:00Z",
        "2027-04-30T18:14:00Z",
        "2027-04-30T18:15:00Z",
        "2026-10-25T00:30:00Z",
        "2026-10-25T01:30:00Z",
        "2026-03-08T06:30:00Z",
        "2026-03-08T07:30:00Z",
    ];
    insert(
        &store,
        times
            .iter()
            .enumerate()
            .map(|(index, time)| {
                let mut spec = Spec::new("ses_one", &format!("prq_zone_{index}"), index as i64 + 1);
                spec.time = millis(time);
                spec
            })
            .collect(),
    );
    let cases = [
        (
            "day",
            "America/New_York",
            "2026-03-08T05:00:00Z",
            "2026-03-09T04:00:00Z",
            vec!["2026-03-08"],
        ),
        (
            "hour",
            "Europe/Berlin",
            "2026-10-25T00:00:00Z",
            "2026-10-25T02:00:00Z",
            vec!["2026-10-25T02:00:00+02:00", "2026-10-25T02:00:00+01:00"],
        ),
        (
            "hour",
            "america/new_york",
            "2026-03-08T06:00:00Z",
            "2026-03-08T08:00:00Z",
            vec!["2026-03-08T01:00:00-05:00", "2026-03-08T03:00:00-04:00"],
        ),
        (
            "day",
            "Asia/Kathmandu",
            "2027-03-08T18:14:00Z",
            "2027-03-08T18:16:00Z",
            vec!["2027-03-08", "2027-03-09"],
        ),
        (
            "month",
            "Asia/Kathmandu",
            "2027-04-30T18:14:00Z",
            "2027-04-30T18:16:00Z",
            vec!["2027-04", "2027-05"],
        ),
    ];
    for (group, zone, from, to, expected) in cases {
        let input = report_input(&format!(
            r#"{{"group":"{group}","timeZone":"{zone}","from":{},"to":{}}}"#,
            millis(from),
            millis(to)
        ));
        let mut local = {
            demand_support::prepare(
                &store.client(),
                Some(&id("ses_one")),
                std::slice::from_ref(&input),
            )
            .unwrap();
            service.usage_report(&id("ses_one"), None, &input)
        }
        .unwrap();
        let global = {
            demand_support::prepare(&store.client(), None, std::slice::from_ref(&input)).unwrap();
            service.usage_report_all(&input)
        }
        .unwrap();
        assert_eq!(
            local.scope.as_ref().map(DomainEncode::encode),
            Some(JsonValue::String("session".into()))
        );
        assert_eq!(
            global.scope.as_ref().map(DomainEncode::encode),
            Some(JsonValue::String("backend".into()))
        );
        local.scope = global.scope.clone();
        assert_eq!(local, global);
        assert_eq!(keys(&global.encode()), expected);
        if group == "hour" {
            let descending = { demand_support::prepare(&store.client(), None, std::slice::from_ref(&report_input(&format!(r#"{{"group":"{group}","timeZone":"{zone}","from":{},"to":{},"order":"desc","limit":1}}"#, millis(from), millis(to))))).unwrap(); service.usage_report_all(&report_input(&format!(r#"{{"group":"{group}","timeZone":"{zone}","from":{},"to":{},"order":"desc","limit":1}}"#, millis(from), millis(to)))) }.unwrap();
            assert_eq!(descending.rows[0].key.as_str(), expected.last().copied());
            assert_eq!(descending.row_count.get(), 2);
            assert_eq!(descending.next_offset.unwrap().get(), 1);
        }
    }
    let input = report_input(&format!(
        r#"{{"group":"day","from":{},"to":{}}}"#,
        millis("2026-03-08T05:00:00Z"),
        millis("2026-03-09T04:00:00Z")
    ));
    assert_eq!(
        keys(
            &{
                demand_support::prepare(&store.client(), None, std::slice::from_ref(&input))
                    .unwrap();
                service.usage_report_all(&input)
            }
            .unwrap()
            .encode()
        ),
        ["2026-03-08", "2026-03-09"]
    );
    let backend = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap();
    let session = {
        demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
        service.usage(&id("ses_one"), None)
    }
    .unwrap();
    assert_eq!(string(&backend.encode(), "scope"), "backend");
    assert_eq!(string(&session.encode(), "scope"), "session");
    assert_eq!(
        provider_request::Summary {
            scope: None,
            ..backend
        },
        provider_request::Summary {
            scope: None,
            ..session
        }
    );
}

#[test]
fn utc_aliases_and_intl_offset_forms_canonicalize_and_invalid_zones_are_rejected() {
    let (store, service) = setup();
    insert(&store, vec![Spec::new("ses_one", "prq_alias", 1)]);
    for zone in [
        "UTC", "utc", "Etc/UTC", "GMT", "Etc/GMT", "UCT", "Etc/UCT", "-00:00",
    ] {
        assert_eq!(
            report_days(
                &store,
                &service,
                &format!(r#"{{"group":"hour","timeZone":"{zone}"}}"#)
            ),
            ["1970-01-01T00:00:00+00:00"]
        );
    }
    for zone in ["+05:30", "+0530", "Asia/Kolkata"] {
        assert_eq!(
            report_days(
                &store,
                &service,
                &format!(r#"{{"group":"hour","timeZone":"{zone}"}}"#)
            ),
            ["1970-01-01T05:00:00+05:30"]
        );
    }
    assert_eq!(
        report_days(&store, &service, r#"{"group":"hour","timeZone":"+05"}"#),
        ["1970-01-01T05:00:00+05:00"]
    );
    for zone in [
        "Z",
        "Mars/Olympus_Mons",
        "+24:00",
        "+01:60",
        "+1",
        " UTC",
        "CST6CDT",
        "est5edt",
        "MST7MDT",
        "PST8PDT",
    ] {
        for group in ["hour", "model"] {
            assert!(matches!(
                service.usage_report_all(&report_input(&format!(
                    r#"{{"group":"{group}","timeZone":"{zone}"}}"#
                )),),
                Err(Error::Rejected("Invalid IANA time zone"))
            ));
        }
    }
}

#[test]
fn backend_usage_includes_roots_children_archived_locations_once_and_uses_global_latest_order() {
    let (store, service) = setup();
    sessions(
        &store,
        vec![
            ("ses_child", Some("ses_one"), 20),
            ("ses_other_root", None, 30),
        ],
    );
    store
        .submit(|tx| {
            let mut row = support::record("ses_archived");
            row.directory = "/other".into();
            row.project_id = "global".into();
            row.time_archived = Some(1);
            row.time_updated = 40;
            ProjectTable::insert(
                tx,
                &Project {
                    id: "global".into(),
                    worktree: "/".into(),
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
            )?;
            SessionTable::insert(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    insert(
        &store,
        ["ses_one", "ses_child", "ses_other_root", "ses_archived"]
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let mut spec = Spec::new(name, &format!("prq_all_{index}"), 1);
                spec.time = 100;
                spec.cost = if index == 3 { None } else { Some(index as f64) };
                spec.timing = if index == 3 {
                    Some(r#"{"firstOutputMs":99}"#)
                } else {
                    None
                };
                spec
            })
            .collect(),
    );
    let summary = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap();
    assert_eq!(summary.logical.get(), 4);
    assert_eq!(summary.cost.unwrap().get(), 3.0);
    assert_eq!(
        summary
            .latest_timing
            .unwrap()
            .first_output_ms
            .unwrap()
            .get(),
        99
    );
    let pricer = Arc::new(|reference: &PricingRef| {
        assert_eq!(reference.directory.as_str(), Some("/other"));
        Ok(Some(catalog(2.0)))
    });
    store.price(Some(pricer));
    store.publish();
    let report = { demand_support::prepare(&store.client(), None, std::slice::from_ref(&report_input(r#"{"group":"session","sort":"cost","order":"desc","offset":1,"limit":2,"from":100,"to":101}"#))).unwrap(); service.usage_report_all(&report_input(r#"{"group":"session","sort":"cost","order":"desc","offset":1,"limit":2,"from":100,"to":101}"#)) }.unwrap().encode();
    assert_eq!(number(&report, "total.logical"), 4.0);
    assert_eq!(number(&report, "rowCount"), 4.0);
    assert_eq!(keys(&report), ["ses_child", "ses_archived"]);
    assert_eq!(number(&report, "nextOffset"), 3.0);
    assert_eq!(string(&report, "rows.1.costProvenance"), "current_catalog");
}

#[test]
fn ranges_are_half_open_and_sorting_breaks_ties_by_key() {
    let (store, service) = setup();
    insert(&store, {
        let rows = [
            ("a", 1, 3.0, 5.0),
            ("b", 2, 1.0, 5.0),
            ("c", 3, 2.0, 9.0),
            ("d", 4, 2.0, 1.0),
        ];
        rows.iter()
            .map(|(agent, time, cost, input)| {
                let mut spec = Spec::new("ses_one", &format!("prq_sort_{agent}"), *time);
                spec.agent = *agent;
                spec.cost = Some(*cost);
                spec.input = *input;
                spec.time = *time;
                spec
            })
            .collect()
    });
    let order = |input: &str| keys(&report(&store, &service, "ses_one", input));
    assert_eq!(order(r#"{"group":"agent"}"#), ["a", "b", "c", "d"]);
    assert_eq!(
        order(r#"{"group":"agent","order":"desc"}"#),
        ["d", "c", "b", "a"]
    );
    assert_eq!(
        order(r#"{"group":"agent","sort":"cost","order":"desc"}"#),
        ["a", "c", "d", "b"]
    );
    assert_eq!(
        order(r#"{"group":"agent","sort":"tokens","order":"asc"}"#),
        ["d", "a", "b", "c"]
    );
    assert_eq!(
        order(r#"{"group":"agent","sort":"steps","order":"desc"}"#),
        ["a", "b", "c", "d"]
    );
    assert_eq!(order(r#"{"group":"agent","from":2,"to":4}"#), ["b", "c"]);
    let limited = report(
        &store,
        &service,
        "ses_one",
        r#"{"group":"agent","limit":2}"#,
    );
    assert_eq!(number(&limited, "nextOffset"), 2.0);
    assert_eq!(number(&limited, "total.logical"), 4.0);
}

#[test]
fn speed_uses_ranked_percentiles_and_observed_generation_windows() {
    let (store, service) = setup();
    let timings = [
        r#"{"firstOutputMs":10,"totalMs":100,"generatedTokens":10,"observedGenerationDurationNs":2000000000}"#,
        r#"{"firstOutputMs":40,"totalMs":400,"generatedTokens":10,"observedGenerationDurationNs":500000000}"#,
        r#"{"firstOutputMs":20,"totalMs":200,"generationDurationNs":1000000000}"#,
        r#"{"firstOutputMs":30,"totalMs":300}"#,
    ];
    insert(
        &store,
        timings
            .iter()
            .enumerate()
            .map(|(index, timing)| {
                let mut spec =
                    Spec::new("ses_one", &format!("prq_speed_{index}"), index as i64 + 1);
                spec.timing = Some(*timing);
                spec.time = 10;
                spec
            })
            .collect(),
    );
    let report = report(&store, &service, "ses_one", r#"{"group":"agent"}"#);
    assert_eq!(
        at(&report, "rows.0.speed"),
        &json(
            r#"{"generationSamples":1,"providerTimedSamples":0,"observedSamples":1,"firstOutputP50Ms":20,"firstOutputP95Ms":40,"firstOutputP99Ms":40,"totalP50Ms":200,"totalP95Ms":400,"totalP99Ms":400,"outputTokensPerSecond":5,"samples":4}"#
        )
    );
}

#[test]
fn timing_free_groups_have_no_speed_and_helper_continuation_counts_are_exact() {
    let (store, service) = setup();
    insert(&store, {
        let mut step = Spec::new("ses_one", "prq_step", 1);
        step.attempts = 3;
        step.continuation = "continued";
        let mut helper = Spec::new("ses_one", "prq_title", 2);
        helper.source = "title";
        helper.continuation = "fallback";
        helper.reported = None;
        vec![step, helper]
    });
    let report = report(&store, &service, "ses_one", r#"{"group":"agent"}"#);
    assert!(!has(&report, "rows.0.speed"));
    assert_eq!(number(&report, "total.logical"), 2.0);
    assert_eq!(number(&report, "total.physical"), 4.0);
    assert_eq!(number(&report, "total.helpers"), 1.0);
    assert_eq!(number(&report, "total.continued"), 1.0);
    assert_eq!(number(&report, "total.fallback"), 1.0);
    assert_eq!(
        at(&report, "total.cacheReadReported"),
        &JsonValue::Bool(false)
    );
    assert_eq!(string(&report, "total.costProvenance"), "recorded");
}

#[test]
fn project_groups_label_global_named_and_unnamed_projects() {
    let (store, service) = setup();
    store
        .submit(|tx| {
            ProjectTable::insert(
                tx,
                &Project {
                    id: "global".into(),
                    worktree: "/".into(),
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
            )?;
            ProjectTable::insert(
                tx,
                &Project {
                    id: "prj_named".into(),
                    worktree: "/named".into(),
                    vcs: None,
                    name: Some("Named".into()),
                    icon_url: None,
                    icon_url_override: None,
                    icon_color: None,
                    time_created: 1,
                    time_updated: 1,
                    time_initialized: None,
                    sandboxes: vec![],
                    commands: None,
                },
            )?;
            for (name, project) in [("ses_global", "global"), ("ses_named", "prj_named")] {
                let mut record = support::record(name);
                record.project_id = project.into();
                record.parent_id = Some("ses_one".into());
                SessionTable::insert(tx, &record)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    insert(
        &store,
        ["ses_one", "ses_global", "ses_named"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| Spec::new(name, &format!("prq_project_{index}"), 1))
            .collect(),
    );
    let own = report(&store, &service, "ses_one", r#"{"group":"project"}"#);
    assert_eq!(keys(&own), ["prj_one"]);
    let report = selected_report(
        &store,
        &service,
        "ses_one",
        Some(Selection::Subtree),
        r#"{"group":"project"}"#,
    );
    assert_eq!(keys(&report), ["global", "prj_named", "prj_one"]);
    assert_eq!(string(&report, "rows.0.label"), "Global (no project)");
    assert_eq!(string(&report, "rows.1.label"), "Named · /named");
    assert_eq!(string(&report, "rows.2.label"), "/project");
}

fn catalog(cost: f64) -> Pricing {
    Pricing {
        provider: vec![model::Cost {
            tier: None,
            input: UsdPerMillionTokens::decode(&JsonValue::Number(cost)).unwrap(),
            output: UsdPerMillionTokens::decode(&JsonValue::Number(0.0)).unwrap(),
            cache: model::CacheCost {
                read: UsdPerMillionTokens::decode(&JsonValue::Number(0.0)).unwrap(),
                write: UsdPerMillionTokens::decode(&JsonValue::Number(0.0)).unwrap(),
            },
        }],
        router: Vec::new(),
    }
}

fn unpriced(store: &ReportStore) {
    insert(store, {
        let mut old = Spec::new("ses_one", "prq_old", 1);
        old.cost = None;
        old.input = 1000.0;
        old.time = 0;
        let mut new = Spec::new("ses_one", "prq_new", 2);
        new.cost = None;
        new.input = 1000.0;
        new.time = 1;
        let mut decision = Spec::new("ses_one", "prq_decision", 3);
        decision.cost = None;
        decision.source = "decision";
        decision.input = 1000.0;
        vec![old, new, decision]
    });
}

#[test]
fn pricing_missing_usage_only_has_zero_subtotal_without_claiming_a_price() {
    let (store, service) = setup();
    let mut row = Spec::new("ses_one", "prq_missing_usage", 1).row();
    row.cost = None;
    row.usage_reported = Some(0);
    store.price(Some(Arc::new(|_| Ok(Some(catalog(2.0))))));
    insert_rows(&store, vec![row]);
    let summary = service.usage(&id("ses_one"), None).unwrap().encode();
    assert_eq!(number(&summary, "costCoverage.pricedRequests"), 0.0);
    assert_eq!(number(&summary, "costCoverage.unpricedRequests"), 1.0);
    assert!(!has(&summary, "models.0.costProvenance"));
    assert!(!has(&summary, "models.0.cost"));
    assert_eq!(number(&summary, "cost"), 0.0);
}

#[test]
fn pricing_live_custom_uses_exact_rates_before_intentional_zero() {
    use ycoding_core::{
        resources::{catalog::Catalog, model::Resolver},
        session::usage,
    };
    let mut catalog = Catalog::new(vec![]);
    catalog.configure(&[json(r#"{"providers":{
        "private":{"package":"aisdk:@ai-sdk/openai-compatible","settings":{"baseURL":"http://127.0.0.1:1/v1"},"models":{
            "local":{},"priced":{"cost":{"input":4,"output":8}},"alias":{"modelID":"priced"},"routed":{}
        }},
        "openrouter":{"models":{"private/routed":{"cost":{"input":6,"output":10}}}}
    }}"#)]).unwrap();
    let resolver = Resolver::new(catalog);
    let cost = |name: &str, output_tokens| {
        let selection = model::Ref {
            provider_id: provider::Id("private".into()),
            id: name.into(),
            profile: None,
            variant: None,
        };
        let info = resolver.resolve(&selection, &[], None).unwrap().info;
        let report = ycoding_ai::llm::Usage {
            non_cached_input_tokens: Some(100_000.0),
            output_tokens,
            ..Default::default()
        };
        usage::estimated_cost_from_llm(
            &info.cost,
            &report,
            &usage::tokens(Some(&report)),
            "compatible",
            None,
        )
    };
    assert_eq!(cost("priced", Some(0.0)), Some(0.4));
    assert_eq!(cost("local", None), None);
    assert_eq!(cost("local", Some(0.0)), Some(0.0));
    assert_eq!(cost("alias", Some(0.0)), Some(0.4));
    assert_eq!(cost("routed", Some(0.0)), Some(0.6));
}

#[test]
fn pricing_custom_without_an_applicable_tier_only_defaults_below_threshold() {
    use ycoding_core::{
        resources::{catalog::Catalog, model::Resolver},
        session::usage,
    };
    let mut catalog = Catalog::new(vec![]);
    catalog.configure(&[json(r#"{"providers":{"private":{
        "package":"aisdk:@ai-sdk/openai-compatible","settings":{"baseURL":"http://127.0.0.1:1/v1"},
        "models":{"tiered":{"cost":[{"tier":{"type":"context","size":100000},"input":4,"output":8}]}}
    }}}"#)]).unwrap();
    let resolver = Resolver::new(catalog);
    let selection = model::Ref {
        provider_id: provider::Id("private".into()),
        id: "tiered".into(),
        variant: None,
        profile: None,
    };
    let rates = resolver.resolve(&selection, &[], None).unwrap().info.cost;
    let price = |input| {
        let report = ycoding_ai::llm::Usage {
            non_cached_input_tokens: Some(input),
            output_tokens: Some(0.0),
            ..Default::default()
        };
        usage::estimated_cost_from_llm(
            &rates,
            &report,
            &usage::tokens(Some(&report)),
            "compatible",
            None,
        )
    };
    assert_eq!(price(200_000.0), Some(0.8));
    assert_eq!(price(100_000.0), Some(0.0));
    let reference = PricingRef {
        directory: "/project".into(),
        workspace_id: None,
        provider: "private".into(),
        model: "tiered".into(),
        profile: None,
    };
    assert_eq!(
        reference
            .resolve(&resolver.catalog(), &[])
            .unwrap()
            .provider,
        rates
    );
}

#[test]
fn pricing_alias_cycles_and_openrouter_self_lookup_leave_catalog_rates_untouched() {
    use ycoding_core::resources::{catalog::Catalog, model::Resolver};
    let mut catalog = Catalog::new(vec![]);
    catalog.configure(&[json(r#"{"providers":{
        "private":{"package":"aisdk:@ai-sdk/openai-compatible","settings":{"baseURL":"http://127.0.0.1:1/v1"},"models":{
            "a":{"modelID":"b"},"b":{"modelID":"a"}
        }},
        "openrouter":{"models":{"private/a":{},"self":{"modelID":"self"}}}
    }}"#)]).unwrap();
    let before = catalog.all(&[]);
    let resolver = Resolver::new(catalog);
    let catalog = resolver.catalog();
    let reference = |provider: &str, model: &str| PricingRef {
        directory: "/project".into(),
        workspace_id: None,
        provider: provider.into(),
        model: model.into(),
        profile: None,
    };
    assert!(
        reference("openrouter", "self")
            .resolve(&catalog, &[])
            .is_none()
    );
    for name in ["a", "b"] {
        let selection = model::Ref {
            provider_id: provider::Id("private".into()),
            id: name.into(),
            variant: None,
            profile: None,
        };
        let rates = resolver.resolve(&selection, &[], None).unwrap().info.cost;
        assert_eq!(rates.len(), 1);
        assert_eq!(rates[0].input.get(), 0.0);
        assert_eq!(
            reference("private", name)
                .resolve(&catalog, &[])
                .unwrap()
                .provider,
            rates
        );
        assert!(
            catalog
                .get(&selection.provider_id, &selection.id, None, &[])
                .unwrap()
                .cost
                .is_empty()
        );
    }
    assert_eq!(catalog.all(&[]), before);
}

#[test]
fn pricing_historical_antigravity_survives_a_route_switch_without_prefix_matching() {
    let mut catalog = ycoding_core::resources::catalog::Catalog::new(vec![]);
    catalog
        .configure(&[json(
            r#"{"providers":{"antigravity":{"route":"oauth"},"google":{"models":{
        "gemini-4-neon":{"cost":{"input":3,"output":15}}
    }}}}"#,
        )])
        .unwrap();
    let price = |provider: &str, model: &str| {
        PricingRef {
            directory: "/project".into(),
            workspace_id: None,
            provider: provider.into(),
            model: model.into(),
            profile: None,
        }
        .resolve(&catalog, &[])
    };
    for provider in ["antigravity", "agy"] {
        assert!(price(provider, "gemini-4-neon-unknown").is_none());
        assert_eq!(
            price(provider, "gemini-4-neon").unwrap().provider[0]
                .input
                .get(),
            3.0
        );
    }
}

#[test]
fn historical_antigravity_summary_reprices_reported_usage_once_and_keeps_unknowns_unpriced() {
    let (store, service) = setup();
    let session = id("ses_one");
    let summary = || service.usage(&session, None).unwrap().encode();
    let row = |number, model: &str, cost, reported| {
        let mut request = Spec::new("ses_one", &format!("prq_acp_{number}"), number).row();
        request.model = Document::from_domain(&model::Ref {
            provider_id: provider::Id("antigravity".into()),
            id: model.into(),
            variant: Some("high".into()),
            profile: None,
        })
        .unwrap();
        request.route_id = "antigravity-acp".into();
        request.cost = cost;
        request.usage_reported = reported;
        request.tokens = Document::new(json(
            r#"{"input":300000,"output":20000,"reasoning":10000,"cache":{"read":50000,"write":0}}"#,
        ))
        .unwrap();
        request
    };
    let coverage = |summary: &JsonValue, priced, unpriced| {
        assert_eq!(number(summary, "costCoverage.pricedRequests"), priced);
        assert_eq!(number(summary, "costCoverage.unpricedRequests"), unpriced);
    };
    let empty = summary();
    coverage(&empty, 0.0, 0.0);
    assert!(!has(&empty, "cost"));
    insert_rows(
        &store,
        vec![
            row(1, "gemini-4-neon", Some(1.25), Some(1)),
            row(2, "gemini-4-neon", None, Some(1)),
        ],
    );
    let before = summary();
    coverage(&before, 1.0, 1.0);
    assert_eq!(number(&before, "cost"), 1.25);
    assert_eq!(number(&before, "models.0.requests"), 2.0);
    let mut catalog = ycoding_core::resources::catalog::Catalog::new(Vec::new());
    catalog.configure(&[json(r#"{"providers":{"google":{"models":{
        "gemini-4-neon":{"cost":[{"input":3,"output":15,"cache":{"read":1}},{"tier":{"type":"context","size":200000},"input":9,"output":30}]},
        "gemini-4-carbon":{"cost":{"input":0,"output":0}}
    }}}}"#)]).unwrap();
    store.price(Some(Arc::new(move |reference| {
        Ok(reference.resolve(&catalog, &[]))
    })));
    assert!(matches!(
        service.usage(&session, None),
        Err(Error::Domain {
            kind: "Usage.PreparedUnavailable",
            ..
        })
    ));
    for pass in 0..2 {
        if pass == 1 {
            store.views.invalidate();
        }
        store.publish();
        for current in [summary(), service.usage_all().unwrap().encode()] {
            coverage(&current, 2.0, 0.0);
            assert_eq!(number(&current, "cost"), 2.65);
            assert_eq!(number(&current, "models.0.cost"), 2.65);
            assert_eq!(
                string(&current, "models.0.costProvenance"),
                "current_catalog"
            );
            assert_eq!(at(&current, "tokens"), at(&before, "tokens"));
        }
    }
    for (number, recorded) in [(1, Some(1.25)), (2, None)] {
        let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(
            &format!("prq_acp_{number}").into(),
        )]);
        let snapshot = store.client().snapshot().unwrap();
        assert_eq!(
            snapshot.get::<RequestTable>(&key).unwrap().unwrap().cost,
            recorded
        );
        assert_eq!(
            snapshot
                .get::<UsageAnalyticsRequestTable>(&key)
                .unwrap()
                .unwrap()
                .cost,
            recorded
        );
    }
    insert_rows(
        &store,
        vec![
            row(3, "gemini-4-neon", None, Some(0)),
            row(4, "gemini-4-neon", None, None),
            row(5, "gemini-4-unknown", None, Some(1)),
            row(6, "gemini-4-carbon", None, Some(1)),
            row(7, "gemini-4-neon", Some(0.0), Some(1)),
        ],
    );
    let mixed = summary();
    coverage(&mixed, 4.0, 3.0);
    assert_eq!(number(&mixed, "cost"), 2.65);
    assert_eq!(number(&mixed, "models.1.cost"), 0.0);
    assert!(!has(&mixed, "models.2.cost"));
    let report = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    coverage(at(&report, "total"), 4.0, 3.0);
    assert_eq!(number(&report, "total.cost"), 2.65);
}

#[test]
fn historical_custom_accounting_zero_requires_an_exact_configured_model_and_reported_usage() {
    let (store, service) = setup();
    let mut catalog = ycoding_core::resources::catalog::Catalog::new(
        ycoding_core::resources::catalog::models_dev::normalize(&json(include_str!(
            "fixtures/model-catalog/models-dev-priced.json"
        )))
        .unwrap(),
    );
    catalog.configure(&[json(r#"{"providers":{
        "acme":{"models":{"priced":{"name":"Configured"},"alias":{"modelID":"priced"}}},
        "private":{"package":"aisdk:@ai-sdk/openai-compatible","settings":{"baseURL":"http://127.0.0.1:1/v1"},"models":{
            "local":{},"priced":{"cost":{"input":4,"output":8}},"explicit-zero":{"cost":{"input":0,"output":0}},"routed":{}
        }},
        "openrouter":{"models":{"private/routed":{"cost":{"input":6,"output":10}}}}
    }}"#)]).unwrap();
    let reference = |provider: &str, model: &str| PricingRef {
        directory: "/project".into(),
        workspace_id: None,
        provider: provider.into(),
        model: model.into(),
        profile: None,
    };
    for model in ["priced", "alias"] {
        let master = reference("acme", model).resolve(&catalog, &[]).unwrap();
        assert_eq!(master.provider[0].input.get(), 2.0);
    }
    assert!(
        reference("acme", "unknown")
            .resolve(&catalog, &[])
            .is_none()
    );
    let mut invalid_profile = reference("private", "local");
    invalid_profile.profile = Some("missing".into());
    assert!(invalid_profile.resolve(&catalog, &[]).is_none());
    store.price(Some(Arc::new(move |reference| {
        Ok(reference.resolve(&catalog, &[]))
    })));
    let request = |number, model: &'static str| {
        let mut spec = Spec::new("ses_one", &format!("prq_custom_{number}"), number);
        spec.provider = "private";
        spec.model = model;
        spec.input = 100_000.0;
        spec.cost = None;
        spec.row()
    };
    insert_rows(
        &store,
        vec![request(1, "local"), request(2, "explicit-zero")],
    );
    let summary = || service.usage(&id("ses_one"), None).unwrap().encode();
    let free = summary();
    assert_eq!(number(&free, "cost"), 0.0);
    assert_eq!(number(&free, "costCoverage.pricedRequests"), 2.0);
    assert_eq!(number(&free, "costCoverage.unpricedRequests"), 0.0);
    for i in 0..2 {
        assert_eq!(
            string(&free, &format!("models.{i}.costProvenance")),
            "current_catalog"
        );
    }
    let mut unreported = request(5, "local");
    unreported.usage_reported = Some(0);
    insert_rows(
        &store,
        vec![
            request(3, "priced"),
            request(4, "routed"),
            unreported,
            request(6, "unknown"),
        ],
    );
    let mixed = summary();
    assert_eq!(number(&mixed, "cost"), 1.0);
    assert_eq!(number(&mixed, "costCoverage.pricedRequests"), 4.0);
    assert_eq!(number(&mixed, "costCoverage.unpricedRequests"), 2.0);
    assert_eq!(number(&mixed, "models.0.cost"), 0.6);
    assert_eq!(number(&mixed, "models.1.cost"), 0.4);
    assert!(!has(&mixed, "models.4.cost"));
}

#[test]
fn reported_zero_tokens_need_an_applicable_rate_even_on_a_configured_standard_model() {
    let (store, service) = setup();
    let mut catalog = ycoding_core::resources::catalog::Catalog::new(Vec::new());
    catalog
        .configure(&[json(
            r#"{"providers":{"openai":{"models":{
            "known":{"cost":{"input":2,"output":4}},"missing":{}
        }}}}"#,
        )])
        .unwrap();
    store.price(Some(Arc::new(move |reference| {
        Ok(reference.resolve(&catalog, &[]))
    })));
    let mut known = Spec::new("ses_one", "prq_zero", 1);
    known.model = "known";
    known.cost = None;
    known.input = 0.0;
    insert(&store, vec![known]);
    let summary = || service.usage(&id("ses_one"), None).unwrap().encode();
    let free = summary();
    assert_eq!(number(&free, "cost"), 0.0);
    assert_eq!(number(&free, "costCoverage.pricedRequests"), 1.0);
    assert_eq!(number(&free, "costCoverage.unpricedRequests"), 0.0);
    let mut missing = Spec::new("ses_one", "prq_missing", 2);
    missing.model = "missing";
    missing.cost = None;
    missing.input = 0.0;
    insert(&store, vec![missing]);
    let mixed = summary();
    assert_eq!(number(&mixed, "cost"), 0.0);
    assert_eq!(number(&mixed, "costCoverage.pricedRequests"), 1.0);
    assert_eq!(number(&mixed, "costCoverage.unpricedRequests"), 1.0);
    assert_eq!(string(&mixed, "models.1.model.id"), "missing");
    assert!(!has(&mixed, "models.1.cost"));
}

#[test]
fn unpriced_requests_are_priced_from_the_catalog_with_current_catalog_provenance() {
    let (store, service) = setup();
    unpriced(&store);
    let pricer = Arc::new(|reference: &PricingRef| {
        assert_eq!(reference.provider.to_utf8().unwrap(), "openai");
        assert_eq!(reference.model.to_utf8().unwrap(), "gpt");
        assert_eq!(reference.directory.to_utf8().unwrap(), "/project");
        Ok(Some(catalog(2.0)))
    });
    store.price(Some(pricer));
    store.publish();
    let summary = {
        demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
        service.usage(&id("ses_one"), None)
    }
    .unwrap()
    .encode();
    assert_eq!(number(&summary, "logical"), 3.0);
    assert!((number(&summary, "cost") - 0.004).abs() < 1e-12);
    assert!((number(&summary, "models.0.cost") - 0.004).abs() < 1e-12);
    assert_eq!(
        string(&summary, "models.0.costProvenance"),
        "current_catalog"
    );

    let report = {
        demand_support::prepare(
            &store.client(),
            Some(&id("ses_one")),
            std::slice::from_ref(&report_input(r#"{"group":"model"}"#)),
        )
        .unwrap();
        service.usage_report(&id("ses_one"), None, &report_input(r#"{"group":"model"}"#))
    }
    .unwrap()
    .encode();
    assert!((number(&report, "total.cost") - 0.004).abs() < 1e-12);
    assert!((number(&report, "rows.0.cost") - 0.004).abs() < 1e-12);
    assert_eq!(string(&report, "rows.0.costProvenance"), "current_catalog");
    let windowed = {
        demand_support::prepare(
            &store.client(),
            Some(&id("ses_one")),
            std::slice::from_ref(&report_input(r#"{"group":"model","to":1}"#)),
        )
        .unwrap();
        service.usage_report(
            &id("ses_one"),
            None,
            &report_input(r#"{"group":"model","to":1}"#),
        )
    }
    .unwrap()
    .encode();
    assert!((number(&windowed, "total.cost") - 0.002).abs() < 1e-12);
}

#[test]
fn without_catalog_pricing_unpriced_requests_report_no_cost() {
    let (store, service) = setup();
    unpriced(&store);
    let summary = {
        demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
        service.usage(&id("ses_one"), None)
    }
    .unwrap()
    .encode();
    assert_eq!(number(&summary, "logical"), 3.0);
    assert!(!has(&summary, "cost"));
    assert_eq!(number(&summary, "costCoverage.pricedRequests"), 0.0);
    assert_eq!(number(&summary, "costCoverage.unpricedRequests"), 3.0);
    assert!(!has(&summary, "models.0.cost"));
    store.price(Some(Arc::new(|_: &PricingRef| Ok(None))));
    store.publish();
    let unresolved = {
        demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
        service.usage(&id("ses_one"), None)
    }
    .unwrap()
    .encode();
    assert_eq!(unresolved, summary);
}

#[test]
fn a_read_holds_one_coherent_snapshot_while_pricing_resolves() {
    let (store, service) = setup();
    unpriced(&store);
    store.price(Some(Arc::new(|_| Ok(Some(catalog(2.0))))));
    store.publish();
    let summary = {
        demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
        service.usage(&id("ses_one"), None)
    }
    .unwrap()
    .encode();
    assert_eq!(number(&summary, "logical"), 3.0);
    assert!((number(&summary, "cost") - 0.004).abs() < 1e-12);
    let writes = Arc::new(AtomicUsize::new(0));
    let observed = writes.clone();
    let client = store.client();
    store.price(Some(Arc::new(move |_| {
        if observed.fetch_add(1, Ordering::SeqCst) == 0 {
            let mut late = Spec::new("ses_one", "prq_late", 9);
            late.cost = Some(7.0);
            write_rows(&client, vec![late.row()]);
        }
        Ok(Some(catalog(2.0)))
    })));
    assert!(store.views.publish().unwrap());
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    store.price(None);
    store.publish();
    assert_eq!(
        number(
            &{
                demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
                service.usage(&id("ses_one"), None)
            }
            .unwrap()
            .encode(),
            "logical"
        ),
        4.0
    );
}

#[test]
fn summary_pricing_retains_negative_results_for_every_published_reference() {
    let (store, service) = setup();
    let models = (0..257)
        .map(|index| format!("cached-{index}"))
        .collect::<Vec<_>>();
    let sequence = [0, 0].into_iter().chain(1..257).chain([0, 256, 1, 1]);
    insert_rows(
        &store,
        sequence
            .enumerate()
            .map(|(ordinal, index)| {
                let mut spec = Spec::new(
                    "ses_one",
                    &format!("prq_cached_{ordinal:04}"),
                    ordinal as i64 + 1,
                );
                spec.model = &models[index];
                spec.cost = None;
                spec.input = 1000.0;
                spec.time = ordinal as i64;
                spec.row()
            })
            .collect(),
    );
    let calls = Arc::new(Mutex::new(vec![0; 257]));
    let observed = calls.clone();
    store.price(Some(Arc::new(move |reference: &PricingRef| {
        let index = reference
            .model
            .to_utf8()
            .unwrap()
            .strip_prefix("cached-")
            .unwrap()
            .parse::<usize>()
            .unwrap();
        observed.lock().unwrap()[index] += 1;
        Ok((index % 2 == 1).then(|| catalog(2.0)))
    })));
    store.publish();
    let summary = {
        demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
        service.usage(&id("ses_one"), None)
    }
    .unwrap()
    .encode();
    assert_eq!(number(&summary, "logical"), 262.0);
    assert!((number(&summary, "cost") - 0.26).abs() < 1e-12);
    assert_eq!(
        {
            demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
            service.usage(&id("ses_one"), None)
        }
        .unwrap()
        .encode(),
        summary
    );
    assert!(calls.lock().unwrap().iter().all(|count| *count == 1));
}

#[test]
fn a_report_excludes_writes_during_pricing_and_the_next_read_includes_them() {
    let (store, service) = setup();
    unpriced(&store);
    store.price(Some(Arc::new(|_| Ok(Some(catalog(2.0))))));
    store.publish();
    let input = report_input(r#"{"group":"model","timeZone":"Europe/Berlin"}"#);
    let result = {
        demand_support::prepare(
            &store.client(),
            Some(&id("ses_one")),
            std::slice::from_ref(&input),
        )
        .unwrap();
        service.usage_report(&id("ses_one"), None, &input)
    }
    .unwrap();
    assert_eq!(result.total.logical.get(), 3);
    assert!((result.total.cost.unwrap().get() - 0.004).abs() < 1e-12);
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let client = store.client();
    let sessions = service.clone();
    store.price(Some(Arc::new(move |_| {
        observed.fetch_add(1, Ordering::SeqCst);
        assert_eq!(
            sessions.get(&id("ses_one")).unwrap().unwrap().id,
            id("ses_one")
        );
        let mut late = Spec::new("ses_one", "prq_report_late", 9);
        late.cost = Some(7.0);
        write_rows(&client, vec![late.row()]);
        Ok(Some(catalog(2.0)))
    })));
    assert!(store.views.publish().unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    store.price(None);
    store.publish();
    let next = {
        demand_support::prepare(
            &store.client(),
            Some(&id("ses_one")),
            std::slice::from_ref(&input),
        )
        .unwrap();
        service.usage_report(&id("ses_one"), None, &input)
    }
    .unwrap();
    assert_eq!(next.total.logical.get(), 4);
    assert_eq!(next.total.cost.unwrap().get(), 7.0);
}

#[test]
fn backend_report_predicates_and_pricing_share_the_captured_snapshot() {
    let (store, service) = setup();
    insert(
        &store,
        (0..10)
            .map(|index| {
                let mut spec = Spec::new("ses_one", &format!("prq_predicate_{index}"), index + 1);
                spec.time = 100;
                spec.cost = None;
                spec.profile = Some("work");
                spec.variant = Some("high");
                match index {
                    1 => spec.time = 101,
                    2 => spec.time = 99,
                    3 => spec.time = 102,
                    4 => spec.provider = "other",
                    5 => spec.model = "other",
                    6 => spec.profile = Some("other"),
                    7 => spec.variant = Some("other"),
                    8 => spec.profile = None,
                    9 => spec.variant = None,
                    _ => {}
                }
                spec
            })
            .collect(),
    );
    store.price(Some(Arc::new(|_| Ok(Some(catalog(2.0))))));
    store.publish();
    let input = report_input(
        r#"{"group":"model","from":100,"to":102,"providerID":"openai","modelID":"gpt","profile":"work","selectedEffort":"high"}"#,
    );
    let result = {
        demand_support::prepare(&store.client(), None, std::slice::from_ref(&input)).unwrap();
        service.usage_report_all(&input)
    }
    .unwrap();
    assert_eq!(result.total.logical.get(), 2);
    assert_eq!(result.row_count.get(), 1);
    assert!((result.total.cost.unwrap().get() - 0.00004).abs() < 1e-12);
    assert_eq!(
        string(&result.encode(), "total.costProvenance"),
        "current_catalog"
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let client = store.client();
    store.price(Some(Arc::new(move |_| {
        if observed.fetch_add(1, Ordering::SeqCst) == 0 {
            let mut late = Spec::new("ses_one", "prq_predicate_late", 11);
            late.time = 100;
            late.cost = None;
            late.profile = Some("work");
            late.variant = Some("high");
            write_rows(&client, vec![late.row()]);
        }
        Ok(Some(catalog(2.0)))
    })));
    assert!(store.views.publish().unwrap());
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    store.price(None);
    store.publish();
    let next = {
        demand_support::prepare(&store.client(), None, std::slice::from_ref(&input)).unwrap();
        service.usage_report_all(&input)
    }
    .unwrap();
    assert_eq!(next.total.logical.get(), 3);
    assert_eq!(next.row_count.get(), 1);
    assert_eq!(next.total.cost, None);
}

#[test]
fn sparse_report_filters_and_unpriced_references_cross_source_pages() {
    let (store, service) = setup();
    insert(
        &store,
        (0..10_017)
            .map(|index| {
                let mut spec = Spec::new("ses_one", &format!("prq_sparse_{index:05}"), index + 1);
                spec.time = index;
                spec.cost = None;
                spec.model = if index == 10_016 { "missing" } else { "priced" };
                spec.timing = Some(r#"{"firstOutputMs":10,"totalMs":20}"#);
                spec
            })
            .collect(),
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    store.price(Some(Arc::new(move |reference: &PricingRef| {
        observed.fetch_add(1, Ordering::SeqCst);
        Ok((reference.model.as_str() == Some("priced")).then(|| catalog(2.0)))
    })));
    store.publish();
    let result = {
        demand_support::prepare(
            &store.client(),
            None,
            std::slice::from_ref(&report_input(
                r#"{"group":"model","from":10015,"to":10017,"limit":1}"#,
            )),
        )
        .unwrap();
        service.usage_report_all(&report_input(
            r#"{"group":"model","from":10015,"to":10017,"limit":1}"#,
        ))
    }
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(result.total.logical.get(), 2);
    assert_eq!(result.row_count.get(), 2);
    assert_eq!(result.next_offset.unwrap().get(), 1);
    assert_eq!(result.rows[0].metrics.cost, None);
    assert_eq!(result.rows[0].metrics.cost_provenance, None);
    assert_eq!(
        result.rows[0]
            .speed
            .as_ref()
            .unwrap()
            .first_output_p95_ms
            .unwrap()
            .get(),
        10
    );
    let summary = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap();
    assert_eq!(summary.logical.get(), 10_017);
    assert_eq!(summary.models.unwrap().len(), 2);
    let input = report_input(r#"{"group":"model","limit":1}"#);
    for scoped in [false, true] {
        demand_support::prepare(
            &store.client(),
            scoped.then(|| id("ses_one")).as_ref(),
            std::slice::from_ref(&input),
        )
        .unwrap();
        let report = if scoped {
            service.usage_report(&id("ses_one"), None, &input)
        } else {
            service.usage_report_all(&input)
        }
        .unwrap();
        assert_eq!(report.total.logical.get(), 10_017);
        assert_eq!(report.row_count.get(), 2);
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.next_offset.unwrap().get(), 1);
        assert_eq!(report.rows[0].metrics.cost, None);
        assert_eq!(report.rows[0].metrics.cost_provenance, None);
        assert!((report.total.cost.unwrap().get() - 0.20032).abs() < 1e-12);
        assert_eq!(
            string(&report.encode(), "total.costProvenance"),
            "current_catalog"
        );
    }
}

#[test]
fn unrepresentable_price_identities_never_alias_native_text_projection() {
    let (store, service) = setup();
    let mut row = Spec::new("ses_one", "prq_lossless_price", 1).row();
    row.cost = None;
    row.model = Document::new(json(
        r#"{"providerID":"openai","id":"gpt","profile":"Work\ud800"}"#,
    ))
    .unwrap();
    write_rows(&store.client(), vec![row]);
    store.price(Some(Arc::new(|_| Ok(Some(catalog(2.0))))));
    while !ycoding_store::usage_cells::maintain(&store.client()).unwrap() {}
    while store.analytics().unwrap().maintain().unwrap()
        == ycoding_store::analytics::Maintenance::Pending
    {}
    assert!(store.views.publish().is_ok());
    assert!(service.usage_all().unwrap().cost.is_none());
    assert!(
        service
            .usage_report_all(&report_input(r#"{"group":"model"}"#))
            .ok()
            .is_none_or(
                |report| !ycoding_schema::stringify_json(&report.encode()).contains('\u{FFFD}')
            )
    );
}

#[test]
fn summaries_rank_models_by_cost_and_keep_the_root_default_to_its_own_requests() {
    let (store, service) = setup();
    sessions(&store, vec![("ses_child", Some("ses_one"), 5)]);
    insert(&store, {
        let mut cheap = Spec::new("ses_one", "prq_cheap", 1);
        cheap.model = "cheap";
        cheap.cost = Some(1.0);
        cheap.time = 10;
        let mut dear = Spec::new("ses_one", "prq_dear", 2);
        dear.model = "dear";
        dear.cost = Some(5.0);
        dear.time = 20;
        let mut free = Spec::new("ses_one", "prq_free", 3);
        free.model = "free";
        free.cost = None;
        free.time = 30;
        let mut child = Spec::new("ses_child", "prq_child", 1);
        child.model = "dear";
        child.cost = Some(2.0);
        child.time = 40;
        child.timing = Some(r#"{"firstOutputMs":12,"totalMs":34}"#);
        child.reported = None;
        vec![cheap, dear, free, child]
    });
    let family = selected(&store, &service, "ses_one", Some(Selection::Subtree));
    assert_eq!(string(&family, "scope"), "family");
    assert_eq!(number(&family, "logical"), 4.0);
    assert_eq!(number(&family, "cost"), 8.0);
    assert_eq!(at(&family, "cacheReadReported"), &JsonValue::Bool(false));
    let order = (0..3)
        .map(|index| string(&family, &format!("models.{index}.model.id")))
        .collect::<Vec<_>>();
    assert_eq!(order, ["dear", "cheap", "free"]);
    assert_eq!(number(&family, "models.0.requests"), 2.0);
    assert_eq!(number(&family, "models.0.cost"), 7.0);
    assert!(!has(&family, "models.2.cost"));
    assert_eq!(string(&family, "latestInvalidation"), "first-request");
    assert_eq!(string(&family, "latestNamespace"), "cachekey");
    assert_eq!(
        at(&family, "latestTiming"),
        &json(r#"{"firstOutputMs":12,"totalMs":34}"#)
    );

    let own = selected(&store, &service, "ses_one", None);
    assert_eq!(
        own,
        selected(&store, &service, "ses_one", Some(Selection::Session))
    );
    assert_eq!(string(&own, "scope"), "session");
    assert_eq!(number(&own, "logical"), 3.0);
    assert_eq!(number(&own, "cost"), 6.0);
    assert_eq!(at(&own, "cacheReadReported"), &JsonValue::Bool(true));
    let order = (0..3)
        .map(|index| string(&own, &format!("models.{index}.model.id")))
        .collect::<Vec<_>>();
    assert_eq!(order, ["dear", "cheap", "free"]);
    assert_eq!(number(&own, "models.0.requests"), 1.0);
    assert_eq!(number(&own, "models.0.cost"), 5.0);
    assert!(!has(&own, "latestTiming"));

    let child = selected(&store, &service, "ses_child", None);
    assert_eq!(string(&child, "scope"), "session");
    assert_eq!(number(&child, "logical"), 1.0);
    assert_eq!(number(&child, "cost"), 2.0);
    assert_eq!(
        selected(&store, &service, "ses_child", Some(Selection::Subtree)),
        child
    );
    let empty = selected(&store, &service, "ses_two", None);
    assert_eq!(
        empty,
        json(
            r#"{"scope":"session","logical":0,"physical":0,"helpers":0,"continued":0,"fallback":0,"costCoverage":{"pricedRequests":0,"unpricedRequests":0},"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}"#
        )
    );
    let backend = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap()
    .encode();
    assert_eq!(string(&backend, "scope"), "backend");
}

#[test]
fn nested_session_scopes_count_each_physical_request_once_and_keep_profiles_distinct() {
    let (store, service) = setup();
    sessions(
        &store,
        vec![
            ("ses_child", Some("ses_one"), 5),
            ("ses_grand", Some("ses_child"), 6),
            ("ses_sibling", Some("ses_one"), 7),
        ],
    );
    insert(&store, {
        let mut work = Spec::new("ses_one", "prq_root_work", 1);
        work.profile = Some("work");
        work.attempts = 2;
        work.continuation = "continued";
        work.cost = Some(1.0);
        work.time = 10;
        let mut personal = Spec::new("ses_one", "prq_root_personal", 2);
        personal.profile = Some("personal");
        personal.continuation = "fallback";
        personal.cost = Some(2.0);
        personal.time = 20;
        let mut child = Spec::new("ses_child", "prq_child", 1);
        child.profile = Some("work");
        child.attempts = 3;
        child.cost = Some(4.0);
        child.time = 30;
        let mut grand = Spec::new("ses_grand", "prq_grand", 1);
        grand.profile = Some("work");
        grand.cost = None;
        grand.time = 40;
        let mut sibling = Spec::new("ses_sibling", "prq_sibling", 1);
        sibling.cost = Some(8.0);
        sibling.time = 50;
        vec![work, personal, child, grand, sibling]
    });

    let own = selected(&store, &service, "ses_one", None);
    assert_eq!(string(&own, "scope"), "session");
    assert_eq!(
        [
            number(&own, "logical"),
            number(&own, "physical"),
            number(&own, "continued"),
            number(&own, "fallback"),
            number(&own, "cost"),
        ],
        [2.0, 3.0, 1.0, 1.0, 3.0]
    );
    let profiles = (0..2)
        .map(|index| string(&own, &format!("models.{index}.model.profile")))
        .collect::<Vec<_>>();
    assert_eq!(profiles, ["personal", "work"]);

    let family = selected(&store, &service, "ses_one", Some(Selection::Subtree));
    assert_eq!(string(&family, "scope"), "family");
    assert_eq!(
        [
            number(&family, "logical"),
            number(&family, "physical"),
            number(&family, "cost"),
            number(&family, "tokens.input"),
        ],
        [5.0, 8.0, 15.0, 50.0]
    );
    let work = (0..3)
        .map(|index| at(&family, &format!("models.{index}")))
        .find(|model| has(model, "model.profile") && string(model, "model.profile") == "work")
        .unwrap();
    assert_eq!(number(work, "requests"), 3.0);
    assert_eq!(number(work, "cost"), 5.0);

    let child = selected(&store, &service, "ses_child", None);
    assert_eq!(string(&child, "scope"), "session");
    assert_eq!(
        [
            number(&child, "logical"),
            number(&child, "physical"),
            number(&child, "cost")
        ],
        [1.0, 3.0, 4.0]
    );
    let subtree = selected(&store, &service, "ses_child", Some(Selection::Subtree));
    assert_eq!(string(&subtree, "scope"), "subtree");
    assert_eq!(
        [
            number(&subtree, "logical"),
            number(&subtree, "physical"),
            number(&subtree, "cost")
        ],
        [2.0, 4.0, 4.0]
    );
    assert_eq!(number(&subtree, "models.0.requests"), 2.0);
    let leaf = selected(&store, &service, "ses_grand", Some(Selection::Subtree));
    assert_eq!(string(&leaf, "scope"), "session");
    assert_eq!(number(&leaf, "logical"), 1.0);
    assert!(!has(&leaf, "cost"));
    assert!(!has(&leaf, "models.0.cost"));

    let models = selected_report(&store, &service, "ses_one", None, r#"{"group":"model"}"#);
    assert_eq!(string(&models, "scope"), "session");
    assert_eq!(number(&models, "total.logical"), 2.0);
    let labels = (0..2)
        .map(|index| string(&models, &format!("rows.{index}.label")))
        .collect::<Vec<_>>();
    assert_eq!(labels, ["openai/gpt · personal", "openai/gpt · work"]);
    assert_ne!(string(&models, "rows.0.key"), string(&models, "rows.1.key"));
    let encoded = ycoding_schema::stringify_json(&models);
    assert!(!encoded.contains("prq_") && !encoded.contains("cachekey"));

    let tasks = selected_report(&store, &service, "ses_one", None, r#"{"group":"task"}"#);
    assert_eq!(string(&tasks, "scope"), "family");
    assert_eq!(number(&tasks, "total.logical"), 5.0);
    let own_tasks = selected_report(
        &store,
        &service,
        "ses_one",
        Some(Selection::Session),
        r#"{"group":"task"}"#,
    );
    assert_eq!(string(&own_tasks, "scope"), "session");
    assert_eq!(number(&own_tasks, "total.logical"), 2.0);
    let prompts = selected_report(&store, &service, "ses_child", None, r#"{"group":"prompt"}"#);
    assert_eq!(string(&prompts, "scope"), "subtree");
    assert_eq!(number(&prompts, "total.logical"), 2.0);
    let backend = {
        let input = report_input(r#"{"group":"model"}"#);
        demand_support::prepare(&store.client(), None, std::slice::from_ref(&input)).unwrap();
        service.usage_report_all(&input)
    }
    .unwrap()
    .encode();
    assert_eq!(string(&backend, "scope"), "backend");
    assert_eq!(number(&backend, "total.logical"), 5.0);
}

#[test]
fn a_missing_session_is_not_found_and_invalid_inputs_do_not_decode() {
    let (_store, service) = setup();
    assert!(matches!(
        service.usage(&id("ses_missing"), None),
        Err(Error::Domain {
            kind: "not_found",
            ..
        })
    ));
    assert!(matches!(
        service.usage_report(
            &id("ses_missing"),
            None,
            &report_input(r#"{"group":"day"}"#),
        ),
        Err(Error::Domain {
            kind: "not_found",
            ..
        })
    ));
    let rejected: Result<provider_request::ReportInput, DecodeError> =
        provider_request::ReportInput::decode(&json(r#"{"group":"day","from":5,"to":5}"#));
    assert!(rejected.is_err());
}

fn unprepared<T>(result: Result<T, Error>) -> bool {
    matches!(
        result,
        Err(Error::Domain {
            kind: "Usage.PreparedUnavailable",
            ..
        })
    )
}

fn queue_counter(store: &ReportStore) -> Arc<AtomicUsize> {
    use ycoding_store::analytics::PresentationChange;

    let queued = Arc::new(AtomicUsize::new(0));
    let observed = queued.clone();
    store
        .client()
        .analytics()
        .unwrap()
        .observe_presentations(move |change| {
            if matches!(change, PresentationChange::Queued) {
                observed.fetch_add(1, Ordering::SeqCst);
            }
        })
        .detach();
    queued
}

#[test]
fn ordinary_reads_never_schedule_preparation_and_publication_refreshes_requested_views() {
    use ycoding_store::analytics::Maintenance;

    let (store, service) = setup();
    insert(&store, vec![Spec::new("ses_one", "prq_first", 1)]);
    let client = store.client();
    let handle = client.analytics().unwrap();
    let queued = queue_counter(&store);
    let session = id("ses_one");
    let input = report_input(r#"{"group":"model"}"#);

    for _ in 0..3 {
        assert_eq!(service.usage(&session, None).unwrap().logical.get(), 1);
        assert!(unprepared(service.usage_report(&session, None, &input)));
        assert!(unprepared(service.usage_report_all(&input)));
    }
    handle.prepare_presentations().unwrap();
    assert_eq!(service.usage(&session, None).unwrap().logical.get(), 1);
    assert!(unprepared(service.usage_report(&session, None, &input)));
    assert_eq!(queued.load(Ordering::SeqCst), 0);

    service.request_usage(Some(&session), None, None).unwrap();
    service.request_usage(None, None, None).unwrap();
    assert_eq!(queued.load(Ordering::SeqCst), 0);
    service
        .request_usage(Some(&session), None, Some(&input))
        .unwrap();
    assert_eq!(queued.load(Ordering::SeqCst), 1);
    handle.prepare_presentations().unwrap();
    assert_eq!(service.usage(&session, None).unwrap().logical.get(), 1);
    let first = service.usage_report(&session, None, &input).unwrap();
    assert_eq!(first.total.logical.get(), 1);

    write_rows(&client, vec![Spec::new("ses_one", "prq_second", 2).row()]);
    while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
    while ycoding_store::usage_cells::consume(&client)
        .unwrap()
        .position
        .behind()
        > 0
    {}
    while handle.maintain().unwrap() == Maintenance::Pending {}
    assert!(store.views.publish().unwrap());
    let published = queued.load(Ordering::SeqCst);
    assert!(published > 1, "publication queues the requested views");

    for _ in 0..3 {
        assert_eq!(
            service.usage(&session, None).unwrap().logical.get(),
            2,
            "own-Session totals are incremental and need no presentation refresh"
        );
        assert_eq!(
            service
                .usage_report(&session, None, &input)
                .unwrap()
                .total
                .logical
                .get(),
            1
        );
    }
    assert_eq!(queued.load(Ordering::SeqCst), published);

    handle.prepare_presentations().unwrap();
    assert_eq!(service.usage(&session, None).unwrap().logical.get(), 2);
    assert_eq!(
        service
            .usage_report(&session, None, &input)
            .unwrap()
            .total
            .logical
            .get(),
        2
    );
    assert_eq!(queued.load(Ordering::SeqCst), published);
}

#[test]
fn the_first_session_usage_read_after_publication_needs_no_preparation_request() {
    use ycoding_core::session::usage_read::prepared_or_request;

    let (store, service) = setup();
    insert(&store, vec![Spec::new("ses_one", "prq_first", 1)]);
    let queued = queue_counter(&store);
    let session = id("ses_one");

    let summary = prepared_or_request(&service, Some(&session), None, None, || {
        service.usage(&session, None)
    })
    .unwrap()
    .unwrap();
    assert_eq!(summary.logical.get(), 1);
    assert_eq!(queued.load(Ordering::SeqCst), 0);
    assert_eq!(
        service.usage(&id("ses_two"), None).unwrap().logical.get(),
        0
    );
    assert_eq!(queued.load(Ordering::SeqCst), 0);
}

#[test]
fn own_session_summaries_serve_every_session_regardless_of_recency() {
    use ycoding_core::session::usage_read::prepared_or_request;

    const NAMES: [&str; 10] = [
        "ses_r00", "ses_r01", "ses_r02", "ses_r03", "ses_r04", "ses_r05", "ses_r06", "ses_r07",
        "ses_r08", "ses_r09",
    ];
    let (store, service) = setup();
    sessions(
        &store,
        NAMES
            .iter()
            .map(|name| (*name, None, 1))
            .collect::<Vec<_>>(),
    );
    insert(
        &store,
        NAMES
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let mut spec = Spec::new(name, &format!("prq_recent_{index}"), 1);
                spec.time = 100 + index as i64;
                spec
            })
            .collect(),
    );
    let queued = queue_counter(&store);

    for name in NAMES {
        let session = id(name);
        let summary = prepared_or_request(&service, Some(&session), None, None, || {
            service.usage(&session, None)
        })
        .unwrap()
        .unwrap();
        assert_eq!(summary.logical.get(), 1, "{name}");
    }
    assert_eq!(queued.load(Ordering::SeqCst), 0);
}

#[test]
fn a_childless_subtree_read_reuses_the_prepared_own_session_summary() {
    use ycoding_core::session::usage_read::prepared_or_request;

    let (store, service) = setup();
    insert(&store, vec![Spec::new("ses_one", "prq_first", 1)]);
    let queued = queue_counter(&store);
    let session = id("ses_one");

    let own = service.usage(&session, None).unwrap().encode();
    let subtree = prepared_or_request(
        &service,
        Some(&session),
        Some(Selection::Subtree),
        None,
        || service.usage(&session, Some(Selection::Subtree)),
    )
    .unwrap()
    .unwrap()
    .encode();
    assert_eq!(own, subtree);
    assert_eq!(string(&subtree, "scope"), "session");
    assert_eq!(queued.load(Ordering::SeqCst), 0);
}

#[test]
fn a_root_with_descendants_keeps_own_totals_by_default_and_prepares_family_totals_on_request() {
    use ycoding_core::session::usage_read::prepared_or_request;

    let (store, service) = setup();
    sessions(&store, vec![("ses_child", Some("ses_one"), 5)]);
    insert(
        &store,
        vec![
            Spec::new("ses_one", "prq_root", 1),
            Spec::new("ses_child", "prq_child", 1),
        ],
    );
    let queued = queue_counter(&store);
    let root = id("ses_one");

    let own = service.usage(&root, None).unwrap().encode();
    assert_eq!(string(&own, "scope"), "session");
    assert_eq!(number(&own, "logical"), 1.0);
    assert_eq!(queued.load(Ordering::SeqCst), 0);

    let family = prepared_or_request(
        &service,
        Some(&root),
        Some(Selection::Subtree),
        None,
        || service.usage(&root, Some(Selection::Subtree)),
    )
    .unwrap();
    assert!(family.is_err());
    assert_eq!(queued.load(Ordering::SeqCst), 1);
    store
        .client()
        .analytics()
        .unwrap()
        .prepare_presentations()
        .unwrap();
    let family = service
        .usage(&root, Some(Selection::Subtree))
        .unwrap()
        .encode();
    assert_eq!(string(&family, "scope"), "family");
    assert_eq!(number(&family, "logical"), 2.0);
    assert_eq!(number(&family, "tokens.input"), 20.0);
    assert_eq!(
        service.usage(&root, None).unwrap().encode(),
        own,
        "the own summary never absorbs descendants"
    );
}

fn recorded(
    session: &str,
    event: &str,
    request_id: &str,
    number: i64,
    cost: f64,
    time: i64,
) -> ycoding_store::session::NewEvent {
    ycoding_store::session::NewEvent {
        id: event.into(),
        aggregate_id: session.into(),
        type_: "session.provider.request.recorded.1".into(),
        created: time,
        data: json(&format!(
            r#"{{"sessionID":"{session}","id":"{request_id}","source":"step","agent":"build","model":{{"providerID":"openai","id":"gpt"}},"routeID":"test","promptCacheKey":"{}","systemDigest":"{}","toolDigest":"{}","request":{number},"attempts":1,"invalidation":"first-request","continuation":"full","cacheReadReported":true,"cost":{cost},"tokens":{{"input":10,"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}},"time":{time}}}"#,
            "a".repeat(64),
            "b".repeat(64),
            "c".repeat(64)
        )),
    }
}

fn delete_ledger_row(store: &ReportStore, request_id: &'static str) {
    store
        .submit(move |tx| {
            RequestTable::delete(
                tx,
                &ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&request_id.into())]),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    store.analytics().unwrap().purge().unwrap();
    store.publish();
}

struct Epoch;
impl Clock for Epoch {
    fn now(&self) -> i64 {
        0
    }
    fn sleep(&self, _: u64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(std::future::pending())
    }
}

async fn settle_purge(store: &ReportStore) {
    let roots = Roots::development(
        &std::env::temp_dir().join(format!("ycoding-usage-read-settle-{}", std::process::id())),
    )
    .unwrap();
    Cleanups::new(
        store.client(),
        Arc::new(tool_output_store::Store::new(&roots)),
        Arc::new(Epoch),
        Arc::new(Vec::new),
        Arc::new(Settings::default),
    )
    .usage()
    .await
    .unwrap();
    store.publish();
}

#[compio::test]
async fn backend_reads_keep_recorded_requests_after_session_removal_while_session_reads_use_the_ledger()
 {
    let (store, service) = setup();
    service
        .publish(recorded(
            "ses_one",
            "evt_fact_one",
            "prq_fact_one",
            1,
            1.0,
            100,
        ))
        .await
        .unwrap();
    service
        .publish(recorded(
            "ses_two",
            "evt_fact_two",
            "prq_fact_two",
            1,
            2.0,
            200,
        ))
        .await
        .unwrap();
    store.publish();
    let all = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap();
    assert_eq!(all.logical.get(), 2);
    assert_eq!(all.cost.unwrap().get(), 3.0);

    service.remove(&id("ses_one")).await.unwrap();
    let pending = service
        .usage_report_all(&report_input(r#"{"group":"model"}"#))
        .err()
        .unwrap();
    assert!(
        match &pending {
            Error::Domain {
                kind: "Usage.PreparedUnavailable",
                ..
            } => true,
            Error::Record(error) => matches!(
                error.downcast_ref::<ycoding_store::analytics::Error>(),
                Some(ycoding_store::analytics::Error::Privacy)
            ),
            _ => false,
        },
        "{pending:?}"
    );
    settle_purge(&store).await;

    let all = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap();
    assert_eq!(all.logical.get(), 2);
    assert_eq!(all.cost.unwrap().get(), 3.0);
    let by_session = {
        demand_support::prepare(
            &store.client(),
            None,
            std::slice::from_ref(&report_input(
                r#"{"group":"session","sort":"cost","order":"desc"}"#,
            )),
        )
        .unwrap();
        service.usage_report_all(&report_input(
            r#"{"group":"session","sort":"cost","order":"desc"}"#,
        ))
    }
    .unwrap()
    .encode();
    assert_eq!(number(&by_session, "total.logical"), 2.0);
    assert_eq!(number(&by_session, "rowCount"), 2.0);
    assert_eq!(keys(&by_session), ["ses_two", "ses_one"]);
    assert_eq!(string(&by_session, "rows.0.label"), "Test");
    assert_eq!(
        string(&by_session, "rows.1.label"),
        "Session ses_one · title unreported"
    );

    let two = {
        demand_support::prepare(&store.client(), Some(&id("ses_two")), &[]).unwrap();
        service.usage(&id("ses_two"), None)
    }
    .unwrap();
    assert_eq!(two.logical.get(), 1);
    assert_eq!(two.cost.unwrap().get(), 2.0);
    delete_ledger_row(&store, "prq_fact_two");
    assert_eq!(
        {
            demand_support::prepare(&store.client(), Some(&id("ses_two")), &[]).unwrap();
            service.usage(&id("ses_two"), None)
        }
        .unwrap()
        .logical
        .get(),
        0
    );
    let session_report = report(&store, &service, "ses_two", r#"{"group":"model"}"#);
    assert_eq!(number(&session_report, "total.logical"), 0.0);
    let all = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap();
    assert_eq!(all.logical.get(), 2);
    assert_eq!(all.cost.unwrap().get(), 3.0);
    let by_model = {
        demand_support::prepare(
            &store.client(),
            None,
            std::slice::from_ref(&report_input(r#"{"group":"model"}"#)),
        )
        .unwrap();
        service.usage_report_all(&report_input(r#"{"group":"model"}"#))
    }
    .unwrap()
    .encode();
    assert_eq!(number(&by_model, "total.logical"), 2.0);
}

#[compio::test]
async fn a_repeated_request_id_never_rewrites_the_retained_request() {
    let (store, service) = setup();
    let first = service
        .publish(recorded("ses_one", "evt_dup_one", "prq_dup", 1, 1.0, 100))
        .await
        .unwrap();
    service
        .publish(recorded("ses_one", "evt_dup_new", "prq_dup", 1, 9.0, 300))
        .await
        .unwrap();
    store.publish();
    let all = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap();
    assert_eq!((all.logical.get(), all.cost.unwrap().get()), (1, 1.0));
    let one = {
        demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
        service.usage(&id("ses_one"), None)
    }
    .unwrap();
    assert_eq!((one.logical.get(), one.cost.unwrap().get()), (1, 1.0));
    store
        .submit(move |tx| ycoding_core::session::projector::fold(tx, &first))
        .unwrap()
        .wait()
        .unwrap();
    store.publish();
    let all = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap();
    assert_eq!((all.logical.get(), all.cost.unwrap().get()), (1, 1.0));
    let one = {
        demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
        service.usage(&id("ses_one"), None)
    }
    .unwrap();
    assert_eq!((one.logical.get(), one.cost.unwrap().get()), (1, 1.0));

    delete_ledger_row(&store, "prq_dup");
    service
        .publish(recorded("ses_one", "evt_dup_two", "prq_dup", 1, 9.0, 300))
        .await
        .unwrap();

    store.publish();
    let all = {
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        service.usage_all()
    }
    .unwrap();
    assert_eq!((all.logical.get(), all.cost.unwrap().get()), (1, 1.0));
    let one = {
        demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
        service.usage(&id("ses_one"), None)
    }
    .unwrap();
    assert_eq!((one.logical.get(), one.cost.unwrap().get()), (1, 9.0));
}

#[test]
fn a_model_group_counts_every_row_for_either_raw_model_key_order() {
    let (store, service) = setup();
    let first = Document::new(parse_json(r#"{"providerID":"p","id":"m"}"#).unwrap()).unwrap();
    let second = Document::new(parse_json(r#"{"id":"m","providerID":"p"}"#).unwrap()).unwrap();
    insert_rows(
        &store,
        (0..=10_050_i64)
            .map(|value| {
                let mut spec = Spec::new("ses_one", &format!("prq_{value:07}"), value + 1);
                spec.time = value;
                spec.timing = Some(
                    r#"{"firstOutputMs":3,"totalMs":3,"generatedTokens":3,"generationDurationNs":1000000000}"#,
                );
                let mut row = spec.row();
                row.model = if value == 10_050 {
                    second.clone()
                } else {
                    first.clone()
                };
                row
            })
            .collect(),
    );
    let scoped = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    let global = {
        demand_support::prepare(
            &store.client(),
            None,
            std::slice::from_ref(&report_input(r#"{"group":"model"}"#)),
        )
        .unwrap();
        service.usage_report_all(&report_input(r#"{"group":"model"}"#))
    }
    .unwrap()
    .encode();
    for report in [&scoped, &global] {
        assert_eq!(keys(report), ["p/m"]);
        assert_eq!(number(report, "rows.0.logical"), 10_051.0);
        assert_eq!(number(report, "rows.0.speed.samples"), 10_051.0);
        assert_eq!(number(report, "rows.0.speed.generationSamples"), 10_051.0);
    }
}

#[test]
fn speed_percentiles_treat_integer_and_real_spellings_of_one_number_as_equal() {
    let (store, service) = setup();
    let timings = ["5", "5.0", "5", "5.0", "9", "9.0"]
        .iter()
        .map(|value| {
            &*Box::leak(
                format!(
                    r#"{{"firstOutputMs":{value},"totalMs":{value},"generatedTokens":{value},"generationDurationNs":1000000000}}"#
                )
                .into_boxed_str(),
            )
        })
        .collect::<Vec<&'static str>>();
    insert(
        &store,
        timings
            .into_iter()
            .enumerate()
            .map(|(index, timing)| {
                let mut spec = Spec::new(
                    "ses_one",
                    &format!("prq_spelling_{index}"),
                    index as i64 + 1,
                );
                spec.timing = Some(timing);
                spec
            })
            .collect(),
    );
    let report = report(&store, &service, "ses_one", r#"{"group":"agent"}"#);
    assert_eq!(number(&report, "rows.0.speed.samples"), 6.0);
    for (path, expected) in [
        ("firstOutputP50Ms", 5.0),
        ("firstOutputP95Ms", 9.0),
        ("totalP50Ms", 5.0),
        ("totalP95Ms", 9.0),
        ("generationP50TokensPerSecond", 5.0),
        ("generationP90TokensPerSecond", 9.0),
    ] {
        assert_eq!(number(&report, &format!("rows.0.speed.{path}")), expected);
    }
}

#[test]
fn generation_samples_accept_observed_durations_of_one_second_and_reject_invalid_inputs() {
    for invalid in [
        r#"{"firstOutputMs":1,"totalMs":1,"generatedTokens":4.5,"generationDurationNs":1000000000}"#,
        r#"{"firstOutputMs":1,"totalMs":1,"generatedTokens":4,"generationDurationNs":-1}"#,
    ] {
        assert!(
            Document::<provider_request::Timing>::new(parse_json(invalid).unwrap()).is_err(),
            "{invalid}"
        );
    }
    let (store, service) = setup();
    let timings = [
        r#"{"firstOutputMs":1,"totalMs":1,"generatedTokens":4,"observedGenerationDurationNs":2000000000}"#,
        r#"{"firstOutputMs":1,"totalMs":1,"generatedTokens":4,"observedGenerationDurationNs":999999999}"#,
        r#"{"firstOutputMs":1,"totalMs":1,"generatedTokens":8,"generationDurationNs":1000000000}"#,
        r#"{"firstOutputMs":1,"totalMs":1,"generatedTokens":100,"generationDurationNs":500000000,"observedGenerationDurationNs":2000000000}"#,
        r#"{"firstOutputMs":1,"totalMs":1,"generatedTokens":1000,"generationDurationNs":500000000}"#,
    ];
    insert(
        &store,
        timings
            .iter()
            .enumerate()
            .map(|(index, timing)| {
                let mut spec = Spec::new(
                    "ses_one",
                    &format!("prq_validity_{index}"),
                    index as i64 + 1,
                );
                spec.timing = Some(*timing);
                spec
            })
            .collect(),
    );
    let report = report(&store, &service, "ses_one", r#"{"group":"agent"}"#);
    for (path, expected) in [
        ("samples", 5.0),
        ("generationSamples", 3.0),
        ("providerTimedSamples", 1.0),
        ("observedSamples", 2.0),
        ("generationP50TokensPerSecond", 8.0),
        ("generationP90TokensPerSecond", 50.0),
        ("meanTokensPerSecond", 20.0),
        ("outputTokensPerSecond", 22.4),
    ] {
        assert_eq!(
            number(&report, &format!("rows.0.speed.{path}")),
            expected,
            "{path}"
        );
    }
}

fn cache_row(number: i64, input: i64, read: i64, write: i64, reported: i64) -> Request {
    let mut row = Spec::new("ses_one", &format!("prq_cache_{number}"), number).row();
    row.cache_read_reported = Some(reported);
    row.cache_write_reported = Some(reported);
    row.tokens = Document::new(json(&format!(
        r#"{{"input":{input},"output":5,"reasoning":0,"cache":{{"read":{read},"write":{write}}}}}"#
    )))
    .unwrap();
    row
}

#[test]
fn a_total_counts_cache_reported_input_only_from_requests_that_reported_reads() {
    for (rows, input, read, write) in [
        (
            vec![cache_row(1, 600, 700, 100, 1), cache_row(2, 1000, 0, 0, 0)],
            Some(1400.0),
            false,
            false,
        ),
        (vec![cache_row(1, 1000, 0, 0, 0)], None, false, false),
        (vec![cache_row(1, 1000, 0, 0, 1)], Some(1000.0), true, true),
        (
            vec![cache_row(
                1,
                -9_007_199_254_740_994,
                1,
                9_007_199_254_740_992,
                1,
            )],
            Some(-1.0),
            true,
            true,
        ),
    ] {
        let (store, service) = setup();
        insert_rows(&store, rows);
        demand_support::prepare(&store.client(), None, &[]).unwrap();
        let total = service.usage_all().unwrap();
        assert_eq!(total.cache_reported_input.map(|value| value.get()), input);
        assert_eq!(total.cache_read_reported, Some(read));
        assert_eq!(total.cache_write_reported, Some(write));
        let model = &total.models.as_ref().unwrap()[0];
        assert_eq!(model.cache_reported_input.map(|value| value.get()), input);
    }
}

#[test]
fn cache_reads_only_get_a_denominator_for_the_same_population_across_scopes() {
    for (uncounted, reported, usage, denominator) in [
        (0, Some(0), Some(1), Some(100.)),
        (0, Some(1), Some(1), Some(200.)),
        (0, None, None, None),
        (20, Some(0), Some(1), None),
        (80, Some(0), Some(0), None),
        (20, None, None, None),
        (20, Some(1), Some(0), None),
        (20, Some(1), Some(1), Some(220.)),
    ] {
        let (store, service) = setup();
        let first = cache_row(1, 60, 40, 0, 1);
        let mut other = cache_row(2, 100, uncounted, 0, 0);
        other.cache_read_reported = reported;
        other.cache_write_reported = Some(1);
        other.usage_reported = usage;
        other.cost = None;
        other.attempts = 2;
        insert_rows(&store, vec![first, other]);
        let input = report_input(r#"{"group":"model"}"#);
        let session = id("ses_one");
        for scope in [None, Some(&session)] {
            demand_support::prepare(&store.client(), scope, std::slice::from_ref(&input)).unwrap();
            let (summary, report) = match scope {
                None => (
                    service.usage_all().unwrap(),
                    service.usage_report_all(&input).unwrap(),
                ),
                Some(id) => (
                    service.usage(id, None).unwrap(),
                    service.usage_report(id, None, &input).unwrap(),
                ),
            };
            let summary = summary.encode();
            let report = report.encode();
            for metrics in [
                &summary,
                at(&summary, "models.0"),
                at(&report, "total"),
                at(&report, "rows.0"),
            ] {
                assert_eq!(number(metrics, "tokens.cache.read"), 40. + uncounted as f64);
                assert_eq!(
                    at(metrics, "cacheReadReported"),
                    &JsonValue::Bool(reported == Some(1))
                );
                assert_eq!(at(metrics, "cacheWriteReported"), &JsonValue::Bool(true));
                assert_eq!(
                    has(metrics, "cacheReportedInput")
                        .then(|| number(metrics, "cacheReportedInput")),
                    denominator,
                    "read {uncounted}, reported {reported:?}, usage {usage:?}, {metrics:?}"
                );
                assert_eq!(number(metrics, "cost"), 1.);
            }
            for metrics in [&summary, at(&report, "total"), at(&report, "rows.0")] {
                assert_eq!(number(metrics, "costCoverage.pricedRequests"), 1.);
                assert_eq!(number(metrics, "costCoverage.unpricedRequests"), 1.);
            }
            assert_eq!(
                number(&report, "total.usageReportedRequests"),
                if usage == Some(1) { 2. } else { 1. }
            );
        }
    }
}

#[test]
fn cache_only_partial_attempt_keeps_read_subtotal_and_true_write_zero_without_an_input_ratio() {
    let (store, service) = setup();
    let mut row = cache_row(1, 0, 12, 0, 0);
    row.usage_reported = Some(0);
    row.cost = None;
    row.cache_write_reported = Some(1);
    row.attempts = 2;
    insert_rows(&store, vec![row]);
    let report = report(&store, &service, "ses_one", r#"{"group":"model"}"#);
    for metrics in [at(&report, "total"), at(&report, "rows.0")] {
        assert_eq!(number(metrics, "usageReportedRequests"), 0.);
        assert_eq!(number(metrics, "tokens.cache.read"), 12.);
        assert_eq!(number(metrics, "tokens.cache.write"), 0.);
        assert_eq!(at(metrics, "cacheReadReported"), &JsonValue::Bool(false));
        assert_eq!(at(metrics, "cacheWriteReported"), &JsonValue::Bool(true));
        assert!(!has(metrics, "cacheReportedInput"));
        assert!(!has(metrics, "cost"));
    }
}

#[test]
fn usage_stays_readable_while_a_session_keeps_writing_and_then_refreshes() {
    let (store, service) = setup();
    insert(&store, vec![Spec::new("ses_one", "prq_first", 1)]);
    assert!(store.views.refresh_in().unwrap().is_none());

    let mut settled = Spec::new("ses_one", "prq_first", 1);
    settled.cost = Some(2.0);
    store
        .client()
        .submit(move |tx| RequestTable::put(tx, &settled.row()))
        .unwrap()
        .wait()
        .unwrap();
    write_rows(
        &store.client(),
        vec![Spec::new("ses_one", "prq_second", 2).row()],
    );
    while !ycoding_store::usage_cells::maintain(&store.client()).unwrap() {}
    while ycoding_store::usage_cells::consume(&store.client())
        .unwrap()
        .position
        .behind()
        > 0
    {}

    let handle = store.client().analytics().unwrap();
    assert!(handle.usage_data().unwrap().is_some());
    assert!(handle.usage_outdated().unwrap());

    store.publish();
    assert!(store.views.refresh_in().unwrap().is_none());
    demand_support::prepare(&store.client(), Some(&id("ses_one")), &[]).unwrap();
    let summary = service.usage(&id("ses_one"), None).unwrap().encode();
    assert_eq!(number(&summary, "logical"), 2.0);
}

fn restarted(
    pricing: Option<ycoding_core::usage_view::PricingReader>,
    client: ycoding_store::Client,
) -> ycoding_core::usage_view::Service {
    ycoding_core::usage_view::Service::new(Service::new(client), pricing)
}

fn published_before_a_stop(
    name: &str,
    price: Option<f64>,
    stopped: bool,
) -> (ReportStore, Service, std::path::PathBuf) {
    let directory = std::env::temp_dir().join(format!("ycoding-{name}-{}", std::process::id()));
    let (fixture, service) = setup();
    let ReportStore {
        _reports,
        store,
        views,
        pricing,
    } = fixture;
    drop(_reports);
    let kept = ReportStore {
        _reports: start_in(store.client(), directory.clone()),
        store,
        views,
        pricing,
    };
    if let Some(price) = price {
        unpriced(&kept);
        kept.price(Some(Arc::new(move |_| Ok(Some(catalog(price))))));
        kept.publish();
    } else {
        insert(&kept, vec![Spec::new("ses_one", "prq_kept", 1)]);
    }
    let input = report_input(r#"{"group":"model"}"#);
    demand_support::prepare(
        &kept.client(),
        Some(&id("ses_one")),
        std::slice::from_ref(&input),
    )
    .unwrap();
    if stopped {
        kept.views.retain().unwrap();
    }
    (kept, service, directory)
}

#[test]
fn a_restarted_runtime_serves_the_last_published_figures_until_it_publishes_again() {
    let (kept, service, directory) = published_before_a_stop("retained", None, true);
    let summary = service.usage_all().unwrap();
    assert_eq!(summary.cache_write_reported, Some(false));
    assert_eq!(
        summary.cache_reported_input.map(|value| value.get()),
        Some(10.0)
    );
    let input = report_input(r#"{"group":"model"}"#);
    let before = service
        .usage_report(&id("ses_one"), None, &input)
        .unwrap()
        .encode();
    let ReportStore {
        _reports,
        store,
        views,
        ..
    } = kept;
    drop(_reports);
    let _reports = start_in(store.client(), directory.clone());
    assert!(service.usage_report(&id("ses_one"), None, &input).is_err());

    let next = restarted(None, store.client());
    next.restore().unwrap();
    assert_eq!(service.usage_all().unwrap(), summary);
    let after = service
        .usage_report(&id("ses_one"), None, &input)
        .unwrap()
        .encode();
    assert_eq!(after, before);
    assert_eq!(
        service.usage(&id("ses_one"), None).unwrap().logical.get(),
        1
    );

    write_rows(
        &store.client(),
        vec![Spec::new("ses_one", "prq_after", 2).row()],
    );
    prepared_support::publish(&store.client(), &views);
    demand_support::prepare(
        &store.client(),
        Some(&id("ses_one")),
        std::slice::from_ref(&input),
    )
    .unwrap();
    let replaced = service.usage_report(&id("ses_one"), None, &input).unwrap();
    assert_eq!(replaced.total.logical.get(), 2);
    discard(&directory);
}

fn start_in(
    client: ycoding_core::ycoding_store::Client,
    directory: std::path::PathBuf,
) -> report_support::Reports {
    report_support::run(
        client,
        ycoding_core::ycoding_store::analytics::reports::SOURCES,
        true,
        Some(directory),
    )
}

fn discard(directory: &std::path::Path) {
    let _ = std::fs::remove_dir_all(directory);
    let _ = std::fs::remove_file(format!("{}.retained.json", directory.display()));
}

fn next_runtime(
    store: &ycoding_store::Store,
    directory: std::path::PathBuf,
) -> (report_support::Reports, ycoding_core::usage_view::Service) {
    let reports = start_in(store.client(), directory);
    let views = restarted(None, store.client());
    views.restore().unwrap();
    (reports, views)
}

#[test]
fn figures_published_before_a_kill_are_served_after_the_next_start() {
    let (kept, service, directory) = published_before_a_stop("killed", None, false);
    let input = report_input(r#"{"group":"model"}"#);
    let before = service
        .usage_report(&id("ses_one"), None, &input)
        .unwrap()
        .encode();
    let ReportStore {
        _reports, store, ..
    } = kept;
    drop(_reports);
    let _next = next_runtime(&store, directory.clone());
    assert_eq!(
        service
            .usage_report(&id("ses_one"), None, &input)
            .unwrap()
            .encode(),
        before
    );
    discard(&directory);
}

#[test]
fn a_damaged_or_half_written_file_is_ignored() {
    for (name, damage) in [("torn", 0), ("garbled", 1)] {
        let (kept, service, directory) = published_before_a_stop(name, None, true);
        let ReportStore {
            _reports, store, ..
        } = kept;
        drop(_reports);
        let file = std::path::PathBuf::from(format!("{}.retained.json", directory.display()));
        let mut bytes = std::fs::read(&file).unwrap();
        if damage == 0 {
            bytes.truncate(bytes.len() / 2);
        } else {
            let last = bytes.len() - 8;
            bytes[last] ^= 0x80;
        }
        std::fs::write(&file, bytes).unwrap();
        let _next = next_runtime(&store, directory.clone());
        let input = report_input(r#"{"group":"model"}"#);
        assert!(service.usage_report(&id("ses_one"), None, &input).is_err());
        discard(&directory);
    }
}

#[test]
fn a_first_start_after_an_earlier_version_says_usage_is_rebuilt_after_the_update() {
    let directory = std::env::temp_dir().join(format!("ycoding-updated-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(
        &directory,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let (fixture, _service) = setup();
    let ReportStore {
        _reports, store, ..
    } = fixture;
    drop(_reports);
    let _next = start_in(store.client(), directory.clone());
    let notice = restarted(None, store.client()).rebuilding_notice().unwrap();
    assert_eq!(
        notice.as_str(),
        Some("Usage is being rebuilt after the update. Nothing was lost.")
    );
    discard(&directory);
}

#[test]
fn a_store_that_never_published_says_usage_is_rebuilt_without_naming_an_update() {
    let directory = std::env::temp_dir().join(format!("ycoding-fresh-{}", std::process::id()));
    let (fixture, _service) = setup();
    let ReportStore {
        _reports, store, ..
    } = fixture;
    drop(_reports);
    let _next = start_in(store.client(), directory.clone());
    let notice = restarted(None, store.client()).rebuilding_notice().unwrap();
    assert_eq!(
        notice.as_str(),
        Some("Usage is being rebuilt. Nothing was lost.")
    );
    discard(&directory);
}

#[test]
fn figures_of_deleted_records_are_not_served_after_a_restart() {
    let (kept, service, directory) = published_before_a_stop("deleted", None, true);
    let ReportStore {
        _reports, store, ..
    } = kept;
    drop(_reports);
    store
        .client()
        .submit(|tx| {
            RequestTable::delete(
                tx,
                &RequestTable::primary_key(&Spec::new("ses_one", "prq_kept", 1).row()),
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let _reports = start_in(store.client(), directory.clone());
    restarted(None, store.client()).restore().unwrap();
    let input = report_input(r#"{"group":"model"}"#);
    assert!(service.usage_report(&id("ses_one"), None, &input).is_err());
    discard(&directory);
}

#[test]
fn figures_priced_differently_since_the_stop_are_not_served() {
    let (kept, service, directory) = published_before_a_stop("repriced", Some(2.0), true);
    let ReportStore {
        _reports, store, ..
    } = kept;
    drop(_reports);
    let _reports = start_in(store.client(), directory.clone());
    let changed: ycoding_core::usage_view::PricingReader = Arc::new(|_| Ok(Some(catalog(3.0))));
    restarted(Some(changed), store.client()).restore().unwrap();
    let input = report_input(r#"{"group":"model"}"#);
    assert!(service.usage_report(&id("ses_one"), None, &input).is_err());
    discard(&directory);
}

#[test]
#[ignore = "measures the first build; run with --release -- --ignored --nocapture"]
fn first_build_time_at_ten_and_a_hundred_thousand_requests() {
    for count in [10_000_i64, 100_000] {
        let (store, _service) = setup();
        write_rows(
            &store.client(),
            (0..count)
                .map(|number| Spec::new("ses_one", &format!("prq_{number}"), number + 1).row())
                .collect(),
        );
        let started = std::time::Instant::now();
        store.views.register_standard(1_800_000_000_000).unwrap();
        store.publish();
        println!(
            "first build at {count} requests: {} ms",
            started.elapsed().as_millis()
        );
    }
}
