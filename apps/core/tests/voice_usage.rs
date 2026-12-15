use std::sync::Arc;
use ycoding_core::{
    session::store::Service,
    usage_view,
    voice_usage::{Response, record},
};
use ycoding_schema::{DomainDecode, parse_json, provider_request, session, stringify_json};
use ycoding_store::{
    Store,
    resources::{self, RequestTable, UsageAnalyticsRequestTable},
    session::{EventTable, NewEvent, SessionTable},
};

#[path = "autonomy_support/mod.rs"]
mod autonomy;
#[path = "report_support/demand.rs"]
mod demand_support;
#[path = "usage_retention_support/mod.rs"]
mod harness;
#[path = "report_support/prepared.rs"]
mod prepared_support;
#[path = "report_support/mod.rs"]
mod report_support;

fn fixture() -> (Store, Service, session::Id) {
    let store = harness::store();
    store
        .submit(|tx| SessionTable::insert(tx, &autonomy::record("ses_voice")))
        .unwrap()
        .wait()
        .unwrap();
    let service = Service::new(store.client());
    (store, service, session::Id::new("ses_voice").unwrap())
}

fn response() -> Response<'static> {
    Response {
        conversation_id: "private-conversation",
        response_id: "private-response",
        provider: "fixture",
        model: "live-model",
        input_tokens: Some(15),
        output_tokens: Some(8),
        cached_input_tokens: Some(4),
    }
}

#[compio::test]
async fn replay_preserves_one_voice_fact_separate_from_ordinary_work() {
    let (store, sessions, id) = fixture();
    sessions
        .publish(NewEvent {
            aggregate_id: id.as_lossless().clone(),
            id: "evt_work".into(),
            type_: "session.provider.request.recorded.2".into(),
            created: 10,
            data: parse_json(
                r#"{
            "sessionID":"ses_voice","id":"prq_work","source":"step","agent":"build",
            "model":{"providerID":"fixture","id":"live-model"},"routeID":"ordinary",
            "promptCacheKey":"ordinary","systemDigest":"system","toolDigest":"tools",
            "request":1,"attempts":1,"invalidation":"first-request","continuation":"full",
            "usageReported":true,"cost":0.25,"time":10,
            "tokens":{"input":5,"output":2,"reasoning":0,"cache":{"read":0,"write":0}}
        }"#,
            )
            .unwrap(),
        })
        .await
        .unwrap();
    assert!(record(&sessions, &id, response()).await.unwrap());
    let reopened = Service::new(store.client());
    assert!(!record(&reopened, &id, response()).await.unwrap());
    let client = store.client();
    assert_eq!(harness::count::<EventTable>(&client), 2);
    assert_eq!(harness::count::<RequestTable>(&client), 2);
    assert_eq!(harness::count::<UsageAnalyticsRequestTable>(&client), 2);
    {
        let snapshot = client.snapshot().unwrap();
        let row = resources::request_by_number(&snapshot, id.as_lossless(), 2)
            .unwrap()
            .unwrap();
        assert_eq!(row.route_id.as_str(), Some("voice"));
        assert_eq!(row.agent.as_str(), Some("voice"));
        assert_eq!(row.source.as_str(), Some("prompt"));
        let model = row.model.domain().unwrap();
        assert_eq!(model.provider_id.0.as_str(), Some("fixture"));
        assert_eq!(model.id.as_str(), Some("live-model"));
        assert!(model.profile.is_none());
        assert!(row.input_id.is_none() && row.assistant_message_id.is_none());
        assert!(row.usage_anchor.is_none() && row.connection_identity_digest.is_none());
        assert_eq!(row.usage_reported, Some(1));
        assert_eq!(row.cache_read_reported, Some(1));
        assert_eq!(row.cost, None);
        let events = snapshot
            .scan::<EventTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 2)
            .unwrap();
        for event in events {
            let data = stringify_json(&event.data);
            assert!(!data.contains(response().conversation_id));
            assert!(!data.contains(response().response_id));
        }
    }
    let _reports = report_support::start(client.clone());
    let views = usage_view::Service::new(
        sessions.clone(),
        Some(Arc::new(|_| {
            panic!("voice must not use text catalog prices")
        })),
    );
    prepared_support::publish(&client, &views);
    let input = provider_request::ReportInput::decode(&parse_json(r#"{"group":"agent"}"#).unwrap())
        .unwrap();
    demand_support::prepare(&client, None, std::slice::from_ref(&input)).unwrap();
    let report = sessions.usage_report_all(&input).unwrap();
    assert_eq!(report.total.logical.get(), 2);
    assert_eq!(report.total.physical.get(), 2);
    assert_eq!(report.total.helpers.get(), 1);
    assert_eq!(report.total.tokens.input.get(), 16.0);
    assert_eq!(report.total.tokens.output.get(), 10.0);
    assert_eq!(report.total.tokens.cache.read.get(), 4.0);
    assert_eq!(report.total.cost.unwrap().get(), 0.25);
    assert_eq!(report.rows.len(), 2);
    let voice = &report
        .rows
        .iter()
        .find(|row| row.label.as_str() == Some("voice"))
        .unwrap()
        .metrics;
    assert_eq!(voice.logical.get(), 1);
    assert_eq!(voice.usage_reported_requests.unwrap().get(), 1);
    assert!(voice.cost.is_none());
    assert_eq!(
        voice
            .cost_coverage
            .as_ref()
            .unwrap()
            .unpriced_requests
            .get(),
        1
    );
}

#[compio::test]
async fn absent_partial_and_explicit_zero_usage_stay_distinct() {
    let (store, sessions, id) = fixture();
    for (index, (input, output, cached, reported)) in [
        (None, None, None, 0),
        (None, Some(3), None, 0),
        (Some(0), Some(0), Some(0), 1),
    ]
    .into_iter()
    .enumerate()
    {
        let conversation_id = format!("conversation-{index}");
        let event = Response {
            conversation_id: &conversation_id,
            input_tokens: input,
            output_tokens: output,
            cached_input_tokens: cached,
            ..response()
        };
        assert!(record(&sessions, &id, event).await.unwrap());
        let row = resources::request_by_number(
            &store.snapshot().unwrap(),
            id.as_lossless(),
            index as i64 + 1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(row.usage_reported, Some(reported));
        assert_eq!(row.cache_read_reported, cached.map(|_| 1));
        assert_eq!(
            row.tokens.domain().unwrap().output.get(),
            output.unwrap_or_default() as f64
        );
        assert!(row.cost.is_none());
    }
}

#[compio::test]
async fn invalid_counters_do_not_reserve_or_poison_a_response() {
    let (store, sessions, id) = fixture();
    for invalid in [
        Response {
            cached_input_tokens: Some(16),
            ..response()
        },
        Response {
            output_tokens: Some(u64::MAX),
            ..response()
        },
    ] {
        assert!(record(&sessions, &id, invalid).await.is_err());
    }
    assert_eq!(harness::count::<EventTable>(&store.client()), 0);
    assert!(record(&sessions, &id, response()).await.unwrap());
    assert!(
        resources::request_by_number(&store.snapshot().unwrap(), id.as_lossless(), 1)
            .unwrap()
            .is_some()
    );
}
