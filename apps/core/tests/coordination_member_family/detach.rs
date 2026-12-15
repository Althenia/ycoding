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

#[compio::test]
async fn restart_losses_do_not_mask_an_open_recovery_hold() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    runtimes.sessions.publish(NewEvent {
        id: "evt_member_recovery".into(),
        aggregate_id: family.member.as_lossless().clone(),
        created: 3,
        type_: "session.review.deferred.1".into(),
        data: parse_json(r#"{"sessionID":"ses_alpha","itemID":"rvw_restart","kind":"recovery","reason":"restart","origin":{"questionID":"qst_one"},"payload":{"type":"recovery","tools":[{"messageID":"msg_unknown","callID":"call_write","name":"write"}]}}"#).unwrap(),
    }).await.unwrap();
    let holds = || {
        runtimes
            .sessions
            .index_snapshot()
            .unwrap()
            .open_reviews_for_root(family.member.as_lossless())
    };
    let before = holds();
    assert_eq!(before.len(), 1);
    assert!(before[0].is_open());
    blocked(&family, &runtimes).await;
    assert_eq!(holds(), before);
}

#[compio::test]
async fn restart_losses_do_not_mask_a_live_descendant_permission() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let (request, fingerprint, wait) = family.ask_permission("per_nested", &family.nested).await;
    blocked(&family, &runtimes).await;
    assert_eq!(
        family
            .permissions
            .snapshot(&request.id)
            .unwrap()
            .fingerprint,
        fingerprint
    );
    family.permissions.cancel(&request.id);
    assert!(!joined(wait).await);
}

#[compio::test]
async fn restart_losses_do_not_mask_a_live_descendant_form() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let info = family.form("frm_nested", &family.nested);
    let wait = family.forms.ask(info.clone()).unwrap();
    let before = family.forms.snapshot(&info.id).unwrap();
    blocked(&family, &runtimes).await;
    assert_eq!(
        family.forms.snapshot(&info.id).unwrap().fingerprint,
        before.fingerprint
    );
    family.forms.cancel(&info.id).unwrap();
    assert_eq!(wait.await.unwrap(), form::State::Cancelled);
}

#[compio::test]
async fn restart_losses_do_not_mask_nested_pending_compaction() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    family
        .fixture
        .store
        .submit(|tx| {
            PendingTable::insert(
                tx,
                &ycoding_store::session::Pending {
                    id: "msg_nested_compaction".into(),
                    session_id: "ses_nested".into(),
                    type_: "compaction".into(),
                    data: JsonValue::Object(Default::default()),
                    delivery: None,
                    admitted_seq: 1,
                    time_created: 3,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    let pending = || {
        runtimes
            .sessions
            .has_pending_compaction(&family.nested)
            .unwrap()
    };
    assert!(pending());
    blocked(&family, &runtimes).await;
    assert!(pending());
}

#[compio::test]
async fn retained_restart_notice_must_match_the_current_task_revision() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let store = &family.fixture.store;
    let notices = || {
        store
            .snapshot()
            .unwrap()
            .scan::<NotificationTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 32)
            .unwrap()
    };
    let before = notices();
    let notice = before
        .iter()
        .find(|row| row.parent_id == *family.helper.as_lossless())
        .unwrap();
    assert_eq!(notice.delivered, 0);
    let key =
        ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(family.nested.as_lossless())]);
    let current = || {
        store
            .snapshot()
            .unwrap()
            .get::<TaskTable>(&key)
            .unwrap()
            .unwrap()
    };
    let mut nested = current();
    assert_eq!(nested.state.as_str(), Some("lost"));
    assert_eq!(nested.revision, notice.revision);
    nested.revision += 1;
    store
        .submit(move |tx| TaskTable::put(tx, &nested))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(current().revision, notice.revision + 1);
    blocked(&family, &runtimes).await;
    assert_eq!(notices(), before);
}

#[compio::test]
async fn retaining_restart_losses_does_not_authorize_session_deletion() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, tasks) = failed_member().await;
    let group = family.coordination.get(&family.group).unwrap();
    let losses = tasks.lost_sessions().unwrap();
    let error = runtimes
        .runtime
        .remove_before_delete(
            &family.master,
            coordination::runtime::MemberInput {
                session_id: family.member.clone(),
            },
            &family.group,
        )
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("active work or pending requests")
    );
    assert_eq!(family.coordination.get(&family.group).unwrap(), group);
    assert_eq!(tasks.lost_sessions().unwrap(), losses);
    assert_eq!(runtimes.wakes.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn restart_losses_do_not_mask_pending_or_active_goals() {
    use ycoding_core::session::autonomy::{Goal, Service};
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let goals = Service::new(family.fixture.store.client());
    let member = &family.member;
    let revision = goals.snapshot(member).unwrap().sequence;
    let request = goals
        .accept_goal(member, revision, None, "Finish the assignment".into(), 3)
        .await
        .unwrap();
    assert!(request.applied);
    blocked(&family, &runtimes).await;
    assert_eq!(goals.snapshot(member).unwrap().state, request.state);
    let active = goals
        .set_goal(member, Goal::new("Finish the assignment", None, None))
        .await
        .unwrap();
    assert!(active.goal.as_ref().unwrap().is_active());
    assert!(
        active
            .goal_request
            .as_ref()
            .is_none_or(|request| !request.status.in_flight())
    );
    blocked(&family, &runtimes).await;
    assert_eq!(goals.snapshot(member).unwrap().state, active);
}

#[compio::test]
async fn restart_losses_do_not_mask_descendant_pending_or_active_goals() {
    use ycoding_core::session::autonomy::{Goal, Service};
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let goals = Service::new(family.fixture.store.client());
    let nested = &family.nested;
    let revision = goals.snapshot(nested).unwrap().sequence;
    let request = goals
        .accept_goal(nested, revision, None, "Finish the nested work".into(), 3)
        .await
        .unwrap();
    assert!(request.applied);
    blocked(&family, &runtimes).await;
    assert_eq!(goals.snapshot(nested).unwrap().state, request.state);
    let active = goals
        .set_goal(nested, Goal::new("Finish the nested work", None, None))
        .await
        .unwrap();
    assert!(active.goal.as_ref().unwrap().is_active());
    assert!(
        active
            .goal_request
            .as_ref()
            .is_none_or(|request| !request.status.in_flight())
    );
    blocked(&family, &runtimes).await;
    assert_eq!(goals.snapshot(nested).unwrap().state, active);
}

#[compio::test]
async fn reattached_member_still_blocks_removal_for_nonterminal_board_task() {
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
                text: "Retain after update cycle".into(),
                delivery: None,
                message_id: None,
                model: None,
            },
            coordination::runtime::TaskOptions {
                title: "Surviving board task".into(),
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
    let current = family.coordination.get(&family.group).unwrap();
    let detached = family
        .coordination
        .update(
            &family.group,
            c::UpdateInput {
                revision: current.revision,
                name: None,
                master_session_id: None,
                member_session_ids: Some(vec![]),
                settings: None,
            },
        )
        .await
        .unwrap();
    family
        .coordination
        .update(
            &family.group,
            c::UpdateInput {
                revision: detached.revision,
                name: None,
                master_session_id: None,
                member_session_ids: Some(vec![family.member.clone()]),
                settings: None,
            },
        )
        .await
        .unwrap();
    let board = runtimes.runtime.board(&family.group).await.unwrap();
    assert!(
        board
            .tasks
            .iter()
            .any(|task| task.task_id == assignment.message_id && task.state == c::TaskState::Queued)
    );
    blocked(&family, &runtimes).await;
}

#[compio::test]
async fn failed_member_with_restart_losses_keeps_background_work_and_blocks_other_notices() {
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
    let status = project
        .settle(
            parse_json(r#"{"action":"status","sessionID":"ses_alpha"}"#).unwrap(),
            Context::new("ses_master", "test", "msg_master", "call_status").unwrap(),
        )
        .await
        .unwrap();
    let value: serde_json::Value =
        serde_json::from_str(&stringify_json(&status.structured)).unwrap();
    assert_eq!(value["backgroundWork"], true);

    let store = &family.fixture.store;
    let other = family
        .fixture
        .session("ses_completed_child", Some("ses_helper"), 0, false, None);
    let mut completed = task("ses_completed_child", "ses_helper", "completed");
    completed.revision = 2;
    let notice = ycoding_store::session::Notification {
        id: "ntf_completed_child".into(),
        parent_id: family.helper.as_lossless().clone(),
        task_session_id: other.as_lossless().clone(),
        revision: 2,
        type_: "completed".into(),
        excerpt: Some("Child finished".into()),
        delivered: 0,
        time_created: 3,
        time_delivered: None,
    };
    store
        .submit(move |tx| {
            TaskTable::put(tx, &completed)?;
            NotificationTable::insert(tx, &notice)
        })
        .unwrap()
        .await
        .unwrap();
    blocked(&family, &runtimes).await;
    store
        .submit(|tx| {
            let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(
                &"ntf_completed_child".into(),
            )]);
            tx.delete::<NotificationTable>(&key)
        })
        .unwrap()
        .await
        .unwrap();

    let key =
        ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(family.nested.as_lossless())]);
    let mut nested = store
        .snapshot()
        .unwrap()
        .get::<TaskTable>(&key)
        .unwrap()
        .unwrap();
    assert_eq!(nested.state.as_str(), Some("lost"));
    nested.state = "failed".into();
    store
        .submit(move |tx| TaskTable::put(tx, &nested))
        .unwrap()
        .await
        .unwrap();
    blocked(&family, &runtimes).await;
}

#[compio::test]
async fn defer_enabled_does_not_waive_open_family_review_for_removal() {
    use ycoding_core::session::autonomy::Service;
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    let goals = Service::new(family.fixture.store.client());
    goals.set_defer(&family.member, true).await.unwrap();
    assert!(goals.snapshot(&family.member).unwrap().state.is_deferred());
    runtimes.sessions.publish(NewEvent {
        id: "evt_defer_open_review".into(),
        aggregate_id: family.nested.as_lossless().clone(),
        created: 3,
        type_: "session.review.deferred.1".into(),
        data: parse_json(r#"{"sessionID":"ses_nested","itemID":"rvw_defer_ordinary","kind":"question","reason":"defer_entry","origin":{"requestID":"frm_defer"},"payload":{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#).unwrap(),
    }).await.unwrap();
    blocked(&family, &runtimes).await;
}

#[compio::test]
async fn restart_losses_do_not_mask_root_pending_compaction() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    family
        .fixture
        .store
        .submit(|tx| {
            PendingTable::insert(
                tx,
                &ycoding_store::session::Pending {
                    id: "msg_root_compaction".into(),
                    session_id: "ses_alpha".into(),
                    type_: "compaction".into(),
                    data: JsonValue::Object(Default::default()),
                    delivery: None,
                    admitted_seq: 1,
                    time_created: 3,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    assert!(
        runtimes
            .sessions
            .has_pending_compaction(&family.member)
            .unwrap()
    );
    blocked(&family, &runtimes).await;
}

#[compio::test]
async fn restart_losses_still_block_removal_after_an_interruption() {
    if !isolated_detach() {
        return;
    }
    let (family, runtimes, _) = failed_member().await;
    runtimes
        .sessions
        .publish(NewEvent {
            id: "evt_member_interrupted".into(),
            aggregate_id: family.member.as_lossless().clone(),
            created: 3,
            type_: "session.execution.interrupted.1".into(),
            data: ycoding_schema::ObjectEncoder::new()
                .field("sessionID", &family.member)
                .field("reason", "shutdown")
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
