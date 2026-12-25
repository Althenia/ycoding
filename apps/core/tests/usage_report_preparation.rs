use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use ycoding_core::{generation_activity, session::store, usage_dashboard, usage_view};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, parse_json, usage_dashboard as domain, usage_reports,
};
use ycoding_store::{
    Metadata, Options, Store,
    analytics::PresentationChange,
    native,
    resources::{UsageAnalyticsRequest, UsageAnalyticsRequestTable},
    session::Document,
};

#[path = "report_support/prepared.rs"]
mod prepared_support;
#[path = "report_support/mod.rs"]
mod report_support;

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_800_000_000_000;
const MODELS: i64 = 10;

fn seed(client: &ycoding_store::Client) {
    client
        .submit(|tx| {
            for day in 0..10 {
                for model in 0..MODELS {
                    let cost = match model {
                        9 => None,
                        8 => Some(0.0),
                        _ => Some(0.125 * (model + 1) as f64),
                    };
                    let id = day * MODELS + model;
                    UsageAnalyticsRequestTable::insert(
                        tx,
                        &UsageAnalyticsRequest {
                            id: format!("prq_prepared_{id}").into(),
                            session_id: format!("ses_prepared_{}", model % 3).into(),
                            project_id: "prj_prepared".into(),
                            directory: "/synthetic/prepared".into(),
                            workspace_id: None,
                            session_updated: NOW - DAY * day,
                            agent: "build".into(),
                            source: "step".into(),
                            model: Document::new(
                                parse_json(&format!(
                                    r#"{{"providerID":"fixture","id":"m{model}"}}"#
                                ))
                                .unwrap(),
                            )?,
                            usage_anchor: None,
                            task_path: Document::new(parse_json("[]").unwrap())?,
                            request: id + 1,
                            attempts: 1,
                            continuation: "full".into(),
                            invalidation: "first-request".into(),
                            prompt_cache_key: "preparedkey".into(),
                            usage_reported: Some(1),
                            cache_read_reported: Some(1),
                            cache_write_reported: None,
                            tokens: Document::new(
                                parse_json(&format!(
                                    r#"{{"input":{},"output":2,"reasoning":0,"cache":{{"read":1,"write":0}}}}"#,
                                    10 + model
                                ))
                                .unwrap(),
                            )?,
                            cost,
                            timing: None,
                            time_created: NOW - DAY * day - 60_000,
                            outcome: Some("completed".into()),
                        },
                    )?;
                }
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn desktop_requests() -> Vec<(&'static str, &'static str)> {
    let today = NOW / DAY;
    let (week_from, week_to) = ((today - 6) * DAY, (today + 1) * DAY);
    let stats_from = (today - ((today + 4) % 7 + 51 * 7)) * DAY;
    let stats_to = (today + 1) * DAY;
    let group = |group: &str, sort: &str, order: &str| {
        format!(
            r#"{{"breakdown":{{"group":"{group}","offset":0,"limit":100,"sort":"{sort}","order":"{order}"}}}}"#
        )
    };
    let leak = |value: String| -> &'static str { Box::leak(value.into_boxed_str()) };
    vec![
        (
            "Overview",
            leak(format!(
                r#"{{"daily":{{"group":"day","offset":0,"limit":7,"sort":"key","order":"asc","from":{week_from},"to":{week_to}}},"breakdown":{{"group":"model","offset":0,"limit":8,"sort":"cost","order":"desc","from":{week_from},"to":{week_to}}}}}"#
            )),
        ),
        ("Usage", "{}"),
        ("Models", leak(group("model", "tokens", "desc"))),
        ("Daily", leak(group("day", "key", "asc"))),
        ("Hourly", leak(group("hour", "key", "asc"))),
        ("Monthly", leak(group("month", "key", "asc"))),
        ("Sessions", leak(group("session", "tokens", "desc"))),
        ("Projects", leak(group("project", "tokens", "desc"))),
        (
            "Stats",
            leak(format!(
                r#"{{"daily":{{"group":"day","offset":0,"limit":200,"sort":"key","order":"asc","from":{stats_from},"to":{stats_to}}},"monthly":{{"group":"model","offset":0,"limit":1,"sort":"tokens","order":"desc","from":{stats_from},"to":{stats_to}}},"breakdown":{{"group":"session","offset":0,"limit":1,"sort":"key","order":"asc","from":{stats_from},"to":{stats_to}}}}}"#
            )),
        ),
        ("Agents", leak(group("agent", "tokens", "desc"))),
        ("Prompts", leak(group("prompt", "tokens", "desc"))),
        ("Tasks", leak(group("task", "tokens", "desc"))),
    ]
}

fn input(source: &str) -> domain::Input {
    domain::Input::decode(&parse_json(source).unwrap()).unwrap()
}

fn rows(report: &Option<ycoding_schema::provider_request::Report>) -> Vec<JsonValue> {
    let Some(report) = report else {
        return Vec::new();
    };
    let JsonValue::Object(fields) = report.encode() else {
        panic!("report object expected")
    };
    match fields.get(&"rows".into()) {
        Some(JsonValue::Array(rows)) => rows.clone(),
        _ => panic!("report rows expected"),
    }
}

fn field<'a>(row: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    let JsonValue::Object(fields) = row else {
        panic!("row object expected")
    };
    fields.get(&key.into())
}

#[test]
fn default_views_are_prepared_before_any_client_opens_them() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([53; 16], 1),
    )
    .unwrap();
    let client = store.client();
    let _reports = report_support::start(client.clone());
    seed(&client);
    let views = usage_view::Service::new(store::Service::new(client.clone()), None);
    prepared_support::publish(&client, &views);
    views.register_standard(NOW).unwrap();
    client.analytics().unwrap().prepare_presentations().unwrap();

    let queued = Arc::new(AtomicUsize::new(0));
    let observed = queued.clone();
    let _observation = client
        .analytics()
        .unwrap()
        .observe_presentations(move |change| {
            if matches!(change, PresentationChange::Queued) {
                observed.fetch_add(1, Ordering::SeqCst);
            }
        });
    let service = usage_dashboard::Service::new(
        views.clone(),
        generation_activity::Service::new(0, 0),
        Arc::new(|| (NOW, 0)),
    );

    for (view, request) in desktop_requests() {
        let query = input(request);
        let canonical = usage_reports::View::ALL
            .into_iter()
            .find(|candidate| candidate.label() == view)
            .unwrap();
        assert_eq!(
            usage_reports::default_query(canonical, NOW),
            usage_reports::Query::Dashboard(Box::new(query.clone())),
            "{view}: the canonical query is what Desktop requests"
        );
        let domain::Info::Ready(ready) = service.read(domain::Quota::Preparing, &query) else {
            panic!("{view}: the first read must be ready")
        };
        for (name, requested, prepared) in [
            ("daily", &query.daily, &ready.daily),
            ("monthly", &query.monthly, &ready.monthly),
            ("breakdown", &query.breakdown, &ready.breakdown),
        ] {
            assert_eq!(
                requested.is_some(),
                prepared.is_some(),
                "{view}: {name} must be prepared before the first read"
            );
        }
        match view {
            "Overview" => {
                let daily = rows(&ready.daily);
                assert_eq!(daily.len(), 7, "seven daily buckets");
                let models = rows(&ready.breakdown);
                assert_eq!(models.len(), 8, "eight model rows");
            }
            "Models" => {
                let models = rows(&ready.breakdown);
                assert_eq!(models.len(), MODELS as usize);
                let model = |id: &str| {
                    models
                        .iter()
                        .find(|row| {
                            field(row, "key")
                                .is_some_and(|key| key.encode() == JsonValue::String(id.into()))
                                || field(row, "label").is_some_and(|label| {
                                    matches!(label, JsonValue::String(text) if text.to_utf8().unwrap().contains(id))
                                })
                        })
                        .unwrap_or_else(|| panic!("{id} row expected"))
                };
                assert_eq!(field(model("m8"), "cost"), Some(&parse_json("0").unwrap()));
                assert_eq!(
                    field(model("m9"), "cost"),
                    None,
                    "unknown price is not zero"
                );
            }
            _ => {}
        }
    }
    assert_eq!(
        queued.load(Ordering::SeqCst),
        0,
        "opening default views must not queue aggregation"
    );

    let custom = input(
        r#"{"breakdown":{"group":"model","modelID":"m3","from":0,"to":1900000000000,"limit":5}}"#,
    );
    let domain::Info::Ready(ready) = service.read(domain::Quota::Preparing, &custom) else {
        panic!("custom report read must return the ready summary at once")
    };
    assert!(ready.breakdown.is_none());
    assert_eq!(
        queued.load(Ordering::SeqCst),
        1,
        "a report that was never prepared is queued by its first read"
    );
    let custom_refresh = domain::Input {
        refresh: Some(true),
        ..custom.clone()
    };
    for _ in 0..3 {
        let domain::Info::Ready(ready) = service.read(domain::Quota::Preparing, &custom_refresh)
        else {
            panic!("custom report refresh must return the ready summary at once")
        };
        assert!(ready.breakdown.is_none());
    }
    assert_eq!(
        queued.load(Ordering::SeqCst),
        1,
        "explicit refresh for a custom filter sends one deduplicated preparation"
    );
    client.analytics().unwrap().prepare_presentations().unwrap();
    let domain::Info::Ready(ready) = service.read(domain::Quota::Preparing, &custom) else {
        panic!("custom report must stay ready")
    };
    assert_eq!(rows(&ready.breakdown).len(), 1);
}
