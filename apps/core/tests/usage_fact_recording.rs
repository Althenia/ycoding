use ycoding_core::session::store::Service;
use ycoding_schema::{DomainDecode, JsonValue, model, parse_json, provider_request};
use ycoding_store::{
    Error, Store,
    analytics::{self, facts},
    resources,
    session::{self as tables, NewEvent},
};

#[path = "autonomy_support/mod.rs"]
mod autonomy;
#[path = "usage_retention_support/mod.rs"]
mod harness;
#[path = "report_support/mod.rs"]
mod report_support;

use harness::{count, key};

const TIMING: &str = r#"{"generatedTokens":12,"generationDurationNs":2000000000}"#;

struct World {
    store: Store,
    service: Service,
    _reports: report_support::Reports,
}
impl std::ops::Deref for World {
    type Target = Store;
    fn deref(&self) -> &Store {
        &self.store
    }
}

fn session(
    id: &str,
    parent: Option<&str>,
    directory: &str,
    workspace: Option<&str>,
    updated: i64,
) -> tables::Session {
    tables::Session {
        parent_id: parent.map(Into::into),
        directory: directory.into(),
        workspace_id: workspace.map(Into::into),
        time_updated: updated,
        ..autonomy::record(id)
    }
}

fn task(id: &str, parent: &str) -> tables::Task {
    tables::Task {
        session_id: id.into(),
        parent_id: parent.into(),
        parent_assistant_message_id: Some("msg_assistant".into()),
        tool_call_id: Some(format!("call_{id}").into()),
        source: Some(
            ycoding_store::session::Document::from_domain(
                &ycoding_schema::tool_invocation::Source::Assistant(
                    ycoding_schema::tool_invocation::AssistantSource {
                        message_id: ycoding_schema::session_message::Id::new("msg_assistant")
                            .unwrap(),
                        call_id: format!("call_{id}").into(),
                    },
                ),
            )
            .unwrap(),
        ),
        invocation_id: Some(format!("call_{id}").into()),
        input_id: format!("input_{id}").into(),
        description: "task".into(),
        agent: "build".into(),
        model: tables::Document::new(parse_json(r#"{"providerID":"test","id":"test"}"#).unwrap())
            .unwrap(),
        prompt_digest: "digest".into(),
        background: 1,
        delivery: "steer".into(),
        state: "running".into(),
        progress: None,
        progress_time: None,
        question_id: None,
        question: None,
        question_data: None,
        question_time: None,
        attempt_started: 0,
        owner_pid: None,
        owner_started: None,
        revision: 0,
        time_created: 1,
        time_updated: 1,
        usage_anchor: None,
    }
}

fn world() -> World {
    let store = harness::store();
    store
        .submit(|tx| {
            for row in [
                session("ses_root", None, "/project/root", Some("wrk_one"), 777),
                session("ses_task", Some("ses_root"), "/project/task", None, 778),
                session("ses_grand", Some("ses_task"), "/project/grand", None, 779),
                session("ses_plain", Some("ses_root"), "/project/plain", None, 780),
            ] {
                tables::SessionTable::insert(tx, &row)?;
            }
            tables::TaskTable::insert(tx, &task("ses_task", "ses_root"))?;
            tables::TaskTable::insert(tx, &task("ses_grand", "ses_task"))
        })
        .unwrap()
        .wait()
        .unwrap();
    let service = Service::new(store.client());
    let reports = report_support::start(store.client());
    World {
        store,
        service,
        _reports: reports,
    }
}

fn recorded(
    session: &str,
    event: &str,
    request_id: &str,
    number: i64,
    prompt_cache_key: &str,
    cost: f64,
    timing: Option<&str>,
) -> NewEvent {
    let timing = timing.map_or_else(String::new, |timing| format!(r#""timing":{timing},"#));
    NewEvent {
        id: event.into(),
        aggregate_id: session.into(),
        type_: "session.provider.request.recorded.1".into(),
        created: 5000,
        data: parse_json(&format!(
            r#"{{"sessionID":"{session}","id":"{request_id}","source":"step","agent":"build","model":{{"providerID":"openai","id":"gpt"}},"routeID":"test","promptCacheKey":"{prompt_cache_key}","systemDigest":"{}","toolDigest":"{}","request":{number},"attempts":2,"invalidation":"first-request","continuation":"full","cacheReadReported":true,"cost":{cost},{timing}"tokens":{{"input":10,"output":3,"reasoning":1,"cache":{{"read":4,"write":5}}}},"time":5000}}"#,
            "b".repeat(64),
            "c".repeat(64)
        ))
        .unwrap(),
    }
}

async fn publish(world: &World, session: &str, request: &str, number: i64, prompt_key: &str) {
    world
        .service
        .publish(recorded(
            session,
            &format!("evt_{request}"),
            request,
            number,
            prompt_key,
            0.5,
            None,
        ))
        .await
        .unwrap();
}

#[compio::test]
async fn standalone_provider_recording_notifies_only_its_usage_subscribers() {
    use ycoding_core::event_feed::{Data, Feed, Payload, Scope};
    let world = world();
    let feed = Feed::attach(&world.client());
    let subscribe = |id: &str| {
        feed.subscribe_types(
            Scope::Session(ycoding_schema::session::Id::new(id).unwrap()),
            &["session.usage.updated"],
            || {},
        )
        .unwrap()
    };
    let selected = subscribe("ses_task");
    let unrelated = subscribe("ses_plain");
    let mut event = recorded("ses_task", "evt_only", "prq_only", 1, "usage", 0.5, None);
    event.type_ = "session.provider.request.recorded.2".into();
    let JsonValue::Object(fields) = &mut event.data else {
        unreachable!()
    };
    fields.insert("usageReported".into(), JsonValue::Bool(true));
    world.service.publish(event).await.unwrap();
    assert!(fact(&world, "prq_only").is_some());
    let item = ycoding_core::exec::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(item) = selected.next().unwrap() {
                break item;
            }
            ycoding_core::exec::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("committed provider request did not reach Usage");
    assert!(
        matches!(&item.payload, Payload::Ephemeral(event) if matches!(&event.data, Data::SessionUsageUpdated(data) if data.session_id.as_lossless().as_str() == Some("ses_task")))
    );
    assert!(unrelated.next().unwrap().is_none());
}

fn fact(store: &Store, id: &str) -> Option<resources::UsageAnalyticsRequest> {
    store
        .snapshot()
        .unwrap()
        .get::<resources::UsageAnalyticsRequestTable>(&key(id))
        .unwrap()
}

fn path(fact: &resources::UsageAnalyticsRequest) -> JsonValue {
    fact.task_path.value().clone()
}

fn analytics_count(store: &Store) -> Result<analytics::Value, analytics::Error> {
    store
        .analytics()
        .unwrap()
        .report(vec![analytics::Query {
            sql: "SELECT count(*) FROM usage_analytics_request",
            parameters: vec![],
            max_rows: 1,
        }])
        .map(|mut tables| tables.remove(0).remove(0).remove(0))
}

#[compio::test]
async fn a_recorded_request_writes_its_fact_with_the_ledger_row_and_request_time_dimensions() {
    let world = world();
    let initial = facts::page(&world.snapshot().unwrap(), 0, 100).unwrap();
    let cursor = initial.last().map_or(0, |fact| fact.sequence);
    world
        .service
        .publish(recorded(
            "ses_task",
            "evt_one",
            "prq_one",
            3,
            "abcdefghijkl",
            0.5,
            Some(TIMING),
        ))
        .await
        .unwrap();
    let fact = fact(&world, "prq_one").unwrap();
    assert_eq!(fact.session_id.as_str(), Some("ses_task"));
    assert_eq!(fact.project_id.as_str(), Some("prj_one"));
    assert_eq!(fact.directory.as_str(), Some("/project/task"));
    assert!(fact.workspace_id.is_none());
    assert_eq!(fact.session_updated, 778);
    assert_eq!(fact.agent.as_str(), Some("build"));
    assert_eq!(fact.source.as_str(), Some("step"));
    assert_eq!(
        fact.model.domain().unwrap(),
        model::Ref::decode(&parse_json(r#"{"providerID":"openai","id":"gpt"}"#).unwrap()).unwrap()
    );
    assert!(fact.usage_anchor.is_none());
    assert_eq!(path(&fact), parse_json(r#"["ses_task"]"#).unwrap());
    assert_eq!((fact.request, fact.attempts), (3, 2));
    assert_eq!(fact.continuation.as_str(), Some("full"));
    assert_eq!(fact.invalidation.as_str(), Some("first-request"));
    assert_eq!(fact.prompt_cache_key.as_str(), Some("abcdefgh"));
    assert_eq!(fact.cache_read_reported, Some(1));
    assert_eq!(
        fact.tokens.value(),
        &parse_json(r#"{"input":10,"output":3,"reasoning":1,"cache":{"read":4,"write":5}}"#)
            .unwrap()
    );
    assert_eq!(fact.cost, Some(0.5));
    assert_eq!(
        fact.timing.as_ref().map(|timing| timing.domain().unwrap()),
        Some(provider_request::Timing::decode(&parse_json(TIMING).unwrap()).unwrap())
    );
    assert_eq!(fact.time_created, 5000);
    let ledger = world
        .snapshot()
        .unwrap()
        .get::<resources::RequestTable>(&key("prq_one"))
        .unwrap()
        .unwrap();
    assert_eq!(ledger.session_id.as_str(), Some("ses_task"));
    let request_key = key("prq_one");
    let changes = facts::page(&world.snapshot().unwrap(), cursor, 100).unwrap();
    assert!(changes.iter().all(|fact| fact.change == facts::Change::Put));
    for kind in ["session_provider_request", "usage_analytics_request"] {
        assert_eq!(
            changes
                .iter()
                .filter(|fact| fact.kind.as_str() == Some(kind) && fact.identity == request_key)
                .count(),
            1,
        );
    }
    assert_eq!(
        analytics_count(&world).unwrap(),
        analytics::Value::BigInt(1)
    );
}

#[compio::test]
async fn task_path_lists_each_visited_session_with_a_task_row_nearest_first() {
    let world = world();
    for session in ["ses_grand", "ses_task", "ses_plain", "ses_root"] {
        publish(
            &world,
            session,
            &format!("prq_{session}"),
            1,
            "abcdefghijkl",
        )
        .await;
    }
    for (session, expected) in [
        ("ses_grand", r#"["ses_grand","ses_task"]"#),
        ("ses_task", r#"["ses_task"]"#),
        ("ses_plain", "[]"),
        ("ses_root", "[]"),
    ] {
        let fact = fact(&world, &format!("prq_{session}")).unwrap();
        assert_eq!(path(&fact), parse_json(expected).unwrap(), "{session}");
    }
}

#[compio::test]
async fn the_cache_key_is_truncated_to_eight_utf16_code_units() {
    let world = world();
    let units = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    let mut split = units("abcdefg");
    split.push(0xD83D);
    for (id, number, input, expected) in [
        (
            "prq_hex",
            1,
            "0123456789abcdef0123456789abcdef",
            units("01234567"),
        ),
        ("prq_astral", 2, "ab😀cdefghi", units("ab😀cdef")),
        ("prq_split", 3, "abcdefg😀h", split),
        ("prq_short", 4, "abc", units("abc")),
        ("prq_exact", 5, "abcdefgh", units("abcdefgh")),
    ] {
        publish(&world, "ses_root", id, number, input).await;
        let stored = fact(&world, id).unwrap();
        assert_eq!(
            stored.prompt_cache_key.code_units().collect::<Vec<_>>(),
            expected,
            "{id}"
        );
    }
}

#[compio::test]
async fn later_moves_and_retitles_never_change_an_earlier_fact() {
    let world = world();
    publish(&world, "ses_root", "prq_early", 1, "abcdefghijkl").await;
    world
        .submit(|tx| {
            let mut row = tx.get::<tables::SessionTable>(&key("ses_root"))?.unwrap();
            row.directory = "/project/moved".into();
            row.workspace_id = None;
            row.title = "Renamed".into();
            row.time_updated = 999;
            tables::SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    publish(&world, "ses_root", "prq_late", 2, "abcdefghijkl").await;
    let early = fact(&world, "prq_early").unwrap();
    assert_eq!(early.directory.as_str(), Some("/project/root"));
    assert_eq!(
        early.workspace_id.as_ref().and_then(|id| id.as_str()),
        Some("wrk_one")
    );
    assert_eq!(early.session_updated, 777);
    let late = fact(&world, "prq_late").unwrap();
    assert_eq!(late.directory.as_str(), Some("/project/moved"));
    assert!(late.workspace_id.is_none());
    assert_eq!(late.session_updated, 999);
}

#[compio::test]
async fn session_deletion_removes_the_ledger_and_leaves_every_fact() {
    let world = world();
    for session in ["ses_root", "ses_task", "ses_grand", "ses_plain"] {
        publish(
            &world,
            session,
            &format!("prq_{session}"),
            1,
            "abcdefghijkl",
        )
        .await;
    }
    assert_eq!(count::<resources::RequestTable>(&world), 4);
    let removed = world
        .service
        .remove(&ycoding_schema::session::Id::new("ses_root").unwrap())
        .await
        .unwrap();
    assert_eq!(removed.len(), 4);
    assert_eq!(count::<tables::SessionTable>(&world), 0);
    assert_eq!(count::<resources::RequestTable>(&world), 0);
    assert_eq!(count::<resources::UsageAnalyticsRequestTable>(&world), 4);
    assert!(matches!(
        analytics_count(&world),
        Err(analytics::Error::Privacy)
    ));
    let settlement = harness::Harness::new();
    settlement.cleanups(world.client()).usage().await.unwrap();
    assert_eq!(
        analytics_count(&world).unwrap(),
        analytics::Value::BigInt(4)
    );
}

#[compio::test]
async fn the_first_fact_for_a_request_id_wins_over_replays_and_later_events() {
    let world = world();
    let first = world
        .service
        .publish(recorded(
            "ses_root",
            "evt_dup_one",
            "prq_dup",
            1,
            "abcdefghijkl",
            1.0,
            None,
        ))
        .await
        .unwrap();
    world
        .service
        .publish(recorded(
            "ses_root",
            "evt_dup_new",
            "prq_dup",
            1,
            "zzzzzzzzzzzz",
            9.0,
            None,
        ))
        .await
        .unwrap();
    assert_eq!(count::<resources::RequestTable>(&world), 1);
    assert_eq!(count::<resources::UsageAnalyticsRequestTable>(&world), 1);
    assert_eq!(fact(&world, "prq_dup").unwrap().cost, Some(1.0));
    let ledger = world
        .snapshot()
        .unwrap()
        .get::<resources::RequestTable>(&key("prq_dup"))
        .unwrap()
        .unwrap();
    assert_eq!(ledger.cost, Some(1.0));
    world
        .submit(move |tx| ycoding_core::session::projector::fold(tx, &first))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(count::<resources::UsageAnalyticsRequestTable>(&world), 1);
    assert_eq!(fact(&world, "prq_dup").unwrap().cost, Some(1.0));

    world
        .submit(|tx| resources::RequestTable::delete(tx, &key("prq_dup")))
        .unwrap()
        .wait()
        .unwrap();
    world
        .submit(|tx| {
            let mut row = tx.get::<tables::SessionTable>(&key("ses_root"))?.unwrap();
            row.directory = "/project/elsewhere".into();
            tables::SessionTable::put(tx, &row)
        })
        .unwrap()
        .wait()
        .unwrap();
    world
        .service
        .publish(recorded(
            "ses_root",
            "evt_dup_two",
            "prq_dup",
            1,
            "zzzzzzzzzzzz",
            9.0,
            None,
        ))
        .await
        .unwrap();
    let retained = fact(&world, "prq_dup").unwrap();
    assert_eq!(retained.cost, Some(1.0));
    assert_eq!(retained.directory.as_str(), Some("/project/root"));
    assert_eq!(retained.prompt_cache_key.as_str(), Some("abcdefgh"));
    assert_eq!(count::<resources::UsageAnalyticsRequestTable>(&world), 1);
    let ledger = world
        .snapshot()
        .unwrap()
        .get::<resources::RequestTable>(&key("prq_dup"))
        .unwrap()
        .unwrap();
    assert_eq!(ledger.cost, Some(9.0));
}

#[compio::test]
async fn a_failed_recording_leaves_no_event_ledger_row_or_fact() {
    let world = world();
    let events = count::<tables::EventTable>(&world);
    assert!(
        world
            .service
            .publish(recorded(
                "ses_missing",
                "evt_missing",
                "prq_missing",
                1,
                "abcdefghijkl",
                0.5,
                None
            ))
            .await
            .is_err()
    );
    world
        .submit(|tx| {
            for id in ["ses_cx", "ses_cy"] {
                tables::SessionTable::insert(tx, &session(id, None, "/project/cycle", None, 1))?;
            }
            tables::TaskTable::insert(tx, &task("ses_cx", "ses_cy"))?;
            tables::TaskTable::insert(tx, &task("ses_cy", "ses_cx"))?;
            for (id, parent) in [("ses_cx", "ses_cy"), ("ses_cy", "ses_cx")] {
                let mut row = tx.get::<tables::SessionTable>(&key(id))?.unwrap();
                row.parent_id = Some(parent.into());
                tables::SessionTable::put(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let error = world
        .service
        .publish(recorded(
            "ses_cx",
            "evt_cycle",
            "prq_cycle",
            1,
            "abcdefghijkl",
            0.5,
            None,
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Domain { .. }), "{error:?}");
    assert_eq!(count::<tables::EventTable>(&world), events);
    assert_eq!(count::<resources::RequestTable>(&world), 0);
    assert_eq!(count::<resources::UsageAnalyticsRequestTable>(&world), 0);
}

#[compio::test]
async fn session_metadata_reuses_usage_aggregates_without_reusing_stale_labels() {
    let h = harness::Harness::new();
    std::fs::create_dir_all(&h.root).unwrap();
    let path = h.root.join("core.redb");
    let store = harness::file_store(&path);
    store
        .submit(|tx| {
            tables::SessionTable::insert(tx, &session("ses_root", None, "/project/root", None, 777))
        })
        .unwrap()
        .await
        .unwrap();
    let world = World {
        service: Service::new(store.client()),
        _reports: report_support::start(store.client()),
        store,
    };
    publish(&world, "ses_root", "prq_title", 1, "abcdefghijkl").await;
    let client = world.client();
    let views = ycoding_core::usage_view::Service::new(world.service.clone(), None);
    let handle = client.analytics().unwrap();
    let input =
        provider_request::ReportInput::decode(&parse_json(r#"{"group":"session"}"#).unwrap())
            .unwrap();
    let prepare = || {
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
        while ycoding_store::usage_cells::consume(&client)
            .unwrap()
            .position
            .behind()
            > 0
        {}
        while handle.maintain().unwrap() == analytics::Maintenance::Pending {}
        assert!(views.publish().unwrap());
        world
            .service
            .request_usage(None, None, Some(&input))
            .unwrap();
        handle.prepare_presentations().unwrap();
        handle.usage_data().unwrap().unwrap()
    };
    let initial = prepare();
    let id = ycoding_schema::LosslessString::from("ses_root");
    assert!(
        world
            .service
            .change(
                &ycoding_schema::session::Id::new("ses_root").unwrap(),
                ycoding_core::session::lifecycle::Change::Rename("Renamed".into())
            )
            .await
            .unwrap()
    );
    assert!(handle.usage_outdated().unwrap());
    let renamed = prepare();
    let report = views
        .read_prepared(std::slice::from_ref(&input))
        .unwrap()
        .unwrap();
    assert_eq!(report.reports[0].rows[0].label.as_str(), Some("Renamed"));
    assert_ne!(initial.revision, renamed.revision);
    assert!(
        std::ptr::eq(&initial.sessions[&id], &renamed.sessions[&id]),
        "metadata-only writes must not reconstruct usage sessions"
    );
    assert!(std::ptr::eq(
        &initial.cost_scopes[&id],
        &renamed.cost_scopes[&id]
    ));
    world
        .submit(|tx| {
            let mut row = tx.get::<tables::SessionTable>(&key("ses_root"))?.unwrap();
            row.directory = "/project/changed".into();
            tables::SessionTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    let moved = prepare();
    assert_eq!(
        moved.sessions[&id].directory.as_str(),
        Some("/project/changed")
    );
    assert_eq!(
        renamed.sessions[&id].directory.as_str(),
        Some("/project/root")
    );
    drop((handle, views, client, world.service, world._reports));
    world.store.shutdown().unwrap();
    let reopened = Store::open(&path, ycoding_store::Options::core(), harness::catalog()).unwrap();
    let _reports = report_support::start(reopened.client());
    let views = ycoding_core::usage_view::Service::new(Service::new(reopened.client()), None);
    assert!(views.publish().unwrap());
    let current = reopened
        .client()
        .analytics()
        .unwrap()
        .usage_data()
        .unwrap()
        .unwrap();
    assert_eq!(moved.revision, current.revision);
}

mod telemetry_provider_measurement {
    use super::{Service, count, key, report_support};
    use ring::rand::{SecureRandom, SystemRandom};
    use std::{path::PathBuf, sync::Arc, time::Duration};
    use ycoding_ai::route::{Attempt, AttemptPhase, Executor};
    use ycoding_core::{
        event_feed::{Data, Feed, Payload, Scope},
        exec, generation_activity,
        platform::{git, project_identity},
        process::guardrails::{Guardrails, Settings},
        resources::{
            agent, attachment_store, catalog::Catalog, config::Roots, credential,
            domain_state::DomainState, model, tool_output_store,
        },
        session::{
            pending, projector,
            run_coordinator::{Coordinator, Error, InterruptReason},
            runner::{Clock, Local, Services, WallClock},
        },
        tools::{policy::Authority, registry::Registry},
    };
    use ycoding_schema::{
        JsonValue, LosslessString, ObjectEncoder, event, identifier, location, parse_json,
        schema::AbsolutePath, session, session_delivery::Delivery, session_message,
        session_pending, session_scope, stringify_json,
    };
    use ycoding_store::{
        Metadata, Options, Store,
        analytics::{self, Value},
        native,
        project::Project,
        resources,
        session::{EventTable, NewEvent},
    };

    struct Directory(PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn entropy<const N: usize>() -> [u8; N] {
        let mut bytes = [0; N];
        SystemRandom::new().fill(&mut bytes).unwrap();
        bytes
    }

    struct Recorded {
        store: Store,
        session: session::Id,
        id: LosslessString,
        observed: Vec<Attempt>,
        expected: Vec<Value>,
        directory: Directory,
    }

    mod erasure;

    fn record(sends: usize) -> Recorded {
        record_with(sends, |_| {})
    }

    fn record_with(sends: usize, setup: impl FnOnce(&Store)) -> Recorded {
        let mut ids = identifier::Generator::default();
        let now = WallClock.now();
        let session = session::Id::create(&mut ids, now as f64, entropy()).unwrap();
        let path = std::env::temp_dir().join(session.as_lossless().as_str().unwrap());
        std::fs::create_dir(&path).unwrap();
        let directory = Directory(path);
        let roots = Roots::development(&directory.0).unwrap();
        roots.initialize().unwrap();
        let store = Store::initialize(
            directory.0.join("core.redb"),
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new(entropy(), 1),
        )
        .unwrap();
        setup(&store);
        let service = Service::new(store.client());
        let project =
            project_identity::resolve(&git::Service::new(1024 * 1024), &directory.0).unwrap();
        let location = location::Ref {
            directory: AbsolutePath::new(directory.0.to_str().unwrap()).unwrap(),
            workspace_id: None,
        };
        let mut agents = agent::Service::new(
            agent::builtin::catalog(&roots, session_scope::Scope::Bound).unwrap(),
        );
        if sends == 0 {
            agents.update(agent::DEFAULT_ID.into(), |agent| {
                agent
                    .request
                    .body
                    .0
                    .insert("stream".into(), JsonValue::Bool(false));
            });
        }
        let agents = DomainState::new(agents);
        let policy_agents = agents.clone();
        let events = Feed::attach(&store.client());
        let feed = events.clone();
        let publishing = location.clone();
        let guardrails = Guardrails::new(
            Authority {
                store: store.client(),
                agents: Arc::new(move |id| {
                    policy_agents
                        .snapshot()
                        .resolve(id)
                        .map(|agent| (agent.id.clone(), agent.permissions.clone()))
                }),
            },
            Settings {
                workdir: location.directory.as_lossless().clone(),
                custom: Arc::new(Vec::new),
                enabled: true,
                limits: Default::default(),
            },
            Arc::new(move |event| {
                feed.emit(
                    Data::decode(event.type_, &event.data)?,
                    Some(publishing.clone()),
                )
            }),
        );
        let (observations, observed) = async_channel::unbounded();
        let mut executor = Executor::default_http();
        executor.observer = Some(Arc::new(move |attempt| {
            observations.try_send(attempt).map_err(|_| ())
        }));
        let tools = Arc::new(Registry::new(
            Arc::new(tool_output_store::Store::new(&roots)),
            None,
            Default::default(),
            Arc::new(Ord::cmp),
        ));
        let attachments = Arc::new(attachment_store::Store::new(roots.data.clone()).unwrap());
        let runtime = compio::runtime::Runtime::new().unwrap();
        let result = runtime.block_on(async {
            let unavailable = compio::net::TcpSocket::new_v4().await.unwrap();
            unavailable.bind(([127, 0, 0, 1], 0).into()).await.unwrap();
            let endpoint = format!("http://{}/v1", unavailable.local_addr().unwrap());
            let mut catalog = Catalog::new(Vec::new());
            catalog.configure(&[parse_json(&format!(r#"{{
                "model":{{"providerID":"llama","model":"qwen3-8b"}},
                "providers":{{"llama":{{"name":"Local llama-server","package":"@ai-sdk/openai-compatible",
                    "settings":{{"baseURL":"{endpoint}"}},"models":{{"qwen3-8b":{{"name":"Qwen3 8B (local)"}}}}}}}}
            }}"#)).unwrap()]).unwrap();
            let selection = catalog.configured_default().unwrap().clone();
            let models = Arc::new(model::Resolver::new(catalog));
            let resolved = models.resolve(&selection, &[], None).unwrap();
            assert_eq!(model::from_catalog_model(&resolved.info, None).unwrap().route.endpoint.base_url, endpoint);
            let local = Arc::new(Local::new(Services {
                store: service.clone(), events: events.clone(), location: location.clone(), models, agents,
                credentials: credential::Service::new(store.client()), tools, attachments,
                instructions: Vec::new(), analysis: None, clock: Arc::new(WallClock),
                generation: generation_activity::Service::new(now, WallClock.nanos()),
                executor: Arc::new(executor), compaction: Default::default(), guardrails,
                helpers: Default::default(), claude: None, auth: None, skill_resolver: None,
                snapshots: None, configuration: None, image_analyzer: None, extensions: Vec::new(), session_tools: None,
            }));
            service.record_project(Project {
                id: project.id.as_str().into(), worktree: project.directory.to_str().unwrap().into(),
                vcs: project.vcs.map(|vcs| vcs.kind.as_str().into()), name: None,
                icon_url: None, icon_url_override: None, icon_color: None,
                time_created: now, time_updated: now, time_initialized: None,
                sandboxes: Vec::new(), commands: None,
            }, Some(location.directory.as_lossless().clone())).await.unwrap();
            local.create(NewEvent {
                id: event::Id::create(&mut ids, now as f64, entropy()).unwrap().into_lossless(),
                aggregate_id: session.as_lossless().clone(), created: now, type_: "session.created.2".into(),
                data: ObjectEncoder::new().field("sessionID", &session).field("projectID", project.id.as_str())
                    .field("location", &location).field("agent", agent::DEFAULT_ID).field("model", &selection)
                    .field("title", "Local provider availability").field("created", &(now as f64)).finish(),
            }, None).await.unwrap();
            let created = WallClock.now();
            let event_id = event::Id::create(&mut ids, created as f64, entropy()).unwrap();
            service.admit(pending::Request {
                id: session_message::Id::from_event(&event_id), session_id: session.clone(), event_id, created,
                input: session_pending::Message::User(session_pending::UserMessage {
                    delivery: Delivery::Steer,
                    data: session_pending::UserData {
                        text: "Is the local provider available?".into(), files: None, agents: None, metadata: None,
                    },
                }),
            }).await.unwrap();
            let coordinator = Coordinator::new(local.clone());
            let (wake, ready) = async_channel::bounded(1);
            let retries = events.subscribe_types(Scope::Session(session.clone()), &["session.retry.scheduled.1"], move || {
                let _ = wake.try_send(());
            }).unwrap();
            let run = async {
                let mut running = Box::pin(coordinator.run(&session));
                for _ in 0..sends {
                    match futures_util::future::select(running.as_mut(), Box::pin(ready.recv())).await {
                        futures_util::future::Either::Left((result, _)) => return result,
                        futures_util::future::Either::Right((notice, _)) => notice.unwrap(),
                    }
                    let next = retries.next().unwrap().unwrap();
                    assert!(matches!(&next.payload, Payload::Durable(event) if event.type_.as_str() == Some("session.retry.scheduled.1")));
                }
                if sends > 0 {
                    coordinator.request_interrupt(&session, InterruptReason::User).unwrap();
                }
                running.await
            };
            let outcome = exec::timeout(Duration::from_secs(20), run).await;
            coordinator.shutdown().await.unwrap();
            local.shutdown().await;
            drop(unavailable);
            outcome.expect("local request did not settle")
        });
        let outcome = if sends == 0 {
            assert!(
                matches!(result, Err(Error::Runner(ref error)) if error.r#type.as_str() == Some("provider.invalid-request") && error.message.as_str().is_some_and(|message| message.contains("protocol-owned field(s): stream"))),
                "unexpected rejection: {result:?}"
            );
            "failed"
        } else {
            assert!(
                matches!(result, Err(Error::Interrupted(InterruptReason::User))),
                "unexpected settlement: {result:?}"
            );
            "cancelled"
        };
        let observed = std::iter::from_fn(|| observed.try_recv().ok()).collect::<Vec<_>>();
        assert_eq!(observed.len(), sends * 2);
        for pair in observed.as_chunks::<2>().0 {
            assert_eq!(pair[0].phase, AttemptPhase::Started);
            assert_eq!(pair[1].phase, AttemptPhase::Failed);
            assert!(pair[1].status.is_none());
        }
        let log = service.log(&session, None, 128).unwrap();
        let entries = |name: &str| {
            log.events
                .iter()
                .filter(|entry| entry.event.0.event_type.as_str() == Some(name))
                .collect::<Vec<_>>()
        };
        assert_eq!(entries("session.step.started").len(), 1);
        assert_eq!(entries("session.step.failed").len(), 1);
        assert!(entries("session.step.ended").is_empty());
        assert_eq!(entries("session.retry.scheduled").len(), sends);
        let requests = entries("session.provider.request.recorded");
        assert_eq!(requests.len(), 1, "one request per Step");
        let entry = requests[0];
        assert_eq!(entry.version, 3);
        let fields = &entry.event.0.data.0;
        let field = |name: &str| {
            fields
                .get(&name.into())
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        assert_eq!(field("source"), &JsonValue::String("step".into()));
        assert_eq!(field("outcome"), &JsonValue::String(outcome.into()));
        assert_eq!(field("measurementVersion"), &JsonValue::Number(2.0));
        assert_eq!(field("attempts"), &JsonValue::Number(sends as f64));
        assert_eq!(field("usageReported"), &JsonValue::Bool(false));
        for name in ["reportedAttempts", "pricedAttempts"] {
            assert_eq!(field(name), &JsonValue::Number(0.0));
        }
        for name in ["cost", "knownCost"] {
            assert!(fields.get(&name.into()).is_none(), "unexpected {name}");
        }
        let JsonValue::Array(exposures) = field("exposures") else {
            panic!("missing attempt evidence")
        };
        assert_eq!(exposures.len(), sends);
        for (index, exposure) in exposures.iter().enumerate() {
            let JsonValue::Object(context) = exposure else {
                panic!("missing attempt context")
            };
            assert_eq!(
                context.get(&"attempt".into()),
                Some(&JsonValue::Number((index + 1) as f64))
            );
            assert!(context.get(&"recall".into()).is_none());
            assert!(context.get(&"harness".into()).is_none());
            assert_eq!(
                context.get(&"withheld".into()),
                Some(&JsonValue::Number(0.0))
            );
            assert_eq!(
                context.get(&"dropped".into()),
                Some(&JsonValue::Number(0.0))
            );
            assert_eq!(
                context.len(),
                3,
                "unconfirmed transport must not claim context"
            );
        }
        let JsonValue::String(id) = field("id") else {
            panic!("missing request identity")
        };
        let expected = vec![
            Value::BigInt(2),
            Value::BigInt(0),
            Value::BigInt(0),
            Value::Null,
            Value::Text(stringify_json(field("exposures"))),
            Value::BigInt(sends as i64),
            Value::Null,
            Value::Text(outcome.into()),
        ];
        let stored = store
            .snapshot()
            .unwrap()
            .get::<EventTable>(&key(entry.event.0.id.as_lossless().as_str().unwrap()))
            .unwrap()
            .unwrap();
        store
            .submit(move |tx| projector::fold(tx, &stored))
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(count::<resources::RequestTable>(&store), 1);
        assert_eq!(count::<resources::UsageAnalyticsRequestTable>(&store), 1);
        Recorded {
            store,
            session,
            observed,
            id: id.clone(),
            expected,
            directory,
        }
    }

    const COLUMNS: [&str; 8] = [
        "measurement_version",
        "reported_attempts",
        "priced_attempts",
        "known_cost",
        "exposures",
        "attempts",
        "cost",
        "outcome",
    ];
    const TABLES: [&str; 2] = ["session_provider_request", "usage_analytics_request"];

    fn projections(store: &Store, id: &LosslessString, expected: &[Value], deleted: bool) {
        let identity = key(id.as_str().unwrap());
        let mut missing = Vec::new();
        for name in TABLES {
            let source = analytics::reports::SOURCES
                .iter()
                .find(|source| source.name == name)
                .unwrap();
            let row = (source.load)(&store.snapshot().unwrap(), &identity).unwrap();
            if deleted && name == TABLES[0] {
                assert!(row.is_none());
                continue;
            }
            let row = row.unwrap();
            assert_eq!(row.identity, identity);
            for (column, wanted) in COLUMNS.into_iter().zip(expected) {
                if let Some(index) = source.columns.iter().position(|item| item.name == column) {
                    assert_eq!(&row.values[index], wanted, "{name}.{column}");
                } else {
                    missing.push((name, column));
                }
            }
        }
        assert!(missing.is_empty(), "lost request measurements: {missing:?}");
        let rows = store.analytics().unwrap().report([
            "SELECT measurement_version, reported_attempts, priced_attempts, known_cost, exposures, attempts, cost, outcome FROM session_provider_request",
            "SELECT measurement_version, reported_attempts, priced_attempts, known_cost, exposures, attempts, cost, outcome FROM usage_analytics_request",
        ].into_iter().map(|sql| analytics::Query { sql, parameters: Vec::new(), max_rows: 2 }).collect()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].len(), usize::from(!deleted));
        if !deleted {
            assert_eq!(rows[0][0], expected);
        }
        assert_eq!(rows[1].len(), 1);
        assert_eq!(rows[1][0], expected);
    }

    #[test]
    fn historical_reprojection_never_restores_opt_in_latency_without_its_consent_period() {
        use ycoding_core::{session::retention::Settings, telemetry};
        use ycoding_schema::telemetry::{ConsentInput, NoticeVersion};
        use ycoding_store::{project::ProjectTable, session::SessionTable};
        let enable = |store: &Store| {
            let telemetry = telemetry::Service::new(store.client(), Arc::new(Settings::default));
            compio::runtime::Runtime::new()
                .unwrap()
                .block_on(telemetry.set_consent(ConsentInput {
                    enabled: true,
                    notice_version: NoticeVersion,
                }))
                .unwrap()
                .decided_at
                .get()
        };
        let run = record_with(1, |store| {
            enable(store);
        });
        let snapshot = run.store.snapshot().unwrap();
        let identity = key(run.id.as_str().unwrap());
        let original = snapshot
            .get::<resources::RequestTable>(&identity)
            .unwrap()
            .unwrap();
        assert!(
            original
                .timing
                .as_ref()
                .unwrap()
                .domain()
                .unwrap()
                .total_ms
                .is_some()
        );
        let session = snapshot
            .get::<SessionTable>(&key(run.session.as_lossless().as_str().unwrap()))
            .unwrap()
            .unwrap();
        let project = snapshot
            .get::<ProjectTable>(&key(session.project_id.as_str().unwrap()))
            .unwrap()
            .unwrap();
        let event = snapshot
            .scan::<EventTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 128)
            .unwrap()
            .into_iter()
            .find(|event| event.type_.as_str() == Some("session.provider.request.recorded.3"))
            .unwrap();
        drop(snapshot);
        for reenabled in [false, true] {
            let store = Store::disposable(
                Options::core(),
                native::catalog(native::DatabaseKind::Core),
                Metadata::new(entropy(), 1),
            )
            .unwrap();
            if reenabled {
                assert!(enable(&store) > original.time_created);
            }
            let (project, session, event) = (project.clone(), session.clone(), event.clone());
            store
                .submit(move |tx| {
                    ProjectTable::insert(tx, &project)?;
                    SessionTable::insert(tx, &session)?;
                    projector::fold(tx, &event)?;
                    projector::fold(tx, &event)
                })
                .unwrap()
                .wait()
                .unwrap();
            let snapshot = store.snapshot().unwrap();
            let current = snapshot
                .get::<resources::RequestTable>(&identity)
                .unwrap()
                .unwrap();
            let retained = snapshot
                .get::<resources::UsageAnalyticsRequestTable>(&identity)
                .unwrap()
                .unwrap();
            assert_eq!(current.measurement(), original.measurement());
            assert_eq!(retained.measurement(), original.measurement());
            assert_eq!(current.attempts, 1);
            assert!(
                current.timing.is_none() && retained.timing.is_none(),
                "opt-in timing returned on re-projection (later consent: {reenabled})"
            );
            drop(snapshot);
            store.shutdown().unwrap();
        }
    }

    #[test]
    fn late_publication_cannot_commit_earlier_opt_in_latency_after_revocation() {
        use ycoding_core::{session::retention::Settings, telemetry};
        use ycoding_schema::telemetry::{ConsentInput, NoticeVersion};
        let decide = |store: &Store, enabled| {
            let telemetry = telemetry::Service::new(store.client(), Arc::new(Settings::default));
            compio::runtime::Runtime::new()
                .unwrap()
                .block_on(telemetry.set_consent(ConsentInput {
                    enabled,
                    notice_version: NoticeVersion,
                }))
                .unwrap()
        };
        let run = record_with(1, |store| {
            decide(store, true);
        });
        let event = run
            .store
            .snapshot()
            .unwrap()
            .scan::<EventTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 128)
            .unwrap()
            .into_iter()
            .find(|event| event.type_.as_str() == Some("session.provider.request.recorded.3"))
            .unwrap();
        let JsonValue::Object(data) = &event.data else {
            panic!("missing payload")
        };
        assert!(data.get(&"timing".into()).is_some());
        decide(&run.store, false);
        let service = Service::new(run.store.client());
        let id = event::Id::create(&mut Default::default(), WallClock.now() as f64, entropy())
            .unwrap()
            .into_lossless();
        let late = compio::runtime::Runtime::new()
            .unwrap()
            .block_on(service.publish(NewEvent {
                id,
                aggregate_id: event.aggregate_id,
                created: event.created,
                type_: event.type_,
                data: event.data,
            }))
            .unwrap();
        let JsonValue::Object(fields) = &late.data else {
            panic!("missing durable payload")
        };
        assert!(
            fields.get(&"timing".into()).is_none(),
            "late event retained disabled latency"
        );
        let row = run
            .store
            .snapshot()
            .unwrap()
            .get::<resources::RequestTable>(&key(run.id.as_str().unwrap()))
            .unwrap()
            .unwrap();
        assert_eq!(row.attempts, 1);
    }

    #[test]
    fn local_rejection_retains_zero_sends_without_inventing_usage_or_cost() {
        let run = record(0);
        let _reports = report_support::start(run.store.client());
        projections(&run.store, &run.id, &run.expected, false);
    }

    #[test]
    fn refused_transport_retains_one_unknown_attempt_across_reopen_and_removal() {
        removal_after_reopen(true);
    }

    #[test]
    fn cold_mirror_fences_reports_until_removal_has_been_purged() {
        removal_after_reopen(false);
    }

    fn removal_after_reopen(ready: bool) {
        let run = record(1);
        run.store.shutdown().unwrap();
        let store = Store::open(
            run.directory.0.join("core.redb"),
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
        )
        .unwrap();
        let _reports = report_support::start(store.client());
        if ready {
            projections(&store, &run.id, &run.expected, false);
        }
        let fence = store.snapshot().unwrap().analytics_privacy_fence().unwrap();
        assert!(store.client().analytics_privacy_current(&fence));
        let service = Service::new(store.client());
        let runtime = compio::runtime::Runtime::new().unwrap();
        assert_eq!(
            runtime.block_on(service.remove(&run.session)).unwrap(),
            [run.session]
        );
        assert!(!store.client().analytics_privacy_current(&fence));
        let visibility = super::analytics_count(&store);
        if ready {
            assert_eq!(visibility.unwrap(), Value::BigInt(1));
            projections(&store, &run.id, &run.expected, true);
        } else {
            assert!(
                matches!(visibility, Err(analytics::Error::Privacy)),
                "expected pending privacy fence; observed {visibility:?}"
            );
        }
        store.analytics().unwrap().purge().unwrap();
        projections(&store, &run.id, &run.expected, true);
    }

    #[test]
    fn physical_retries_share_the_durable_request_id_without_counting_a_scheduled_retry() {
        let run = record(2);
        assert!(
            run.observed
                .iter()
                .all(|attempt| attempt.request_id == run.id),
            "physical attempt identity differs from durable request"
        );
    }

    #[test]
    fn feature_publication_keeps_local_rejection_separate_from_transport() {
        feature_receipt(record(0), 0);
    }

    #[test]
    fn feature_publication_revokes_deleted_session_details_and_keeps_backend_accounting() {
        use ycoding_core::usage_view;
        let run = record(1);
        let client = run.store.client();
        let _reports = report_support::start(client.clone());
        let sessions = Service::new(client.clone());
        let views = usage_view::Service::new(sessions.clone(), None);
        let handle = client.analytics().unwrap();
        let publish = || {
            while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
            while ycoding_store::usage_cells::consume(&client)
                .unwrap()
                .position
                .behind()
                > 0
            {}
            while handle.maintain().unwrap() == analytics::Maintenance::Pending {}
            assert!(views.publish().unwrap());
            handle.prepare_presentations().unwrap();
            let summary = views.read_prepared(&[]).unwrap().unwrap();
            let features = views.features(&summary.revision).unwrap();
            assert_eq!(features.revision, summary.revision);
            let provider = features
                .rows
                .iter()
                .find(|row| row.id.as_str() == Some("service.provider"))
                .unwrap();
            assert_eq!(summary.summary.logical.get(), 1);
            assert_eq!(summary.summary.physical.get(), 1);
            assert_eq!(provider.logical, Some(summary.summary.logical));
            assert_eq!(provider.physical, Some(summary.summary.physical));
            features
        };
        let before = publish();
        assert!(
            before
                .rows
                .iter()
                .any(|r| r.id.as_str() == Some("run.admission"))
        );
        assert!(before.rows.iter().any(|r| r.route.is_some()));
        let runtime = compio::runtime::Runtime::new().unwrap();
        assert_eq!(
            runtime.block_on(sessions.remove(&run.session)).unwrap(),
            [run.session]
        );
        assert!(views.features(&before.revision).is_none());
        run.store.analytics().unwrap().purge().unwrap();
        let after = publish();
        assert_ne!(before.revision, after.revision);
        assert!(views.features(&before.revision).is_none());
        assert!(
            after
                .rows
                .iter()
                .all(|r| r.id.as_str() != Some("run.admission") && r.route.is_none())
        );
    }

    #[test]
    fn feature_publication_keeps_failed_attempts_and_unknown_exposures_after_restart() {
        let mut run = record(2);
        run.store.shutdown().unwrap();
        run.store = Store::open(
            run.directory.0.join("core.redb"),
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
        )
        .unwrap();
        feature_receipt(run, 2);
    }

    fn feature_receipt(run: Recorded, sends: usize) {
        use ycoding_core::{usage_dashboard, usage_view};
        use ycoding_schema::{DomainDecode, DomainEncode, usage_dashboard as domain};

        let client = run.store.client();
        let _reports = report_support::start(client.clone());
        let views = usage_view::Service::new(Service::new(client.clone()), None);
        let service = usage_dashboard::Service::new(
            views.clone(),
            generation_activity::Service::new(WallClock.now(), WallClock.nanos()),
            Arc::new(|| (WallClock.now(), WallClock.nanos())),
        );
        let input = domain::Input::decode(&parse_json("{}").unwrap()).unwrap();
        let handle = client.analytics().unwrap();
        while !ycoding_store::usage_cells::maintain(&client).unwrap() {}
        while ycoding_store::usage_cells::consume(&client)
            .unwrap()
            .position
            .behind()
            > 0
        {}
        while handle.maintain().unwrap() == analytics::Maintenance::Pending {}
        assert!(views.publish().unwrap());
        handle.prepare_presentations().unwrap();
        let read = || service.read(domain::Quota::Preparing, &input);
        let first = read();
        let domain::Info::Ready(ready) = &first else {
            panic!("Usage not published")
        };
        assert_eq!(ready.summary.logical.get(), 1);
        assert_eq!(ready.summary.physical.get(), sends as i64);
        let JsonValue::Object(data) = first.encode() else {
            panic!("dashboard not encoded")
        };
        let Some(JsonValue::Object(features)) = data.get(&"features".into()) else {
            panic!("missing prepared feature evidence for a real local request");
        };
        assert_eq!(
            features.get(&"revision".into()),
            Some(&ready.revision.encode())
        );
        assert_eq!(
            features.get(&"legacy".into()),
            Some(&JsonValue::Number(0.0))
        );
        assert_eq!(
            features.get(&"unknown".into()),
            Some(&JsonValue::Number(sends as f64))
        );
        let Some(JsonValue::Array(rows)) = features.get(&"rows".into()) else {
            panic!("feature rows missing")
        };
        let ids = rows
            .iter()
            .filter_map(|row| match row {
                JsonValue::Object(row) => row.get(&"id".into()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(ids.contains(&&"run.step".encode()));
        assert!(!ids.contains(&&"inference.session".encode()));
        let admission = rows
            .iter()
            .find_map(|row| match row {
                JsonValue::Object(row)
                    if row.get(&"id".into()) == Some(&"run.admission".encode()) =>
                {
                    Some(row)
                }
                _ => None,
            })
            .expect("missing promotion evidence for the local input");
        for key in ["observations", "verified"] {
            assert_eq!(admission.get(&key.into()), Some(&JsonValue::Number(1.0)));
        }
        assert!(admission.get(&"costPerVerified".into()).is_none());
        for id in ["service.provider", "service.recall", "service.harness"] {
            let mut selected = rows.iter().filter_map(|row| match row {
                JsonValue::Object(row) if row.get(&"id".into()) == Some(&id.encode()) => Some(row),
                _ => None,
            });
            let row = selected.next().unwrap_or_else(|| panic!("missing {id}"));
            assert!(selected.next().is_none(), "duplicate {id}");
            let number = |key: &str, expected: usize| {
                assert_eq!(
                    row.get(&key.into()),
                    Some(&JsonValue::Number(expected as f64)),
                    "{id}: {key}"
                );
            };
            if id == "service.provider" {
                number("logical", 1);
                number("physical", sends);
                number("failed", usize::from(sends == 0));
                number("cancelled", usize::from(sends > 0));
                number("reported", 0);
                number("priced", 0);
            } else {
                number("observations", sends);
                number("unknown", sends);
                number("exposed", 0);
            }
            for key in [
                "verified",
                "knownCost",
                "costPerVerified",
                "tokens",
                "cacheReadTokens",
                "cacheWriteTokens",
                "effect",
                "arms",
                "p95Ms",
            ] {
                assert!(row.get(&key.into()).is_none(), "{id} fabricated {key}");
            }
        }
        let encoded = stringify_json(data.get(&"features".into()).unwrap());
        for private in [
            run.id.as_str().unwrap(),
            run.session.as_lossless().as_str().unwrap(),
            run.directory.0.to_str().unwrap(),
            "127.0.0.1",
            "Is the local provider available?",
            "promptCacheKey",
            "connectionIdentityDigest",
        ] {
            assert!(
                !encoded.contains(private),
                "feature report included private source data"
            );
        }
        assert_eq!(domain::Info::decode(&first.encode()).unwrap(), first);
        assert!(views.publish().unwrap());
        handle.prepare_presentations().unwrap();
        let JsonValue::Object(next) = read().encode() else {
            panic!("dashboard unavailable")
        };
        assert_eq!(next.get(&"features".into()), data.get(&"features".into()));
        assert_eq!(count::<resources::RequestTable>(&run.store), 1);
        assert_eq!(
            count::<resources::UsageAnalyticsRequestTable>(&run.store),
            1
        );
    }
}
