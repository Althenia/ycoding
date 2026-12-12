use std::sync::Arc;
use ycoding_core::{
    coordination::{self, Service as Coordination},
    event_feed::Feed,
    job,
    session::{
        execution::{Execution, Locations, Runner},
        run_coordinator::{DrainRequest, Error, RunFuture},
        store::Service,
    },
};
use ycoding_schema::{ObjectEncoder, coordination as c, session};
use ycoding_store::{
    Client, Metadata, Options, Store, native,
    session::{self as tables, SessionTable},
};

#[path = "session_support/record.rs"]
mod support;

const UPDATED: i64 = 1_000;
const STARTED: i64 = 61_000;
const STEPPED: i64 = 1_861_000;

fn id(text: &str) -> session::Id {
    session::Id::new(text).unwrap()
}

struct Controls;

impl coordination::runtime::Decisions for Controls {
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
        Box::pin(async { Err(coordination::Error::refused("No decision is pending")) })
    }

    fn escalate(
        &self,
        _: coordination::runtime::DecisionEscalateInput,
    ) -> coordination::runtime::Future<'_, coordination::runtime::DecisionEscalateResult> {
        Box::pin(async { Err(coordination::Error::refused("No decision is pending")) })
    }
}

struct Idle;

impl Runner for Idle {
    fn drain(&self, _: DrainRequest) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
}

struct Placement;

impl Locations for Placement {
    fn get(&self, _: &session::Info) -> Result<Arc<dyn Runner>, Error> {
        Ok(Arc::new(Idle))
    }
}

async fn append(client: &Client, member: &session::Id, name: &str, kind: &str, created: i64) {
    let request = tables::NewEvent {
        id: name.into(),
        aggregate_id: member.as_lossless().clone(),
        created,
        type_: kind.into(),
        data: ObjectEncoder::new().field("sessionID", member).finish(),
    };
    client
        .submit(move |tx| tables::append(tx, &request, None).map(|_| ()))
        .unwrap()
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_last_activity_follows_its_newest_session_event_after_the_row_update() {
    let store = Store::disposable(
        Options::core(),
        native::catalog(native::DatabaseKind::Core),
        Metadata::new([9; 16], 1),
    )
    .unwrap();
    let client = store.client();
    client
        .submit(|tx| {
            ycoding_store::project::ProjectTable::insert(
                tx,
                &ycoding_store::project::Project {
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
            )?;
            for name in ["ses_master", "ses_alpha", "ses_quiet"] {
                let mut row = support::record(name);
                row.time_updated = UPDATED;
                SessionTable::insert(tx, &row)?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let feed = Feed::attach(&client);
    let coordination = Coordination::new(client.clone(), feed);
    let group = coordination
        .create(c::CreateInput {
            name: "Activity".into(),
            master_session_id: id("ses_master"),
            member_session_ids: vec![id("ses_alpha"), id("ses_quiet")],
        })
        .await
        .unwrap();
    let sessions = Service::new(client.clone());
    let jobs = job::Jobs::new();
    let execution =
        Execution::install(sessions.clone(), Arc::new(Placement), jobs.clone(), None).unwrap();
    let runtime = coordination::runtime::Runtime::new(coordination::runtime::Options {
        coordination,
        sessions,
        execution,
        decisions: Arc::new(Controls),
        jobs,
        validate_model: Arc::new(|_, _| {
            Box::pin(async { Err(coordination::Error::refused("no model validation")) })
        }),
        model_services: Arc::new(|_| {
            Box::pin(async { Err(coordination::Error::refused("no model services")) })
        }),
        creator: None,
    });
    let alpha = id("ses_alpha");
    append(
        &client,
        &alpha,
        "evt_alpha_started",
        "session.execution.started.1",
        STARTED,
    )
    .await;
    append(
        &client,
        &alpha,
        "evt_alpha_step",
        "session.step.ended.1",
        STEPPED,
    )
    .await;

    let info = runtime.get(&group.id).await.unwrap();
    let roster = runtime.roster(&id("ses_master")).await.unwrap();
    for (label, members) in [("get", info.members), ("roster", roster.members)] {
        let activity = |name: &str| {
            members
                .iter()
                .find(|member| member.session_id == id(name))
                .unwrap()
                .last_activity
                .get()
        };
        assert_eq!(
            activity("ses_alpha"),
            STEPPED,
            "{label}: an executing member reports its newest Session event, not the row update"
        );
        assert_eq!(
            activity("ses_quiet"),
            UPDATED,
            "{label}: a member without events reports its row update"
        );
    }
}
