use super::*;
use ycoding_core::session::{execution::ProcessExecution, orchestration, pending};
use ycoding_store::session::{EventTable, NewEvent, NotificationTable, PendingTable};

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

async fn blocked(family: &Family, runtimes: &Runtimes) {
    let group = family.coordination.get(&family.group).unwrap();
    let error = runtimes
        .runtime
        .remove(
            &family.master,
            coordination::runtime::MemberInput {
                session_id: family.member.clone(),
            },
            Some(&family.group),
        )
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("active work or pending requests"),
        "{error}"
    );
    assert_eq!(family.coordination.get(&family.group).unwrap(), group);
    assert_eq!(runtimes.wakes.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn restart_losses_still_block_removal_after_a_new_success() {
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
    assert_eq!(
        runtimes
            .runtime
            .roster(&family.master)
            .await
            .unwrap()
            .members[0]
            .state,
        c::MemberState::Idle
    );
    blocked(&family, &runtimes).await;
}

#[compio::test]
async fn restart_losses_do_not_mask_an_undispatched_board_assignment() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let (request, _, wait) = family.review(&family.member);
    let assignment = runtimes
        .runtime
        .send_task(
            &family.owner,
            SendInput {
                session_id: family.member.clone(),
                text: "Retain the assignment".into(),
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
    let board = runtimes.runtime.board(&family.group).await.unwrap();
    assert_eq!(board.tasks[0].task_id, assignment.message_id);
    assert_eq!(board.tasks[0].state, c::TaskState::Queued);
    assert!(
        runtimes
            .sessions
            .pending_list(&family.member)
            .unwrap()
            .is_empty()
    );
    blocked(&family, &runtimes).await;
    assert_eq!(
        runtimes.runtime.board(&family.group).await.unwrap().tasks,
        board.tasks
    );
}

#[compio::test]
async fn restart_losses_do_not_mask_jobs_live_reviews_or_queued_input() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let jobs = Execution::global().unwrap().jobs();
    let (finish, held) = futures_channel::oneshot::channel();
    let job = jobs
        .start(job::StartInput {
            id: None,
            kind: "shell".into(),
            title: None,
            metadata: Some(serde_json::Map::from_iter([(
                "sessionID".into(),
                family.nested.as_lossless().to_utf8().unwrap().into(),
            )])),
            run: Box::pin(async move { held.await.unwrap() }),
        })
        .unwrap();
    jobs.background(&job.id).unwrap();
    blocked(&family, &runtimes).await;
    finish.send(Ok("done".into())).unwrap();
    assert_eq!(
        jobs.wait(&job.id, None).await.info.unwrap().status,
        job::Status::Completed
    );
    assert!(jobs.outstanding_sessions().contains(&family.nested));
    blocked(&family, &runtimes).await;
    jobs.notice_admitted(&job.id);
    assert!(jobs.outstanding_sessions().is_empty());

    let (request, _, wait) = family.review(&family.helper);
    blocked(&family, &runtimes).await;
    assert!(
        family
            .guardrails
            .request_snapshot(&family.helper, &request.id)
            .unwrap()
            .is_some()
    );
    family.guardrails.cancel(&request.id);
    assert!(
        ycoding_core::exec::timeout(BOUND, wait)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );

    for (index, target) in [&family.member, &family.nested].into_iter().enumerate() {
        let message =
            ycoding_schema::session_message::Id::new(format!("msg_queued_{index}")).unwrap();
        let queued = runtimes.sessions.admit(pending::Request {
            id: message.clone(),
            session_id: target.clone(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(r#"{"type":"user","data":{"text":"Keep this assignment"},"delivery":"queue"}"#).unwrap(),
            ).unwrap(),
            event_id: ycoding_schema::event::Id::new(format!("evt_queued_{index}")).unwrap(),
            created: 3,
        }).await.unwrap();
        blocked(&family, &runtimes).await;
        assert_eq!(runtimes.sessions.pending(&message).unwrap(), Some(queued));
        assert!(
            runtimes
                .sessions
                .promote_next_queued(target, 4)
                .await
                .unwrap()
        );
    }
}

#[compio::test]
async fn restart_losses_do_not_mask_durable_family_reviews() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    runtimes.sessions.publish(NewEvent {
        id: "evt_open_review".into(),
        aggregate_id: family.helper.as_lossless().clone(),
        created: 3,
        type_: "session.review.deferred.1".into(),
        data: parse_json(r#"{"sessionID":"ses_helper","itemID":"rvw_open","kind":"question","reason":"defer_entry","origin":{"requestID":"frm_plan"},"payload":{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#).unwrap(),
    }).await.unwrap();
    let reviews = || {
        runtimes
            .sessions
            .index_snapshot()
            .unwrap()
            .open_reviews_for_root(family.member.as_lossless())
    };
    let before = reviews();
    assert_eq!(before.len(), 1);
    assert!(before[0].is_open());
    blocked(&family, &runtimes).await;
    assert_eq!(reviews(), before);
}

#[compio::test]
async fn restart_losses_do_not_mask_unfinished_tasks_or_ordinary_loss_notices() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, tasks) = failed_member().await;
    let other = family
        .fixture
        .session("ses_other", Some("ses_helper"), 0, false, None);
    for state in [
        "starting",
        "waiting",
        "supervising",
        "cancelling",
        "running",
    ] {
        family
            .fixture
            .store
            .submit(move |tx| TaskTable::put(tx, &task("ses_other", "ses_helper", state)))
            .unwrap()
            .await
            .unwrap();
        blocked(&family, &runtimes).await;
    }
    runtimes
        .sessions
        .publish(NewEvent {
            id: "evt_live_child_loss".into(),
            aggregate_id: other.as_lossless().clone(),
            created: 3,
            type_: "session.task.updated.1".into(),
            data: ycoding_schema::ObjectEncoder::new()
                .field("sessionID", &other)
                .field(
                    "change",
                    &ycoding_schema::session_orchestration::Change::Lost { excerpt: None },
                )
                .finish(),
        })
        .await
        .unwrap();
    assert_eq!(
        tasks.get(&family.helper, &other).unwrap().state,
        ycoding_schema::session_orchestration::State::Lost
    );
    let index = runtimes.sessions.index_snapshot().unwrap();
    assert_eq!(index.status.undelivered_notifications.len(), 3);
    assert_eq!(index.status.lost_notifications.len(), 2);
    blocked(&family, &runtimes).await;
}
