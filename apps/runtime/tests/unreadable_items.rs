use redb::{Database, TableDefinition};
use std::{ops::Bound, path::PathBuf, sync::Arc};
use ycoding_core::ycoding_schema::{
    JsonValue, LosslessString, coordination as c, parse_json, provider,
};
use ycoding_core::{
    coordination,
    event_feed::Feed,
    job,
    mcp_events::{self, secret_box::SecretBox},
    model_incident, session,
    session::{
        execution::{Execution, Locations, Runner},
        run_coordinator::{DrainRequest, Error, RunFuture},
    },
    usage_view,
    ycoding_store::{
        self, Metadata, Options, Store, TableSpec, mcp_events::OutboxTable,
        model_incident::IncidentTable, native, project, session as tables,
    },
};

#[path = "../../core/tests/report_support/prepared.rs"]
mod prepared_support;
#[path = "../../core/tests/report_support/mod.rs"]
mod report_support;

struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("ycoding-unreadable-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn store(&self) -> PathBuf {
        self.0.join("core.redb")
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn s(value: &str) -> LosslessString {
    value.into()
}

fn catalog() -> ycoding_store::Catalog {
    native::catalog(native::DatabaseKind::Core)
}

fn create(
    directory: &Directory,
    seed: impl FnOnce(&mut ycoding_store::Write<'_>) -> Result<(), ycoding_store::Error>
    + Send
    + 'static,
) -> Store {
    let store = Store::initialize(
        directory.store(),
        Options::core(),
        catalog(),
        Metadata::new([61; 16], 1),
    )
    .unwrap();
    store.submit(seed).unwrap().wait().unwrap();
    store
}

fn reopen_with_cut_record<T: TableSpec>(
    directory: &Directory,
    store: Store,
    wanted: impl Fn(&T::Record) -> bool,
) -> Store {
    let key = store
        .snapshot()
        .unwrap()
        .scan_each::<T>(Bound::Unbounded, Bound::Unbounded, 100)
        .unwrap()
        .into_iter()
        .find(|(_, row)| row.as_ref().is_ok_and(&wanted))
        .map(|(key, _)| key)
        .unwrap();
    drop(store);
    let database = Database::open(directory.store()).unwrap();
    let write = database.begin_write().unwrap();
    write
        .open_table(TableDefinition::<&[u8], &[u8]>::new(T::NAME))
        .unwrap()
        .insert(key.as_slice(), [1u8, 9, 9].as_slice())
        .unwrap();
    write.commit().unwrap();
    drop(database);
    Store::open(directory.store(), Options::core(), catalog()).unwrap()
}

fn project(id: &str) -> project::Project {
    project::Project {
        id: s(id),
        worktree: s(&format!("/{id}")),
        vcs: None,
        name: None,
        icon_url: None,
        icon_url_override: None,
        icon_color: None,
        time_created: 0,
        time_updated: 0,
        time_initialized: None,
        sandboxes: vec![],
        commands: None,
    }
}

fn session_row(id: &str) -> tables::Session {
    tables::Session {
        id: s(id),
        project_id: s("prj_one"),
        workspace_id: None,
        parent_id: None,
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: s("/prj_one"),
        path: None,
        title: s(id),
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
    }
}

#[test]
fn an_unreadable_event_is_left_out_of_a_durable_resume() {
    let directory = Directory::new("events");
    let store = create(&directory, |tx| {
        ["evt_0", "evt_1", "evt_2"].iter().try_for_each(|id| {
            tables::append(
                tx,
                &tables::NewEvent {
                    id: s(id),
                    aggregate_id: s("ses_one"),
                    created: 5,
                    type_: s("session.renamed.1"),
                    data: parse_json(r#"{"sessionID":"ses_one"}"#).unwrap(),
                },
                None,
            )
            .map(drop)
        })
    });
    let store = reopen_with_cut_record::<tables::EventTable>(&directory, store, |row| row.seq == 1);
    let feed = Feed::attach(&store.client());
    let id = ycoding_core::ycoding_schema::session::Id::new("ses_one").unwrap();
    let (_, durable) = feed.subscribe_durable_session(id, || {}).unwrap();

    let read = durable
        .page(-1, 10)
        .unwrap()
        .iter()
        .map(|event| event.seq)
        .collect::<Vec<_>>();

    assert_eq!(read, [0, 2]);
}

#[compio::test]
async fn an_unreadable_incident_is_left_out_of_recent_incidents() {
    let directory = Directory::new("incidents");
    let store = create(&directory, |tx| {
        ["inc_one", "inc_two"].iter().try_for_each(|id| {
            IncidentTable::insert(
                tx,
                &ycoding_store::model_incident::Incident {
                    id: s(id),
                    time_created: 1,
                    kind: s("fallback"),
                    provider_id: s("openai"),
                    model_id: s("gpt"),
                    variant: None,
                    profile: None,
                    agent: s("build"),
                    project_id: s("prj_one"),
                    session_id: s("ses_one"),
                    request_id: None,
                    category: s("rate_limit"),
                    rule_ids: tables::Document::new(JsonValue::Array(vec![])).unwrap(),
                    target: Some(
                        tables::Document::new(
                            parse_json(r#"{"id":"mini","providerID":"openai"}"#).unwrap(),
                        )
                        .unwrap(),
                    ),
                    decided_by: None,
                },
            )
        })
    });
    let store =
        reopen_with_cut_record::<IncidentTable>(&directory, store, |row| row.id == s("inc_one"));

    let recent = model_incident::Service::new(store.client())
        .recent(
            model_incident::RecentInput {
                provider: provider::Id(s("openai")),
                model: s("gpt"),
                agent: None,
                limit: None,
            },
            |_| async { false },
        )
        .await
        .unwrap();

    assert_eq!(recent.items.len(), 1);
}

#[test]
fn an_unreadable_project_is_left_out_of_the_project_list() {
    let directory = Directory::new("coordination");
    let store = create(&directory, |tx| {
        project::ProjectTable::insert(tx, &project("prj_one"))?;
        [("cgrp_one", "ses_one"), ("cgrp_two", "ses_two")]
            .iter()
            .try_for_each(|(group, master)| {
                tables::SessionTable::insert(tx, &session_row(master))?;
                ycoding_store::coordination::GroupTable::insert(
                    tx,
                    &ycoding_store::coordination::Group {
                        id: s(group),
                        name: s(group),
                        revision: 0,
                        master_session_id: s(master),
                        concurrency: None,
                        delegated_decisions: None,
                        time_created: 1,
                        time_updated: 1,
                        outcome: None,
                    },
                )
            })
    });
    let store = reopen_with_cut_record::<ycoding_store::coordination::GroupTable>(
        &directory,
        store,
        |row| row.id == s("cgrp_one"),
    );
    let client = store.client();

    let groups = coordination::Service::new(client.clone(), Feed::attach(&client))
        .list()
        .unwrap();

    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].id.as_lossless(), &s("cgrp_two"));
}

struct Unused;

impl mcp_events::Authorization for Unused {
    fn capabilities(&self, _: mcp_events::Cancellation) -> mcp_events::ResultFuture<'_, bool> {
        unreachable!("restart reconciliation asks for no capability")
    }

    fn resolve(
        &self,
        _: ycoding_core::ycoding_schema::mcp_events::RequestContext,
        _: mcp_events::Cancellation,
    ) -> mcp_events::ResultFuture<'_, mcp_events::Grant> {
        unreachable!("restart reconciliation resolves no grant")
    }

    fn check(
        &self,
        _: ycoding_core::ycoding_schema::mcp_events::Principal,
        _: mcp_events::Cancellation,
    ) -> mcp_events::ResultFuture<'_, mcp_events::Permit> {
        unreachable!("restart reconciliation checks no permit")
    }
}

impl mcp_events::Transport for Unused {
    fn send(
        &self,
        _: mcp_events::HttpRequest,
        _: mcp_events::Cancellation,
    ) -> mcp_events::ResultFuture<'_, mcp_events::HttpResponse> {
        unreachable!("restart reconciliation sends nothing")
    }
}

#[compio::test]
async fn an_unreadable_outbox_record_does_not_stop_restart_reconciliation() {
    let directory = Directory::new("mcp");
    let store = create(&directory, |tx| {
        [1, 2].iter().try_for_each(|seq| {
            OutboxTable::insert(
                tx,
                &ycoding_store::mcp_events::Outbox {
                    seq: *seq,
                    id: s(&format!("evt_{seq}")),
                    subscription_id: s("sub_one"),
                    dedupe_key: s(&format!("key_{seq}")),
                    name: s("session.completed"),
                    session_id: s("ses_one"),
                    root_session_id: s("ses_one"),
                    state: s("completed"),
                    request_id: None,
                    item_id: None,
                    task_id: None,
                    category: None,
                    reason: None,
                    time_created: 1,
                    attempts: 0,
                    next_attempt_at: 1,
                    delivered_at: None,
                    dead: 0,
                },
            )
        })
    });
    let store = reopen_with_cut_record::<OutboxTable>(&directory, store, |row| row.seq == 1);
    let service = mcp_events::Service::new(mcp_events::Dependencies {
        store: store.client(),
        authorization: Arc::new(Unused),
        transport: Arc::new(Unused),
        secrets: mcp_events::Secrets::Memory(Arc::new(SecretBox::new([9; 32]))),
        clock: Arc::new(|| 2),
    });

    service.reconcile().await.unwrap();
}

#[test]
fn an_unreadable_project_record_does_not_stop_the_usage_projection() {
    let directory = Directory::new("usage");
    let store = create(&directory, |tx| {
        ["prj_one", "prj_two"]
            .iter()
            .try_for_each(|id| project::ProjectTable::insert(tx, &project(id)))
    });
    let store = reopen_with_cut_record::<project::ProjectTable>(&directory, store, |row| {
        row.id == s("prj_one")
    });
    let client = store.client();
    let _reports = report_support::start(client.clone());
    let views = usage_view::Service::new(session::store::Service::new(client.clone()), None);

    prepared_support::publish(&client, &views);
}

struct NoDecisions;

impl coordination::runtime::Decisions for NoDecisions {
    fn settings(&self) -> coordination::runtime::Future<'_, c::Settings> {
        Box::pin(async {
            Ok(c::Settings {
                enabled: false,
                categories: vec![],
                actions: None,
                resources: None,
                expires_at: None,
            })
        })
    }

    fn pending(
        &self,
        _: coordination::runtime::PendingInput,
    ) -> coordination::runtime::Future<'_, Vec<coordination::runtime::Pending>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn evaluate(
        &self,
        _: coordination::runtime::EvaluateInput,
    ) -> coordination::runtime::Future<'_, coordination::runtime::DecisionResult> {
        unreachable!("a roster evaluates no decision")
    }

    fn escalate(
        &self,
        _: coordination::runtime::DecisionEscalateInput,
    ) -> coordination::runtime::Future<'_, coordination::runtime::DecisionEscalateResult> {
        unreachable!("a roster escalates no decision")
    }
}

struct IdleRunner;

impl Runner for IdleRunner {
    fn drain(&self, _: DrainRequest) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
}

impl Locations for IdleRunner {
    fn get(
        &self,
        _: &ycoding_core::ycoding_schema::session::Info,
    ) -> Result<Arc<dyn Runner>, Error> {
        Ok(Arc::new(IdleRunner))
    }
}

#[compio::test]
async fn an_unreadable_newest_run_record_leaves_the_member_status_to_the_earlier_ones() {
    let directory = Directory::new("member-status");
    let store = create(&directory, |tx| {
        project::ProjectTable::insert(tx, &project("prj_one"))?;
        ["ses_master", "ses_earlier", "ses_hidden"]
            .iter()
            .try_for_each(|id| tables::SessionTable::insert(tx, &session_row(id)))?;
        [
            ("evt_earlier_failed", "ses_earlier"),
            ("evt_earlier_cut", "ses_earlier"),
            ("evt_hidden_cut", "ses_hidden"),
        ]
        .iter()
        .try_for_each(|(id, session)| {
            tables::append(
                tx,
                &tables::NewEvent {
                    id: s(id),
                    aggregate_id: s(session),
                    created: 5,
                    type_: s("session.execution.failed.1"),
                    data: parse_json(&format!(
                        r#"{{"sessionID":"{session}","error":{{"type":"unknown","message":"failed"}}}}"#
                    ))
                    .unwrap(),
                },
                None,
            )
            .map(drop)
        })
    });
    let store = reopen_with_cut_record::<tables::EventTable>(&directory, store, |row| {
        row.id == s("evt_earlier_cut")
    });
    let store = reopen_with_cut_record::<tables::EventTable>(&directory, store, |row| {
        row.id == s("evt_hidden_cut")
    });
    let client = store.client();
    let id = |text: &str| ycoding_core::ycoding_schema::session::Id::new(text).unwrap();
    let coordination = coordination::Service::new(client.clone(), Feed::attach(&client));
    coordination
        .create(c::CreateInput {
            name: "Status".into(),
            master_session_id: id("ses_master"),
            member_session_ids: vec![id("ses_earlier"), id("ses_hidden")],
            outcome: None,
        })
        .await
        .unwrap();
    let sessions = session::store::Service::new(client.clone());
    let jobs = job::Jobs::new();
    let execution =
        Execution::install(sessions.clone(), Arc::new(IdleRunner), jobs.clone(), None).unwrap();
    let runtime = coordination::runtime::Runtime::new(coordination::runtime::Options {
        coordination,
        sessions,
        execution,
        decisions: Arc::new(NoDecisions),
        jobs,
        validate_model: Arc::new(|_, _| {
            Box::pin(async { Err(coordination::Error::refused("no model validation")) })
        }),
        model_services: Arc::new(|_| {
            Box::pin(async { Err(coordination::Error::refused("no model services")) })
        }),
        creator: None,
    });

    let roster = runtime.roster(&id("ses_master")).await.unwrap();

    for member in ["ses_earlier", "ses_hidden"] {
        let state = roster
            .members
            .iter()
            .find(|row| row.session_id == id(member))
            .unwrap()
            .state;
        assert_eq!(state, c::MemberState::Failed, "{member}");
    }
}
