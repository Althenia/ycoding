use super::*;
use ycoding_core::session::{execution::ProcessExecution, orchestration, pending};
use ycoding_store::{
    TableSpec,
    session::{EventTable, NewEvent, NotificationTable, PendingTable},
};

async fn failed_member() -> (Family, Runtimes, orchestration::Service) {
    let family = family().await;
    let store = &family.fixture.store;
    store
        .submit(|tx| {
            TaskTable::put(tx, &task("ses_owner", "ses_master", "completed"))?;
            TaskTable::put(tx, &task("ses_helper", "ses_alpha", "running"))?;
            TaskTable::put(tx, &task("ses_nested", "ses_helper", "running"))
        })
        .unwrap()
        .await
        .unwrap();
    let runtimes = runtime(&family);
    runtimes
        .sessions
        .publish(NewEvent {
            id: "evt_member_failed".into(),
            aggregate_id: family.member.as_lossless().clone(),
            created: 2,
            type_: "session.execution.failed.1".into(),
            data: ycoding_schema::ObjectEncoder::new()
                .field("sessionID", &family.member)
                .field(
                    "error",
                    &ycoding_schema::session_error::Error {
                        r#type: "interrupted".into(),
                        message: "Execution interrupted by restart".into(),
                    },
                )
                .finish(),
        })
        .await
        .unwrap();
    let tasks = orchestration::Service::new(runtimes.sessions.clone(), Arc::new(ProcessExecution));
    assert_eq!(
        tasks
            .recover_restart_with_processes(|| async { Ok(vec![]) })
            .await
            .unwrap(),
        2
    );
    let losses = tasks.lost_sessions().unwrap();
    assert_eq!(
        losses,
        [
            family.member.as_lossless().clone(),
            family.helper.as_lossless().clone()
        ]
        .into()
    );
    let roster = runtimes.runtime.roster(&family.master).await.unwrap();
    assert_eq!(roster.members[0].session_id, family.member);
    assert_eq!(roster.members[0].state, c::MemberState::Failed);
    assert!(roster.members[0].pending.is_empty());
    (family, runtimes, tasks)
}

#[compio::test]
async fn detaching_failed_member_retains_undelivered_restart_losses() {
    use std::ops::Bound::Unbounded;
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, tasks) = failed_member().await;
    let store = &family.fixture.store;
    let losses = tasks.lost_sessions().unwrap();
    let evidence = || {
        let snapshot = store.snapshot().unwrap();
        assert!(
            snapshot
                .scan::<PendingTable>(Unbounded, Unbounded, 1)
                .unwrap()
                .is_empty()
        );
        assert!(Execution::global().unwrap().active().is_empty());
        assert_eq!(runtimes.wakes.load(Ordering::SeqCst), 0);
        (
            snapshot
                .scan::<SessionTable>(Unbounded, Unbounded, 32)
                .unwrap(),
            snapshot
                .scan::<TaskTable>(Unbounded, Unbounded, 32)
                .unwrap(),
            snapshot
                .scan::<NotificationTable>(Unbounded, Unbounded, 32)
                .unwrap(),
        )
    };
    let events = || {
        store
            .snapshot()
            .unwrap()
            .scan::<EventTable>(Unbounded, Unbounded, 64)
            .unwrap()
    };
    let before = evidence();
    assert_eq!(before.2.len(), 2);
    assert!(
        before
            .2
            .iter()
            .all(|row| row.type_.as_str() == Some("lost") && row.delivered == 0)
    );
    let history = events();
    let group = || family.coordination.get(&family.group).unwrap();
    let revision = group().revision.get();
    let denied = runtimes
        .runtime
        .remove(
            &family.owner,
            coordination::runtime::MemberInput {
                session_id: family.member.clone(),
            },
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(
        denied.to_string(),
        "Only the Project's Master removes member Sessions"
    );
    let remove = || {
        runtimes.runtime.remove(
            &family.master,
            coordination::runtime::MemberInput {
                session_id: family.member.clone(),
            },
            Some(&family.group),
        )
    };
    let removed = remove()
        .await
        .expect("restart loss evidence is not active work");
    assert!(removed.removed);
    assert_eq!(removed.session_id, family.member);
    assert!(
        runtimes
            .runtime
            .roster(&family.master)
            .await
            .unwrap()
            .members
            .is_empty()
    );
    assert!(
        family
            .coordination
            .member_of(&family.member)
            .unwrap()
            .is_none()
    );
    assert!(
        remove()
            .await
            .unwrap_err()
            .to_string()
            .contains("not a member")
    );
    assert_eq!(group().revision.get(), revision + 1);
    let mut after = events();
    assert_eq!(after.len(), history.len() + 1);
    after.retain(|event| !history.contains(event));
    assert_eq!(after.len(), 1);
    assert_eq!(
        after[0].type_.as_str(),
        Some("coordination.group.changed.1")
    );
    assert_eq!(after[0].aggregate_id, *family.group.as_lossless());
    assert_eq!(tasks.dispatch_notifications().await.unwrap(), 0);
    assert_eq!(tasks.lost_sessions().unwrap(), losses);
    assert_eq!(evidence(), before);
}

fn member(family: &Family) -> coordination::runtime::MemberInput {
    coordination::runtime::MemberInput {
        session_id: family.member.clone(),
    }
}

async fn removed(family: &Family, runtimes: &Runtimes) {
    let revision = family
        .coordination
        .get(&family.group)
        .unwrap()
        .revision
        .get();
    let result = runtimes
        .runtime
        .remove(&family.master, member(family), Some(&family.group))
        .await
        .unwrap();
    assert!(result.removed);
    let group = family.coordination.get(&family.group).unwrap();
    assert!(group.member_session_ids.is_empty());
    assert_eq!(group.revision.get(), revision + 1);
    assert_eq!(runtimes.wakes.load(Ordering::SeqCst), 0);
}

fn scan<T: TableSpec>(family: &Family) -> Vec<T::Record> {
    use std::ops::Bound::Unbounded;
    family
        .fixture
        .store
        .snapshot()
        .unwrap()
        .scan::<T>(Unbounded, Unbounded, 32)
        .unwrap()
}

async fn put_task(family: &Family, child: &'static str, parent: &'static str, state: &'static str) {
    family
        .fixture
        .store
        .submit(move |tx| TaskTable::put(tx, &task(child, parent, state)))
        .unwrap()
        .await
        .unwrap();
}

#[compio::test]
async fn input_left_in_ended_children_does_not_block_removal() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    put_task(&family, "ses_helper", "ses_alpha", "cancelled").await;
    put_task(&family, "ses_nested", "ses_helper", "failed").await;
    for (index, target) in [&family.helper, &family.nested, &family.member]
        .into_iter()
        .enumerate()
    {
        runtimes
            .sessions
            .admit(pending::Request {
                id: ycoding_schema::session_message::Id::new(format!("msg_left_{index}")).unwrap(),
                session_id: target.clone(),
                input: ycoding_schema::session_pending::Message::decode(
                    &parse_json(
                        r#"{"type":"user","data":{"text":"Left over"},"delivery":"queue"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
                event_id: ycoding_schema::event::Id::new(format!("evt_left_{index}")).unwrap(),
                created: 3,
            })
            .await
            .unwrap();
    }
    let kept = scan::<PendingTable>(&family);
    assert_eq!(kept.len(), 3);
    removed(&family, &runtimes).await;
    assert_eq!(scan::<PendingTable>(&family), kept);
}

#[compio::test]
async fn an_undelivered_notice_does_not_block_removal() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let notice = ycoding_store::session::Notification {
        id: "ntf_completed_child".into(),
        parent_id: family.helper.as_lossless().clone(),
        task_session_id: family.nested.as_lossless().clone(),
        revision: 9,
        type_: "completed".into(),
        excerpt: Some("Child finished".into()),
        delivered: 0,
        time_created: 3,
        time_delivered: None,
    };
    family
        .fixture
        .store
        .submit(move |tx| NotificationTable::insert(tx, &notice))
        .unwrap()
        .await
        .unwrap();
    let kept = scan::<NotificationTable>(&family);
    removed(&family, &runtimes).await;
    assert_eq!(scan::<NotificationTable>(&family), kept);
}

#[compio::test]
async fn an_open_review_and_a_restart_hold_do_not_block_removal() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    for (id, data) in [
        (
            "evt_open_review",
            r#"{"sessionID":"ses_alpha","itemID":"rvw_open","kind":"question","reason":"defer_entry","origin":{"requestID":"frm_plan"},"payload":{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#,
        ),
        (
            "evt_member_recovery",
            r#"{"sessionID":"ses_alpha","itemID":"rvw_restart","kind":"recovery","reason":"restart","origin":{"questionID":"qst_one"},"payload":{"type":"recovery","tools":[{"messageID":"msg_unknown","callID":"call_write","name":"write"}]}}"#,
        ),
    ] {
        runtimes
            .sessions
            .publish(NewEvent {
                id: id.into(),
                aggregate_id: family.member.as_lossless().clone(),
                created: 3,
                type_: "session.review.deferred.1".into(),
                data: parse_json(data).unwrap(),
            })
            .await
            .unwrap();
    }
    let reviews = || {
        runtimes
            .sessions
            .index_snapshot()
            .unwrap()
            .open_reviews_for_root(family.member.as_lossless())
    };
    let kept = reviews();
    assert_eq!(kept.len(), 2);
    removed(&family, &runtimes).await;
    assert_eq!(reviews(), kept);
}

#[compio::test]
async fn an_idle_member_with_an_active_goal_is_removed() {
    use ycoding_core::session::autonomy::{Goal, Service};
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let goals = Service::new(family.fixture.store.client());
    for target in [&family.member, &family.nested] {
        goals
            .set_goal(target, Goal::new("Finish the assignment", None, None))
            .await
            .unwrap();
    }
    let kept = goals.snapshot(&family.member).unwrap().state;
    removed(&family, &runtimes).await;
    assert_eq!(goals.snapshot(&family.member).unwrap().state, kept);
}

#[compio::test]
async fn a_member_whose_last_run_succeeded_keeps_no_hold_on_its_lost_children() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    runtimes
        .sessions
        .publish(NewEvent {
            id: "evt_member_succeeded".into(),
            aggregate_id: family.member.as_lossless().clone(),
            created: 3,
            type_: "session.execution.succeeded.1".into(),
            data: ycoding_schema::ObjectEncoder::new()
                .field("sessionID", &family.member)
                .finish(),
        })
        .await
        .unwrap();
    removed(&family, &runtimes).await;
}

#[compio::test]
async fn a_member_whose_directory_is_missing_is_removed() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let store = &family.fixture.store;
    let key =
        ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(family.member.as_lossless())]);
    let session = || {
        store
            .snapshot()
            .unwrap()
            .get::<SessionTable>(&key)
            .unwrap()
            .unwrap()
    };
    let directory =
        std::env::temp_dir().join(format!("ycoding-removed-member-{}", std::process::id()));
    let mut moved = session();
    moved.directory = directory.to_str().unwrap().into();
    store
        .submit(move |tx| tx.put::<SessionTable>(&moved))
        .unwrap()
        .await
        .unwrap();
    let kept = session();
    assert!(!directory.exists());
    removed(&family, &runtimes).await;
    assert_eq!(session(), kept);
    assert!(!directory.exists());
}

#[compio::test]
async fn unfinished_task_records_without_a_running_worker_do_not_block_removal() {
    use std::sync::OnceLock;
    use ycoding_core::tools::{builtin::project::Project, context::Context, registry::Tool};
    use ycoding_schema::stringify_json;
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let project = Project {
        runtime: Arc::new(OnceLock::from(runtimes.runtime.clone())),
    };
    for state in [
        "starting",
        "waiting",
        "supervising",
        "cancelling",
        "running",
    ] {
        put_task(&family, "ses_nested", "ses_helper", state).await;
        let status = project
            .settle(
                parse_json(r#"{"action":"status","sessionID":"ses_alpha"}"#).unwrap(),
                Context::new("ses_master", "test", "msg_master", "call_status").unwrap(),
            )
            .await
            .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&stringify_json(&status.structured)).unwrap();
        assert_eq!(value["backgroundWork"], true, "{state}");
    }
    removed(&family, &runtimes).await;
}

#[compio::test]
async fn an_unfinished_board_task_returns_to_the_master_on_removal() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let (request, _, wait) = family.review(&family.member);
    let sent = runtimes
        .runtime
        .send_task(
            &family.owner,
            SendInput {
                session_id: family.member.clone(),
                text: "Keep the assignment".into(),
                delivery: None,
                message_id: None,
                model: None,
            },
            coordination::runtime::TaskOptions {
                title: "Unfinished assignment".into(),
                dependencies: vec![],
            },
        )
        .await
        .unwrap();
    family.guardrails.cancel(&request.id);
    assert!(
        ycoding_core::exec::timeout(BOUND, wait)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    removed(&family, &runtimes).await;
    let board = runtimes.runtime.board(&family.group).await.unwrap();
    let task = board
        .tasks
        .iter()
        .find(|task| task.task_id == sent.message_id)
        .unwrap();
    assert_eq!(task.state, c::TaskState::Cancelled);
}

#[compio::test]
async fn a_running_job_blocks_removal_by_name_until_stop_and_remove() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let jobs = Execution::global().unwrap().jobs();
    let job = jobs
        .start(job::StartInput {
            id: None,
            kind: "shell".into(),
            title: Some("make all".into()),
            metadata: Some(serde_json::Map::from_iter([(
                "sessionID".into(),
                family.nested.as_lossless().to_utf8().unwrap().into(),
            )])),
            run: Box::pin(std::future::pending()),
        })
        .unwrap();
    jobs.background(&job.id).unwrap();
    let group = family.coordination.get(&family.group).unwrap();
    let error = runtimes
        .runtime
        .remove(&family.master, member(&family), Some(&family.group))
        .await
        .unwrap_err()
        .to_string();
    for part in [
        "Session ses_alpha was not removed".to_owned(),
        format!("job {} (make all) is running in Session ses_nested", job.id),
        "Stop and remove".to_owned(),
    ] {
        assert!(error.contains(&part), "{error}");
    }
    assert_eq!(family.coordination.get(&family.group).unwrap(), group);
    let result = runtimes
        .runtime
        .stop_and_remove(&family.master, member(&family), Some(&family.group))
        .await
        .unwrap();
    assert!(result.removed);
    assert_eq!(
        jobs.wait(&job.id, None).await.info.unwrap().status,
        job::Status::Cancelled
    );
}
