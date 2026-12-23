#[path = "session_flow_support/mod.rs"]
#[allow(dead_code)]
mod session_flow_support;

use futures_channel::oneshot;
use session_flow_support::{
    REJECTED, Reply, Root, TEXT, TOOL, admit, file_store, held_echo, local_clock, record, registry,
    server, server_replies, server_status, session_tools_registry, tool_reply, world,
};
use std::sync::Arc;
use ycoding_core::session::{autonomy, run_coordinator::Coordinator, store::Service};
use ycoding_schema::{parse_json, session};
use ycoding_store::session as store_session;

struct GoalClock {
    time: see::sync::Sender<i64>,
    sleeps: async_channel::Sender<i64>,
    reads: std::sync::OnceLock<async_channel::Sender<i64>>,
}
impl GoalClock {
    fn new() -> (Arc<Self>, async_channel::Receiver<i64>) {
        let (time, _) = see::sync::channel(1);
        let (sleeps, receiver) = async_channel::unbounded();
        (
            Arc::new(Self {
                time,
                sleeps,
                reads: Default::default(),
            }),
            receiver,
        )
    }
    fn advance(&self, millis: i64) {
        self.time.send_modify(|time| *time += millis);
    }
}
impl ycoding_core::session::runner::Clock for GoalClock {
    fn now(&self) -> i64 {
        let now = *self.time.borrow();
        if let Some(reads) = self.reads.get() {
            let _ = reads.try_send(now);
        }
        now
    }
    fn sleep(
        &self,
        millis: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let deadline = self.now() + millis as i64;
        let mut time = self.time.subscribe();
        self.sleeps.try_send(deadline).unwrap();
        Box::pin(async move {
            time.wait_for(|time| *time >= deadline).await.unwrap();
        })
    }
}
async fn bounded<T>(future: impl std::future::Future<Output = T>) -> T {
    ycoding_core::exec::timeout(std::time::Duration::from_secs(20), future)
        .await
        .unwrap()
}
fn goal_id() -> session::Id {
    session::Id::new("ses_one").unwrap()
}
fn goal_state(service: &autonomy::Service) -> autonomy::Goal {
    service.get(&goal_id()).unwrap().goal.unwrap()
}

#[compio::test]
async fn stalled_tool_is_cancelled_while_parallel_sibling_and_matching_retry_complete() {
    bounded(async {
        let root = Root::new();
        let store = file_store(&root);
        let sessions = Service::new(store.client());
        let autonomy = autonomy::Service::new(store.client());
        autonomy.set_goal(&goal_id(), autonomy::Goal::new("Ship the change", None, None)).await.unwrap();
        let tools = session_tools_registry(&store.client());
        let (started, starts) = async_channel::unbounded();
        let (ended, ends) = async_channel::unbounded();
        let registration = tools.register(vec![("hang".into(), Arc::new(ycoding_core::tools::registry::DynamicTool::new("Wait until cancelled", parse_json(r#"{"type":"object"}"#).unwrap(), None, None, move |input, context| {
            let started = started.clone();
            let ended = ended.clone();
            Box::pin(async move {
                if ycoding_schema::stringify_json(&input).contains("release") { return Ok(ycoding_ai::llm::ToolOutput { structured: input, content: Vec::new() }); }
                struct End(async_channel::Sender<()>);
                impl Drop for End { fn drop(&mut self) { self.0.try_send(()).unwrap(); } }
                let _end = End(ended);
                started.try_send(()).unwrap();
                context.cancellation.cancelled().await;
                Err(ycoding_core::tools::registry::Failure::Cancelled)
            })
        }))), ("echo".into(), Arc::new(ycoding_core::tools::registry::DynamicTool::new("Complete independently", parse_json(r#"{"type":"object"}"#).unwrap(), None, None, |input, _| Box::pin(async move { Ok(ycoding_ai::llm::ToolOutput { structured: input, content: Vec::new() }) }))))], ycoding_core::tools::registry::Options::direct()).unwrap();
        let parallel = "data: {\"id\":\"parallel\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_hang\",\"type\":\"function\",\"function\":{\"name\":\"hang\",\"arguments\":\"{}\"}},{\"index\":1,\"id\":\"call_echo\",\"type\":\"function\",\"function\":{\"name\":\"echo\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\ndata: {\"id\":\"parallel\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n";
        let (endpoint, requests, server) = server(vec![parallel, tool_reply("goal", r#"{"action":"complete"}"#), tool_reply("hang", r#"{"label":"release"}"#), tool_reply("goal", r#"{"action":"complete"}"#), TEXT]).await;
        let (clock, _sleeps) = GoalClock::new();
        let coordinator = Coordinator::new(Arc::new(local_clock(&store, &endpoint, tools, clock.clone())));
        admit(&sessions, "ses_one", "start", "Ship it", "steer").await;
        let run = { let coordinator = coordinator.clone(); ycoding_core::exec::spawn(async move { coordinator.run(&goal_id()).await }) };
        starts.recv().await.unwrap();
        loop {
            let messages = ycoding_schema::stringify_json(&ycoding_schema::DomainEncode::encode(&sessions.context(&goal_id()).unwrap()));
            if messages.contains("call_echo") && messages.contains("completed") { break; }
            ycoding_core::exec::yield_now().await;
        }
        clock.advance(601_000);
        run.await.unwrap().unwrap();
        ends.recv().await.unwrap();
        let messages = ycoding_schema::stringify_json(&ycoding_schema::DomainEncode::encode(&sessions.context(&goal_id()).unwrap()));
        assert!(messages.contains("tool.stalled:tool/hang"), "{messages}");
        assert!(messages.contains("its effects are unknown"));
        assert!(messages.contains("Goal completed"));
        let goal = goal_state(&autonomy);
        assert_eq!((goal.status, goal.stalls, goal.no_progress), (autonomy::GoalStatus::Completed, Some(1), 0));
        assert!(goal.failure.is_none());
        let mut count = 0;
        while requests.recv().await.is_ok() { count += 1; }
        assert_eq!(count, 5);
        coordinator.shutdown().await.unwrap();
        server.await.unwrap();
        drop(registration);
    }).await;
}

#[compio::test]
async fn silent_provider_stream_retries_as_a_read_failure_and_clean_step_clears_failure() {
    bounded(async {
        let root = Root::new();
        let store = file_store(&root);
        let sessions = Service::new(store.client());
        let autonomy = autonomy::Service::new(store.client());
        autonomy
            .set_goal(&goal_id(), autonomy::Goal::new("Ship it", None, None))
            .await
            .unwrap();
        let (release, gate) = oneshot::channel();
        let (endpoint, requests, server) =
            server_replies(vec![Reply::Held(gate, TEXT), Reply::Status(200, TEXT)]).await;
        let (clock, sleeps) = GoalClock::new();
        let coordinator = Coordinator::new(Arc::new(local_clock(
            &store,
            &endpoint,
            registry(),
            clock.clone(),
        )));
        admit(&sessions, "ses_one", "start", "Ship it", "steer").await;
        let run = {
            let coordinator = coordinator.clone();
            ycoding_core::exec::spawn(async move { coordinator.run(&goal_id()).await })
        };
        requests.recv().await.unwrap();
        clock.advance(601_000);
        loop {
            if sleeps.recv().await.unwrap() > 601_001 {
                break;
            }
        }
        assert_eq!(goal_state(&autonomy).stalls, Some(1));
        release.send(()).unwrap();
        clock.advance(2_001);
        requests.recv().await.unwrap();
        run.await.unwrap().unwrap();
        let goal = goal_state(&autonomy);
        assert_eq!(
            (goal.stalls, goal.no_progress, goal.status),
            (Some(1), 0, autonomy::GoalStatus::Active)
        );
        assert!(goal.failure.is_none());
        coordinator.shutdown().await.unwrap();
        server.await.unwrap();
    })
    .await;
}

#[compio::test]
async fn waiting_child_and_tool_progress_reset_the_stall_clock_without_owner_failure() {
    bounded(async {
        let root = Root::new();
        let store = file_store(&root);
        let sessions = Service::new(store.client());
        let parent = goal_id();
        let call = ycoding_schema::LosslessString::from("goal-wait-child");
        let launch = ycoding_core::session::orchestration::Launch::new(
            &parent,
            &ycoding_schema::tool_invocation::Source::Assistant(
                ycoding_schema::tool_invocation::AssistantSource {
                    message_id: ycoding_schema::session_message::Id::new("msg_parent").unwrap(),
                    call_id: call.clone(),
                },
            ),
            &call,
        );
        let child = launch.child_id;
        let mut row = record(child.as_lossless().as_str().unwrap());
        row.parent_id = Some(parent.as_lossless().clone());
        store.submit(move |tx| store_session::SessionTable::insert(tx, &row)).unwrap().wait().unwrap();
        for (index, change) in [format!(r#"{{"type":"launched","parentID":"ses_one","parentAssistantMessageID":"msg_parent","toolCallID":"goal-wait-child","inputID":"{}","description":"child","agent":"build","model":{{"providerID":"test","id":"test"}},"promptDigest":"digest","background":true,"delivery":"steer"}}"#, launch.input_id.as_lossless().as_str().unwrap()), r#"{"type":"started"}"#.into()].into_iter().enumerate() {
            sessions.publish(store_session::NewEvent { id: format!("evt_goal_wait_{index}").into(), aggregate_id: child.as_lossless().clone(), created: 20, type_: "session.task.updated.1".into(), data: parse_json(&format!(r#"{{"sessionID":"{}","change":{change}}}"#, child.as_lossless().as_str().unwrap())).unwrap() }).await.unwrap();
        }
        let autonomy = autonomy::Service::new(store.client());
        autonomy
            .set_goal(&parent, autonomy::Goal::new("Ship it", None, None))
            .await
            .unwrap();
        let tools = session_tools_registry(&store.client());
        let goal_tools = tools.materialize(&[]);
        let (started, starts) = async_channel::unbounded();
        let (progress, receive_progress) = oneshot::channel();
        let receive_progress = Arc::new(maitake_sync::Mutex::new(Some(receive_progress)));
        let (progressed, observed_progress) = async_channel::unbounded();
        let registration = tools
            .register(
                vec![(
                    "echo".into(),
                    Arc::new(ycoding_core::tools::registry::DynamicTool::new(
                        "Wait and report progress",
                        parse_json(r#"{"type":"object"}"#).unwrap(),
                        None,
                        None,
                        move |_, context| {
                            let started = started.clone();
                            let progress = receive_progress.clone();
                            let progressed = progressed.clone();
                            Box::pin(async move {
                                started.try_send(()).unwrap();
                                progress.lock().await.take().unwrap().await.unwrap();
                                context
                                    .report(ycoding_core::tools::context::Progress {
                                        structured: Default::default(),
                                        content: Vec::new(),
                                    })
                                    .await;
                                progressed.try_send(()).unwrap();
                                context.cancellation.cancelled().await;
                                Err(ycoding_core::tools::registry::Failure::Cancelled)
                            })
                        },
                    )),
                )],
                ycoding_core::tools::registry::Options::direct(),
            )
            .unwrap();
        let (endpoint, _requests, server) = server(vec![TOOL, TEXT]).await;
        let (clock, sleeps) = GoalClock::new();
        let local = local_clock(&store, &endpoint, tools, clock.clone());
        let coordinator = Coordinator::new(Arc::new(local));
        admit(
            &sessions,
            child.as_lossless().as_str().unwrap(),
            "start",
            "Child work",
            "steer",
        )
        .await;
        let run = {
            let coordinator = coordinator.clone();
            let child = child.clone();
            ycoding_core::exec::spawn(async move { coordinator.run(&child).await })
        };
        starts.recv().await.unwrap();
        let set_task = |state: &str| {
            let state = state.to_owned();
            let child = child.clone();
            store
                .submit(move |tx| {
                    let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(
                        child.as_lossless(),
                    )]);
                    let mut task = tx.get::<store_session::TaskTable>(&key)?.unwrap();
                    task.state = state.into();
                    store_session::TaskTable::put(tx, &task)
                })
                .unwrap()
                .wait()
                .unwrap();
        };
        set_task("waiting");
        let (reads, observed_time) = async_channel::unbounded();
        clock.reads.set(reads).unwrap();
        clock.advance(601_000);
        assert_eq!(observed_time.recv().await.unwrap(), 601_001);
        assert_eq!(observed_time.recv().await.unwrap(), 601_001);
        while let Ok(deadline) = sleeps.try_recv() {
            assert!(deadline <= 601_001);
        }
        assert!(
            autonomy
                .get(&parent)
                .unwrap()
                .goal
                .unwrap()
                .stalls
                .is_none()
        );
        set_task("running");
        clock.advance(300_000);
        progress.send(()).unwrap();
        observed_progress.recv().await.unwrap();
        clock.advance(400_000);
        loop {
            if sleeps.recv().await.unwrap() > 1_301_001 {
                break;
            }
        }
        assert!(
            autonomy
                .get(&parent)
                .unwrap()
                .goal
                .unwrap()
                .stalls
                .is_none()
        );
        clock.advance(201_000);
        run.await.unwrap().unwrap();
        let goal = autonomy.get(&parent).unwrap().goal.unwrap();
        assert_eq!((goal.stalls, goal.no_progress), (Some(1), 0));
        assert!(goal.failure.is_none());
        goal_tools.invoke(
            "goal",
            parse_json(r#"{"action":"complete"}"#).unwrap(),
            ycoding_core::tools::context::Context::new(
                parent.as_lossless().as_str().unwrap(),
                "build",
                "msg_owner",
                "call_goal",
            )
            .unwrap(),
        )
        .await
        .unwrap();
        coordinator.shutdown().await.unwrap();
        server.await.unwrap();
        drop(registration);
    })
    .await;
}

async fn woken_parent(
    id: &str,
    directory: &str,
    still_working: bool,
    replies: Vec<session_flow_support::Reply>,
) -> (
    session::Id,
    async_channel::Receiver<ycoding_schema::JsonValue>,
    ycoding_core::exec::TaskHandle<()>,
) {
    use ycoding_core::session::{execution::ProcessExecution, orchestration};
    let world = world();
    let parent = world.seed(id, directory);
    let (endpoint, requests, server) = session_flow_support::server_replies(replies).await;
    world.place(directory, &endpoint, registry());
    admit(
        &world.sessions,
        id,
        &format!("{id}_start"),
        "Review the work",
        "steer",
    )
    .await;
    world.execution.resume(&parent).await.unwrap();
    world.execution.await_idle(&parent).await;
    requests.recv().await.unwrap();
    let done = world.running_child(&parent, &format!("{id}_done")).await;
    if still_working {
        world.running_child(&parent, &format!("{id}_busy")).await;
    }
    world
        .publish(
            &done,
            "session.task.updated.1",
            r#""change":{"type":"completed","excerpt":"Checkpoint"}"#,
        )
        .await;
    orchestration::Service::new(world.sessions.clone(), Arc::new(ProcessExecution))
        .dispatch_notifications()
        .await
        .unwrap();
    (parent, requests, server)
}

#[compio::test]
async fn a_silent_wake_with_no_work_left_is_recovered_into_text() {
    use session_flow_support::{EMPTY, Reply};
    bounded(async {
        let (parent, requests, _server) = woken_parent(
            "ses_wake_last",
            "/wake-last",
            false,
            vec![
                Reply::Status(200, TEXT),
                Reply::Status(200, EMPTY),
                Reply::Status(200, TEXT),
            ],
        )
        .await;
        requests.recv().await.unwrap();
        requests.recv().await.unwrap();
        world().execution.await_idle(&parent).await;
        assert!(requests.try_recv().is_err());
    })
    .await;
}

#[compio::test]
async fn a_user_message_arriving_during_a_silent_wake_is_answered_with_text() {
    use session_flow_support::{EMPTY, Reply};
    bounded(async {
        let (release, gate) = oneshot::channel();
        let (parent, requests, _server) = woken_parent(
            "ses_wake_user",
            "/wake-user",
            true,
            vec![
                Reply::Status(200, TEXT),
                Reply::Held(gate, EMPTY),
                Reply::Status(200, TEXT),
            ],
        )
        .await;
        requests.recv().await.unwrap();
        admit(
            &world().sessions,
            "ses_wake_user",
            "ses_wake_user_ask",
            "What happened?",
            "steer",
        )
        .await;
        release.send(()).unwrap();
        requests.recv().await.unwrap();
        world().execution.await_idle(&parent).await;
        assert!(requests.try_recv().is_err());
        let history = world().sessions.context(&parent).unwrap();
        let last = history
            .iter()
            .rev()
            .find_map(|item| match item {
                ycoding_schema::session_message::Info::Assistant(reply) => Some(reply),
                _ => None,
            })
            .unwrap();
        assert!(last.content.iter().any(|part| matches!(
            part,
            ycoding_schema::session_message::AssistantContent::Text(_)
        )));
    })
    .await;
}

#[compio::test]
async fn quiet_handback_wakes_once_and_leaves_the_goal_waiting_for_its_supervising_child() {
    use ycoding_core::session::{execution::ProcessExecution, orchestration};
    use ycoding_schema::session_message::Info;
    use ycoding_store::coordination::{Group, GroupTable, Member, MemberTable};

    bounded(async {
        let world = world();
        let parent = world.seed("ses_quiet_parent", "/quiet-parent");
        let (endpoint, requests, _server) = server(vec![
            TEXT,
            session_flow_support::EMPTY,
            session_flow_support::EMPTY,
            session_flow_support::EMPTY,
            session_flow_support::EMPTY,
        ])
        .await;
        world.place("/quiet-parent", &endpoint, registry());
        admit(
            &world.sessions,
            "ses_quiet_parent",
            "quiet_start",
            "Review the work",
            "steer",
        )
        .await;
        world.execution.resume(&parent).await.unwrap();
        world.execution.await_idle(&parent).await;
        requests.try_recv().unwrap();
        let autonomy = autonomy::Service::new(world.client.clone());
        autonomy
            .set_goal(&parent, autonomy::Goal::new("Review the work", None, None))
            .await
            .unwrap();
        let child = world.running_child(&parent, "quiet_child").await;
        let member = world.seed("ses_quiet_member", "/quiet-member");
        let owner = child.as_lossless().clone();
        world
            .client
            .submit(move |tx| {
                GroupTable::insert(
                    tx,
                    &Group {
                        id: "cgrp_quiet".into(),
                        name: "Quiet".into(),
                        revision: 1,
                        master_session_id: "ses_quiet_parent".into(),
                        concurrency: None,
                        delegated_decisions: None,
                        time_created: 1,
                        time_updated: 1,
                        outcome: None,
                    },
                )?;
                MemberTable::insert(
                    tx,
                    &Member {
                        group_id: "cgrp_quiet".into(),
                        session_id: member.as_lossless().clone(),
                        owner_session_id: Some(owner),
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        world
            .publish(
                &child,
                "session.task.updated.1",
                r#""change":{"type":"completed","excerpt":"Checkpoint"}"#,
            )
            .await;
        let notices =
            orchestration::Service::new(world.sessions.clone(), Arc::new(ProcessExecution));
        notices.dispatch_notifications().await.unwrap();
        requests.recv().await.unwrap();
        world.execution.await_idle(&parent).await;
        assert_eq!(notices.dispatch_notifications().await.unwrap(), 0);
        let history = world.sessions.context(&parent).unwrap();
        let updates = history
            .iter()
            .filter_map(|item| match item {
                Info::Synthetic(update) => Some(update),
                _ => None,
            })
            .collect::<Vec<_>>();
        let source = ycoding_schema::JsonValue::String("subagent_notification".into());
        let (notices_seen, views): (Vec<_>, Vec<_>) = updates.into_iter().partition(|update| {
            update
                .metadata
                .as_ref()
                .is_some_and(|metadata| metadata.get(&"source".into()) == Some(&source))
        });
        assert_eq!(notices_seen.len(), 1);
        assert_eq!(
            notices_seen[0]
                .metadata
                .as_ref()
                .unwrap()
                .get(&"type".into()),
            Some(&ycoding_schema::JsonValue::String("handback".into()))
        );
        assert_eq!(views.len(), 2);
        assert!(views.iter().all(|view| {
            view.description
                .as_ref()
                .is_some_and(|description| description.as_str() == Some("TeamView update"))
        }));
        let goal = autonomy.get(&parent).unwrap().goal.unwrap();
        assert_eq!(
            (goal.phase(), goal.wait),
            (
                autonomy::GoalPhase::Waiting,
                Some(autonomy::GoalWait::Child)
            )
        );
        assert!(goal.failure.is_none() && goal.rework.is_none());
        assert_eq!((goal.iteration, goal.no_progress), (0, 0));
        assert!(!world.steers.requests.lock().unwrap().contains_key(&parent));
        assert!(requests.try_recv().is_err());
    })
    .await;
}

#[compio::test]
async fn quiet_progress_during_a_user_request_cannot_reset_text_only_recovery() {
    use session_flow_support::{EMPTY, local, request};
    bounded(async {
        let root = Root::new();
        let store = file_store(&root);
        let sessions = Service::new(store.client());
        let (release, gate) = oneshot::channel();
        let (endpoint, requests, _server) = server_replies(vec![
            Reply::Held(gate, EMPTY), Reply::Status(200, EMPTY), Reply::Status(200, EMPTY), Reply::Status(200, EMPTY), Reply::Status(200, TEXT),
        ]).await;
        let coordinator = Coordinator::new(Arc::new(local(&store, &endpoint, registry())));
        admit(&sessions, "ses_one", "ask", "Review the work", "steer").await;
        let run = {
            let coordinator = coordinator.clone();
            ycoding_core::exec::spawn(async move { coordinator.run(&goal_id()).await })
        };
        requests.recv().await.unwrap();
        sessions.admit(request("ses_one", "msg_progress", r#"{"type":"synthetic","data":{"text":"Checkpoint","metadata":{"source":"subagent_notification","type":"progress"}},"delivery":"steer"}"#, "evt_progress")).await.unwrap();
        release.send(()).unwrap();
        run.await.unwrap().unwrap();
        let recoveries: Vec<String> = std::iter::from_fn(|| requests.try_recv().ok())
            .map(|request| ycoding_schema::stringify_json(&request))
            .collect();
        assert_eq!(recoveries.len(), 3);
        assert!(recoveries.iter().all(|request| request.contains("Checkpoint")));
        assert!(!recoveries[2].contains("\"tools\""));
        let Some(ycoding_schema::session_message::Info::Assistant(last)) = sessions.latest(&goal_id(), "assistant").unwrap() else { panic!() };
        assert_eq!(last.error.unwrap().r#type.as_str(), Some("provider.invalid-output"));
        coordinator.shutdown().await.unwrap();
    }).await;
}

#[compio::test]
async fn execution_admits_one_recovery_then_waits_and_renews_only_after_user_input_changes() {
    bounded(async {
        let world = world();
        let id = world.seed("ses_goal_recovery", "/goal-recovery");
        let autonomy = autonomy::Service::new(world.client.clone());
        autonomy
            .set_goal(&id, autonomy::Goal::new("Ship it", None, None))
            .await
            .unwrap();
        let (endpoint, requests, server) = server_status(vec![(400, REJECTED); 4]).await;
        world.place("/goal-recovery", &endpoint, registry());
        admit(
            &world.sessions,
            "ses_goal_recovery",
            "first",
            "Ship it",
            "steer",
        )
        .await;
        assert!(world.execution.resume(&id).await.is_err());
        world.execution.await_idle(&id).await;
        for _ in 0..2 {
            requests.recv().await.unwrap();
        }
        assert!(requests.try_recv().is_err());
        let first = autonomy.get(&id).unwrap().goal.unwrap();
        assert_eq!(
            (
                first.phase(),
                first.rework,
                first.iteration,
                first.no_progress
            ),
            (autonomy::GoalPhase::Stalled, Some(1), 0, 0)
        );
        assert_eq!(first.failure.unwrap().count, 2);
        assert_eq!(
            world
                .steers
                .requests
                .lock()
                .unwrap()
                .get(&id)
                .unwrap()
                .len(),
            1
        );
        admit(
            &world.sessions,
            "ses_goal_recovery",
            "second",
            "Try the current state",
            "steer",
        )
        .await;
        assert!(world.execution.resume(&id).await.is_err());
        world.execution.await_idle(&id).await;
        let second = autonomy.get(&id).unwrap().goal.unwrap();
        assert_eq!(
            (second.phase(), second.rework, second.no_progress),
            (autonomy::GoalPhase::Stalled, Some(2), 0)
        );
        assert_eq!(
            world
                .steers
                .requests
                .lock()
                .unwrap()
                .get(&id)
                .unwrap()
                .len(),
            2
        );
        server.await.unwrap();
    })
    .await;
}

#[compio::test]
async fn standalone_tools_keep_their_normal_cancellation_lifetime_without_goal_watchdogs() {
    bounded(async {
        let root = Root::new();
        let store = file_store(&root);
        let sessions = Service::new(store.client());
        store
            .submit(|tx| {
                let key =
                    ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"ses_one".into())]);
                let mut row = tx.get::<store_session::SessionTable>(&key)?.unwrap();
                row.scope = "standalone".into();
                store_session::SessionTable::put(tx, &row)
            })
            .unwrap()
            .wait()
            .unwrap();
        let autonomy = autonomy::Service::new(store.client());
        autonomy
            .set_goal(&goal_id(), autonomy::Goal::new("Ship it", None, None))
            .await
            .unwrap();
        let (started, starts) = async_channel::unbounded();
        let (ended, ends) = async_channel::unbounded();
        let (tools, _registration) = held_echo(started, ended);
        let (endpoint, _requests, server) = server(vec![TOOL]).await;
        let (clock, sleeps) = GoalClock::new();
        let coordinator = Coordinator::new(Arc::new(local_clock(
            &store,
            &endpoint,
            tools,
            clock.clone(),
        )));
        admit(&sessions, "ses_one", "start", "Work", "steer").await;
        let run = {
            let coordinator = coordinator.clone();
            ycoding_core::exec::spawn(async move { coordinator.run(&goal_id()).await })
        };
        starts.recv().await.unwrap();
        clock.advance(1_200_000);
        assert!(sleeps.try_recv().is_err());
        assert!(goal_state(&autonomy).stalls.is_none());
        coordinator
            .interrupt(
                &goal_id(),
                ycoding_core::session::run_coordinator::InterruptReason::User,
            )
            .await
            .unwrap();
        assert!(run.await.unwrap().is_err());
        ends.recv().await.unwrap();
        coordinator.shutdown().await.unwrap();
        server.await.unwrap();
    })
    .await;
}
