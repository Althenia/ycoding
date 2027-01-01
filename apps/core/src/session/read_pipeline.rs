#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{orchestration, pending, review, review_fold};
    use std::{
        task::{Context, Wake, Waker},
        time::Duration,
    };
    use ycoding_schema::{
        DomainDecode, ObjectEncoder, event, model, parse_json, session_message, session_pending,
        session_review, tool_invocation,
    };
    use ycoding_store::{
        Metadata, Options, Store, native,
        project::{Directory, DirectoryTable, Project, ProjectTable},
        session::{self as rows, Document, MessageTable, SessionTable, TaskTable},
        workspace_view,
    };

    fn store() -> Store {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([72; 16], 1),
        )
        .unwrap();
        seed(&store);
        store
    }

    fn seed(store: &Store) {
        store
            .submit(|tx| {
                ProjectTable::insert(
                    tx,
                    &Project {
                        id: "prj_one".into(),
                        worktree: "/project".into(),
                        vcs: None,
                        name: Some("Workshop".into()),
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
                SessionTable::insert(tx, &crate::test_support::record("ses_one"))
            })
            .unwrap()
            .wait()
            .unwrap();
        workspace_view::consume(store).unwrap();
    }

    #[test]
    fn skill_read_during_commit_sees_the_new_winner_before_cache_invalidation() {
        use crate::session::store::Service;
        use rows::prepared::WinnerTable;

        let store = store();
        let id = session::Id::new("ses_one").unwrap();
        let reader = Arc::new(std::sync::OnceLock::<Service>::new());
        let observer = reader.clone();
        let owner = id.clone();
        let (send, received) = std::sync::mpsc::channel();
        let _observation = store.observe_projections(move |tables, _, _, _| {
            if !tables.contains(&WinnerTable::NAME) {
                return true;
            }
            send.send(observer.get().unwrap().skills(&owner, &[]))
                .unwrap();
            false
        });
        let service = reader.get_or_init(|| Service::new(store.client()));
        assert!(service.skills(&id, &[]).unwrap().is_empty());
        store.submit(|tx| MessageTable::insert(tx, &rows::Message {
            id: "msg_audit".into(), session_id: "ses_one".into(), type_: "skill".into(),
            seq: 1, time_created: 1, time_updated: 1,
            data: parse_json(r#"{"skill":"audit","name":"audit","text":"inspect","time":{"created":1}}"#).unwrap(),
        })).unwrap().wait().unwrap();
        let skills = received.try_recv().unwrap().unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].content.as_str(), Some("inspect"));
        assert_eq!(skills, service.skills(&id, &[]).unwrap());
    }

    struct IdleExecution;

    impl orchestration::Execution for IdleExecution {
        fn wake(&self, _: &session::Id) -> crate::session::run_coordinator::Outcome {
            unreachable!()
        }
        fn resume(&self, _: &session::Id) -> crate::session::run_coordinator::RunFuture {
            unreachable!()
        }
        fn interrupt(&self, _: &session::Id) -> crate::session::run_coordinator::RunFuture {
            unreachable!()
        }
    }

    impl review::Delivery for IdleExecution {
        fn wake(&self, _: &session::Id) {
            unreachable!()
        }
        fn answer_child(&self, _: review::ChildAnswer) -> review::DeliveryFuture<'_> {
            unreachable!()
        }
        fn resolve_recovery(&self, _: review::RecoveryResolution) -> review::DeliveryFuture<'_> {
            unreachable!()
        }
    }

    #[test]
    fn pipeline_replacement_releases_observers_without_commits() {
        let store = store();
        let client = store.client();
        let _index = SessionIndex::for_client(&client);
        let baseline = client.observer_counts();
        for _ in 0..1_000 {
            let owner = ReadPipeline::for_client(&client);
            let weak = Arc::downgrade(&owner);
            assert_eq!(client.observer_counts().shutdown, baseline.shutdown + 1);
            drop(owner);
            assert!(weak.upgrade().is_none());
            assert_eq!(client.observer_counts().shutdown, baseline.shutdown);
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while client.observer_counts() != baseline && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert_eq!(client.observer_counts(), baseline);
        }
    }

    #[test]
    fn isolation_dirty_keys_release_retained_owners_on_byte_and_count_overflow() {
        let mut small = Keys::default();
        small.add(b"one");
        small.add(b"one");
        assert_eq!(small.keys.len(), 1);
        assert!(!small.all);

        let mut records = Keys::default();
        for number in 0..=MAX_DIRTY_KEYS {
            records.add(&number.to_be_bytes());
        }
        assert!(records.all);
        let mut changed = Keys::default();
        let mut owners = Owners::default();
        let suffix = "z".repeat(32 * 1024);
        let keys = (0..129)
            .map(|n| {
                let owner = LosslessString::from(format!("ses_{n}_{suffix}"));
                (ViewTable::NAME, super::super::key(&owner))
            })
            .collect::<Vec<_>>();
        changed.observe(ViewTable::NAME, &[ViewTable::NAME], &keys);
        owners.observe(ViewTable::NAME, &keys);
        let bytes = changed.keys.iter().map(Vec::len).sum::<usize>();
        let retained = owners
            .ids
            .iter()
            .map(LosslessString::heap_bytes)
            .sum::<usize>();
        eprintln!(
            "dirty count-overflow retained={} byte-overflow keys={bytes} owners={retained}",
            records.keys.len()
        );
        assert!(
            changed.all && changed.keys.is_empty(),
            "oversized dirty keys retained {bytes} bytes"
        );
        assert!(
            owners.all && owners.ids.is_empty(),
            "oversized owner set retained {retained} bytes"
        );
        assert!(records.keys.is_empty());
        records.merge_into(&mut small);
        assert!(small.all && small.keys.is_empty());
    }

    #[test]
    fn pending_cache_charges_reserved_nested_slots() {
        let store = store();
        let service = Service::new(store.client());
        let row = Pending {
            id: "msg_pending".into(),
            session_id: "ses_synthetic".into(),
            type_: "prompt".into(),
            data: ycoding_schema::JsonValue::Array(Vec::with_capacity(16_384)),
            delivery: None,
            admitted_seq: 0,
            time_created: 1,
        };
        assert!((service.pipeline.state.pending.weight)(&vec![row]) > MAX_WARM_BYTES);
    }

    #[compio::test]
    async fn publishes_warm_projections_before_sync_returns() {
        let store = store();
        let sessions = Service::new(store.client());
        let orchestration = orchestration::Service::new(sessions.clone(), Arc::new(IdleExecution));
        let reviews = review::Service::new(sessions.clone(), Arc::new(IdleExecution));
        let client = store.client();
        let pipeline = ReadPipeline::for_client(&client);
        assert!(Arc::ptr_eq(&pipeline, &sessions.pipeline));
        let id = session::Id::new("ses_one").unwrap();
        let child_id = session::Id::new("ses_child").unwrap();
        let project_id = "prj_one".into();
        assert!(
            sessions
                .project_recorded_staged_async(&project_id)
                .await
                .unwrap()
        );
        assert!(
            sessions
                .pending_list_staged_async(&id)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(sessions.todos_staged_async(&id).await.unwrap().is_empty());
        assert!(reviews.list_staged_async(&id).await.unwrap().is_empty());
        assert!(
            orchestration
                .page_staged_async(&id, None, None)
                .await
                .unwrap()
                .data
                .is_empty()
        );
        let activity = crate::generation_activity::Service::new(0, 0);
        let before = sessions
            .snapshot_staged_async(&id, 100, None, &activity)
            .await
            .unwrap();
        client.submit(|tx| {
            let mut row = crate::test_support::record("ses_one");
            row.title = "Changed".into();
            SessionTable::put(tx, &row)?;
            let mut child = crate::test_support::record("ses_child");
            child.parent_id = Some(row.id.clone());
            SessionTable::insert(tx, &child)?;
            DirectoryTable::insert(tx, &Directory {
                project_id: row.project_id, directory: "/project/docs".into(), type_: None, strategy: None, time_created: 2,
            })?;
            TodoTable::put(tx, &rows::Todo {
                session_id: row.id.clone(), content: "New todo".into(), status: "pending".into(),
                priority: "medium".into(), position: 0, time_created: 2, time_updated: 2,
            })?;
            let message = session_message::Id::new("msg_launch").unwrap();
            TaskTable::put(tx, &rows::Task {
                session_id: child.id.clone(), parent_id: row.id, parent_assistant_message_id: Some(message.as_lossless().clone()),
                tool_call_id: Some("call_launch".into()), source: Some(Document::from_domain(&tool_invocation::Source::Assistant(tool_invocation::AssistantSource {
                    message_id: message, call_id: "call_launch".into(),
                }))?), invocation_id: Some("call_launch".into()), input_id: "msg_child_input".into(),
                description: "Review worker".into(), agent: "build".into(),
                model: Document::from_domain(&model::Ref::decode(&parse_json(r#"{"id":"model","providerID":"test"}"#).unwrap()).unwrap())?,
                prompt_digest: "digest".into(), background: 1, delivery: "steer".into(), state: "running".into(),
                progress: None, progress_time: None, question_id: None, question: None, question_data: None, question_time: None,
                attempt_started: 0, owner_pid: None, owner_started: None, revision: 1, time_created: 2, time_updated: 2, usage_anchor: None,
            })?;
            let deferral = session_review::Deferral::decode(&parse_json(r#"{"itemID":"rvw_pending","kind":"question","reason":"free_text","origin":{"requestID":"frm_options"},"payload":{"type":"form","title":"Options","fields":[{"key":"note","type":"string","required":true}]}}"#).unwrap()).unwrap();
            let data = deferral.encode_into(ObjectEncoder::new().field("sessionID", &child.id)).finish();
            review_fold::append(tx, &child.id, review_fold::DEFERRED, 2, data).map(drop)
        }).unwrap().await.unwrap();
        workspace_view::consume(&client).unwrap();
        sessions
            .admit(pending::Request {
                id: session_message::Id::new("msg_prompt").unwrap(),
                session_id: id.clone(),
                input: session_pending::Message::decode(
                    &parse_json(
                        r#"{"type":"user","data":{"text":"Review this"},"delivery":"steer"}"#,
                    )
                    .unwrap(),
                )
                .unwrap(),
                event_id: event::Id::new("evt_admit").unwrap(),
                created: 3,
            })
            .await
            .unwrap();
        assert_eq!(
            sessions.pending_list_staged_async(&id).await.unwrap().len(),
            1
        );
        assert_eq!(sessions.promote_steers(&id, 4).await.unwrap(), 1);
        pipeline.sync().await.unwrap();

        let snapshots = std::iter::repeat_with(|| client.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        assert!(matches!(client.snapshot(), Err(Error::SnapshotLimit)));
        assert_eq!(sessions.project_list_staged_async().await.unwrap().len(), 1);
        assert_eq!(
            sessions
                .project_directories_staged_async(&project_id)
                .await
                .unwrap()
                .len(),
            1
        );
        let views = sessions
            .workspaces_when_ready_staged_async(false)
            .await
            .unwrap()
            .unwrap();
        let directory = views
            .iter()
            .find(|view| view.directory.as_str() == Some("/project/docs"))
            .unwrap();
        assert_eq!(
            sessions
                .workspace_when_ready_staged_async(&directory.id)
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .id,
            directory.id
        );
        assert!(
            sessions
                .pending_list_staged_async(&id)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            sessions.todos_staged_async(&id).await.unwrap()[0]
                .content
                .as_str(),
            Some("New todo")
        );
        assert_eq!(
            reviews.list_staged_async(&child_id).await.unwrap()[0].session_id,
            child_id
        );
        let page = orchestration
            .page_staged_async(&id, Some(1), None)
            .await
            .unwrap();
        assert_eq!(page.data[0].session_id, child_id);
        assert_eq!(page.summary.running.get(), 1);
        let after = sessions
            .snapshot_staged_async(&id, 100, None, &activity)
            .await
            .unwrap();
        assert_ne!(after.session.title, before.session.title);
        assert_ne!(after.watermark, before.watermark);
        assert_eq!(
            after.messages[0].id().as_lossless().as_str(),
            Some("msg_prompt")
        );
        drop(snapshots);
        let inventory = sessions
            .project_inventory_staged_async(&super::super::project::InventoryQuery {
                limit: 1,
                search: Some("DOcs".into()),
                after: None,
            })
            .await
            .unwrap();
        assert_eq!(
            inventory.data[0].directory.as_lossless().as_str(),
            Some("/project/docs")
        );
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn first_open_uses_the_unobserved_sessions_committed_projection() {
        let store = store();
        let sessions = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let client = store.client();
        client
            .submit(|tx| {
                MessageTable::insert(
                    tx,
                    &rows::Message {
                        session_id: "ses_one".into(),
                        id: "msg_unobserved".into(),
                        seq: 1,
                        time_created: 1,
                        time_updated: 1,
                        type_: "synthetic".into(),
                        data: parse_json(r#"{"text":"resident","time":{"created":1}}"#).unwrap(),
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        sessions.pipeline.sync().await.unwrap();
        let pins = std::iter::repeat_with(|| client.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        let result = sessions
            .snapshot_staged_async(
                &id,
                1,
                None,
                &crate::generation_activity::Service::new(0, 0),
            )
            .await
            .unwrap();
        assert_eq!(
            result.messages[0].id().as_lossless().as_str(),
            Some("msg_unobserved")
        );
        drop(pins);
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn transcript_rebuild_retries_after_background_admission_pressure() {
        let store = Store::disposable(
            Options {
                queue_capacity: 1,
                ..Options::core()
            },
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([72; 16], 1),
        )
        .unwrap();
        store
            .submit(|tx| {
                TranscriptRebuildTable::put(
                    tx,
                    &rows::TranscriptRebuild {
                        message_after: None,
                        session_after: None,
                        messages_done: 0,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        let (started, entered) = futures_channel::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let writer = store
            .submit(move |_| {
                let _ = started.send(());
                let _ = held.recv_timeout(std::time::Duration::from_secs(5));
                Ok(())
            })
            .unwrap();
        entered.await.unwrap();
        let queued = store.submit_background(|_| Ok(())).unwrap();
        let (settled, completion) = async_channel::bounded(1);
        let owner = store.client().downgrade();
        let _rebuild_observation = store.observe_projections(move |tables, _, _, _| {
            if tables.contains(&TranscriptRebuildTable::NAME)
                && owner
                    .upgrade()
                    .unwrap()
                    .snapshot()
                    .unwrap()
                    .get::<TranscriptRebuildTable>(&[])
                    .unwrap()
                    .is_none()
            {
                let _ = settled.try_send(());
                return false;
            }
            true
        });
        let pipeline = ReadPipeline::for_client(&store.client());
        pipeline.sync().await.unwrap();
        release.send(()).unwrap();
        writer.await.unwrap();
        queued.await.unwrap();
        let result =
            crate::exec::timeout(std::time::Duration::from_secs(2), completion.recv()).await;
        store.shutdown().unwrap();
        assert!(
            matches!(result, Ok(Ok(()))),
            "rebuild lost its wake after QueueFull"
        );
    }

    #[compio::test]
    async fn cold_projection_does_not_queue_behind_writer_maintenance() {
        let store = store();
        let (started, entered) = futures_channel::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let writer = store
            .submit(move |_| {
                let _ = started.send(());
                let _ = held.recv_timeout(std::time::Duration::from_secs(5));
                Ok(())
            })
            .unwrap();
        entered.await.unwrap();
        let pipeline = ReadPipeline::for_client(&store.client());
        let id = session::Id::new("ses_one").unwrap();
        let result =
            crate::exec::timeout(std::time::Duration::from_secs(1), pipeline.todos(&id)).await;
        let _ = release.send(());
        writer.await.unwrap();
        store.shutdown().unwrap();
        assert!(
            result
                .expect("read blocked by maintenance write")
                .unwrap()
                .is_empty()
        );
    }

    #[compio::test]
    async fn unrelated_projection_failure_does_not_poison_warm_session_reads() {
        let store = store();
        let sessions = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let pipeline = &sessions.pipeline;
        store
            .submit(|tx| SessionTable::insert(tx, &crate::test_support::record("ses_other")))
            .unwrap()
            .await
            .unwrap();
        let before = pipeline.todos(&id).await.unwrap();
        let pending = pipeline.pending(&id).await.unwrap();
        let pins = std::iter::repeat_with(|| store.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        store
            .submit(|tx| {
                TodoTable::put(
                    tx,
                    &rows::Todo {
                        session_id: "ses_other".into(),
                        content: "Other".into(),
                        status: "pending".into(),
                        priority: "medium".into(),
                        position: 0,
                        time_created: 1,
                        time_updated: 1,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        assert!(matches!(pipeline.sync().await, Err(Error::SnapshotLimit)));
        assert!(Arc::ptr_eq(&before, &pipeline.todos(&id).await.unwrap()));
        assert!(Arc::ptr_eq(&pending, &pipeline.pending(&id).await.unwrap()));
        store
            .submit(|tx| {
                TodoTable::put(
                    tx,
                    &rows::Todo {
                        session_id: "ses_one".into(),
                        content: "Updated".into(),
                        status: "pending".into(),
                        priority: "medium".into(),
                        position: 0,
                        time_created: 1,
                        time_updated: 1,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        assert!(matches!(
            pipeline.todos(&id).await,
            Err(Error::SnapshotLimit)
        ));
        drop(pins);
        assert_eq!(
            pipeline.todos(&id).await.unwrap()[0].content.as_str(),
            Some("Updated")
        );
        store.shutdown().unwrap();
        assert!(matches!(pipeline.todos(&id).await, Err(Error::Closed)));
    }

    #[compio::test]
    async fn workspace_reads_use_committed_rows_without_repairing_failed_staging() {
        let store = store();
        let service = Service::new(store.client());
        service.pipeline.sync().await.unwrap();
        let id = service.workspaces(true).unwrap().remove(0).id;
        let pins = std::iter::repeat_with(|| store.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        let primary = super::super::key(&id);
        assert!(
            store
                .submit(move |tx| tx.delete::<ViewTable>(&primary))
                .unwrap()
                .await
                .unwrap()
        );
        assert!(matches!(
            service.pipeline.sync().await,
            Err(Error::SnapshotLimit)
        ));
        drop(pins);
        let before = service.pipeline.state.committed_gen.load(Ordering::Acquire);
        assert!(
            service
                .workspace_when_ready_staged_async(&id)
                .await
                .unwrap()
                .unwrap()
                .is_none()
        );
        assert!(
            service
                .workspaces_when_ready_staged_async(true)
                .await
                .unwrap()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            service.pipeline.state.committed_gen.load(Ordering::Acquire),
            before
        );
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn unrelated_checkpoint_does_not_fence_workspace_reads() {
        let store = store();
        let pipeline = ReadPipeline::for_client(&store.client());
        pipeline.sync().await.unwrap();
        let before = pipeline.state.workspace_gen.load(Ordering::Acquire);
        let views = pipeline.workspaces().unwrap().unwrap().unwrap();
        ycoding_store::analytics::facts::ensure_consumer(&store.client(), "unrelated").unwrap();
        assert_eq!(pipeline.state.workspace_gen.load(Ordering::Acquire), before);
        assert!(Arc::ptr_eq(
            &views,
            &pipeline.workspaces().unwrap().unwrap().unwrap()
        ));
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn stale_cache_fill_cannot_resurrect_a_deleted_todo() {
        let store = store();
        let pipeline = ReadPipeline::for_client(&store.client());
        let id = session::Id::new("ses_one").unwrap();
        let todo = rows::Todo {
            session_id: id.as_lossless().clone(),
            content: "obsolete".into(),
            status: "pending".into(),
            priority: "medium".into(),
            position: 0,
            time_created: 2,
            time_updated: 2,
        };
        let key = TodoTable::primary_key(&todo);
        store
            .submit(move |tx| TodoTable::put(tx, &todo))
            .unwrap()
            .await
            .unwrap();
        pipeline.sync().await.unwrap();
        let previous = pipeline.state.todos.slot(&id);
        let stale = Service::todos_in(&store.snapshot().unwrap(), &id).unwrap();
        assert_eq!(stale.len(), 1);
        store
            .submit(move |tx| tx.delete::<TodoTable>(&key))
            .unwrap()
            .await
            .unwrap();
        let _ = previous.value.try_set(Arc::new(stale));
        assert!(!Arc::ptr_eq(&previous, &pipeline.state.todos.slot(&id)));
        assert!(pipeline.todos(&id).await.unwrap().is_empty());
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn invalidated_large_owner_warms_once_with_bounded_work_and_cold_read_stays_complete() {
        let store = store();
        let cache = Cache::new(Service::todos_in, |rows| rows.len() * size_of::<Todo>());
        let id = session::Id::new("ses_one").unwrap();
        let read = store.read_statement(1024);
        let client = read.client();
        cache.slot(&id);
        cache.warm(client, Collection::Todos);
        assert_eq!(read.usage().work, 0);
        store
            .submit(|tx| {
                for position in 0..300 {
                    TodoTable::insert(
                        tx,
                        &rows::Todo {
                            session_id: "ses_one".into(),
                            content: "large".into(),
                            status: "pending".into(),
                            priority: "medium".into(),
                            position,
                            time_created: 1,
                            time_updated: 1,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        cache.invalidate(&HashSet::from(["ses_one".into()]), false);
        cache.warm(client, Collection::Todos);
        let first = read.usage().work;
        assert_eq!(first, 1, "warming read more than the owner summary");
        assert!(!cache.slot(&id).value.is_initialized());
        cache.warm(client, Collection::Todos);
        assert_eq!(read.usage().work, first);
        assert_eq!(
            cache.read(&client.downgrade(), &id).await.unwrap().len(),
            300
        );
    }

    #[compio::test]
    async fn cqrs_oversized_collections_reuse_the_fill_until_owner_deletion() {
        let store = store();
        let service = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let text = "x".repeat(300 * 1024);
        service
            .admit(pending::Request {
                id: session_message::Id::new("msg_large").unwrap(),
                session_id: id.clone(),
                input: session_pending::Message::decode(
                    &parse_json(&format!(
                        r#"{{"type":"user","data":{{"text":"{text}"}},"delivery":"queue"}}"#
                    ))
                    .unwrap(),
                )
                .unwrap(),
                event_id: event::Id::new("evt_large").unwrap(),
                created: 2,
            })
            .await
            .unwrap();
        store
            .submit(move |tx| {
                TodoTable::insert(
                    tx,
                    &rows::Todo {
                        session_id: "ses_one".into(),
                        content: text.into(),
                        status: "pending".into(),
                        priority: "medium".into(),
                        position: 0,
                        time_created: 2,
                        time_updated: 2,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        service.pipeline.sync().await.unwrap();
        let pending = service.pending_list_staged_async(&id).await.unwrap();
        let todos = service.todos_staged_async(&id).await.unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(todos[0].content.len(), 300 * 1024);
        let pins = std::iter::repeat_with(|| store.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        let again = service.pending_list_staged_async(&id).await;
        let repeated = service.todos_staged_async(&id).await;
        let synchronous = (service.pending_list(&id), service.todos(&id));
        drop(pins);
        assert_eq!(again.expect("repeated oversized pending miss"), pending);
        assert_eq!(repeated.expect("repeated oversized todo miss"), todos);
        assert_eq!(synchronous.0.unwrap(), pending);
        assert_eq!(synchronous.1.unwrap(), todos);
        store
            .submit(|tx| rows::delete(tx, &"ses_one".into()))
            .unwrap()
            .await
            .unwrap();
        assert!(
            service
                .pending_list_staged_async(&id)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(service.todos_staged_async(&id).await.unwrap().is_empty());
    }

    #[test]
    fn removed_session_retires_query_slots_before_late_fills() {
        let store = store();
        let service = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let other = session::Id::new("ses_other").unwrap();
        let state = &service.pipeline.state;
        let survivor = state.todos.slot(&other);
        let late = state.todos.slot(&id);
        state.pending.slot(&id);
        state.current_diagnostics.slot(&id);
        state.step_diagnostics.slot(&id);
        state.skills.slot(&id);
        store
            .submit(|tx| rows::delete(tx, &"ses_one".into()))
            .unwrap()
            .wait()
            .unwrap();
        state.todos.admit(&id, &late, 1024);
        assert!(!state.todos.entries.load().contains_key(&id));
        assert!(!state.pending.entries.load().contains_key(&id));
        assert!(!state.current_diagnostics.entries.load().contains_key(&id));
        assert!(!state.step_diagnostics.entries.load().contains_key(&id));
        assert!(!state.skills.entries.load().contains_key(&id));
        assert!(Arc::ptr_eq(&state.todos.slot(&other), &survivor));
    }

    #[test]
    fn cqrs_cache_admission_charges_the_current_slot_once_and_evicts_by_bytes() {
        let cache = Cache::new(Service::todos_in, |rows| rows.len() * size_of::<Todo>());
        let a = session::Id::new("ses_a").unwrap();
        let b = session::Id::new("ses_b").unwrap();
        let c = session::Id::new("ses_c").unwrap();
        let d = session::Id::new("ses_d").unwrap();
        let e = session::Id::new("ses_e").unwrap();
        let old = cache.slot(&a);
        cache.admit(&a, &old, MAX_ENTRY_BYTES);
        cache.invalidate(&HashSet::from(["ses_a".into()]), false);
        let current = cache.slot(&a);
        cache.admit(&a, &current, MAX_ENTRY_BYTES);
        cache.admit(&a, &old, usize::MAX);
        cache.admit(&b, &cache.slot(&b), MAX_ENTRY_BYTES);
        cache.admit(&d, &cache.slot(&d), MAX_ENTRY_BYTES);
        cache.admit(&e, &cache.slot(&e), MAX_ENTRY_BYTES);
        assert!(Arc::ptr_eq(&current, &cache.slot(&a)));
        cache.admit(&c, &cache.slot(&c), 1);
        let entries = cache.entries.load_full();
        assert_eq!(entries.len(), 4);
        assert!(!entries.contains_key(&b));
        assert_eq!(entries[&a].1, MAX_ENTRY_BYTES);
        assert_eq!(entries[&c].1, 1);
        cache.admit(&b, &cache.slot(&b), usize::MAX);
        assert!(!cache.entries.load().contains_key(&b));
    }

    #[compio::test]
    async fn review_cqrs_pending_flags_follow_commits_during_index_recovery() {
        let store = store();
        let service = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        service.pipeline.sync().await.unwrap();
        let pins = std::iter::repeat_with(|| store.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        let insert = |compact: bool| {
            store
                .submit(move |tx| {
                    PendingTable::insert(
                        tx,
                        &Pending {
                            id: if compact { "msg_compact" } else { "msg_steer" }.into(),
                            session_id: "ses_one".into(),
                            type_: if compact { "compaction" } else { "user" }.into(),
                            data: parse_json(if compact {
                                "{}"
                            } else {
                                r#"{"text":"queued"}"#
                            })
                            .unwrap(),
                            delivery: (!compact).then(|| "steer".into()),
                            admitted_seq: if compact { 2 } else { 1 },
                            time_created: 2,
                        },
                    )
                })
                .unwrap()
        };
        insert(false).await.unwrap();
        drop(pins);
        assert!(service.index_is_degraded());
        let read = store.read_statement(3);
        let bounded = Service::new(read.client().clone());
        assert!(bounded.has_eligible_pending(&id).unwrap());
        assert!(bounded.has_pending(&id).unwrap());
        assert!(!bounded.has_pending_compaction(&id).unwrap());
        assert_eq!(read.usage().tables.get("session_collection_page"), Some(&3));
        assert!(
            matches!(service.has_eligible_pending(&id), Ok(true)),
            "eligibility failed with the index recovering"
        );
        assert!(service.has_pending(&id).unwrap());
        assert!(!service.has_pending_compaction(&id).unwrap());
        insert(true).await.unwrap();
        assert!(service.has_pending_compaction(&id).unwrap());
        assert!(!service.has_eligible_pending(&id).unwrap());
        store
            .submit(|tx| rows::delete(tx, &"ses_one".into()))
            .unwrap()
            .await
            .unwrap();
        assert!(!service.has_pending(&id).unwrap());
        assert!(!service.has_pending_compaction(&id).unwrap());
        assert!(!service.has_eligible_pending(&id).unwrap());
        assert!(service.index_is_degraded());
    }

    #[test]
    fn cqrs_pending_flags_survive_restart_and_clear_after_compaction_deletion() {
        let dir =
            std::env::temp_dir().join(format!("ycoding-pending-flags-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("core.redb");
        let catalog = native::catalog(native::DatabaseKind::Core);
        let store =
            Store::initialize(&path, Options::core(), catalog, Metadata::new([73; 16], 1)).unwrap();
        seed(&store);
        store
            .submit(|tx| {
                for seq in 0..=130 {
                    let compact = seq == 130;
                    PendingTable::insert(
                        tx,
                        &Pending {
                            id: format!("msg_p{seq}").into(),
                            session_id: "ses_one".into(),
                            type_: if compact { "compaction" } else { "user" }.into(),
                            data: parse_json(if compact {
                                "{}"
                            } else {
                                r#"{"text":"queued"}"#
                            })
                            .unwrap(),
                            delivery: (!compact).then(|| "queue".into()),
                            admitted_seq: seq,
                            time_created: 2,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        store.shutdown().unwrap();
        let store = Store::open(&path, Options::core(), catalog).unwrap();
        let service = Service::new(store.client());
        let read = store.read_statement(1024);
        let bounded = Service::new(read.client().clone());
        let id = session::Id::new("ses_one").unwrap();
        assert!(bounded.has_pending_compaction(&id).unwrap());
        assert!(!bounded.has_eligible_pending(&id).unwrap());
        store
            .submit(|tx| tx.delete::<PendingTable>(&super::super::key(&"msg_p130".into())))
            .unwrap()
            .wait()
            .unwrap();
        assert!(!bounded.has_pending_compaction(&id).unwrap());
        assert!(bounded.has_eligible_pending(&id).unwrap());
        store
            .submit(|tx| rows::delete(tx, &"ses_one".into()))
            .unwrap()
            .wait()
            .unwrap();
        assert!(!bounded.has_eligible_pending(&id).unwrap());
        drop((service, bounded));
        store.shutdown().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(read.usage().work, 0, "pending flags scanned owner payloads");
    }

    #[test]
    fn review_cqrs_sync_collection_reuses_worker_fill_before_async_repoll() {
        use std::sync::mpsc;

        struct Completed(mpsc::Sender<()>);
        impl Wake for Completed {
            fn wake(self: Arc<Self>) {
                let _ = self.0.send(());
            }
        }

        static GATE: OnceLock<Mutex<mpsc::Receiver<()>>> = OnceLock::new();
        let (release, held) = mpsc::channel();
        GATE.set(Mutex::new(held)).unwrap();
        let cache = Cache::new(
            |snapshot, id| {
                GATE.get()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
                Service::todos_in(snapshot, id)
            },
            |rows| rows.len() * size_of::<Todo>(),
        );
        let store = store();
        let id = session::Id::new("ses_one").unwrap();
        let client = store.client().downgrade();
        let (notify, ready) = mpsc::channel();
        let waker = Waker::from(Arc::new(Completed(notify)));
        let mut staged = pin!(cache.read(&client, &id));
        assert!(
            staged
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        release.send(()).unwrap();
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let pins = std::iter::repeat_with(|| store.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        let sync = cache.read_now(&store.client(), &id);
        drop(pins);
        assert!(
            matches!(sync, Ok(rows) if rows.is_empty()),
            "sync caller attempted a second Store read"
        );
        assert!(staged.now_or_never().unwrap().unwrap().is_empty());
    }

    #[test]
    fn cqrs_warming_does_not_duplicate_an_inflight_owner_query() {
        let store = store();
        store
            .submit(|tx| {
                TodoTable::insert(
                    tx,
                    &rows::Todo {
                        session_id: "ses_one".into(),
                        content: "one".into(),
                        status: "pending".into(),
                        priority: "medium".into(),
                        position: 0,
                        time_created: 2,
                        time_updated: 2,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();
        let cache = Cache::new(Service::todos_in, |rows| rows.len() * size_of::<Todo>());
        let id = session::Id::new("ses_one").unwrap();
        cache.slot(&id);
        cache.invalidate(&HashSet::from(["ses_one".into()]), false);
        let slot = cache.slot(&id);
        let mut query = pin!(slot.value.get_or_init(std::future::pending));
        assert!(
            query
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        let read = store.read_statement(256);
        cache.warm(read.client(), Collection::Todos);
        assert_eq!(read.usage().work, 0, "warmer read the query's rows again");
    }

    #[compio::test]
    async fn cold_reads_do_not_enqueue_projection_work() {
        let store = store();
        let service = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        service.pipeline.sync().await.unwrap();
        let generation = || service.pipeline.state.committed_gen.load(Ordering::Acquire);
        let before = generation();
        assert!(
            service
                .pending_list_staged_async(&id)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(service.todos_staged_async(&id).await.unwrap().is_empty());
        assert_eq!(generation(), before, "a query scheduled a projection batch");
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn cold_family_reads_use_the_published_index_without_a_store_permit() {
        let store = store();
        let sessions = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        let children = orchestration::Service::new(sessions.clone(), Arc::new(IdleExecution));
        let reviews = review::Service::new(sessions.clone(), Arc::new(IdleExecution));
        sessions.pipeline.sync().await.unwrap();
        let pins = std::iter::repeat_with(|| store.snapshot())
            .map_while(Result::ok)
            .collect::<Vec<_>>();
        assert!(reviews.list_staged_async(&id).await.unwrap().is_empty());
        assert!(
            children
                .page_staged_async(&id, None, None)
                .await
                .unwrap()
                .data
                .is_empty()
        );
        drop(pins);
        store.shutdown().unwrap();
    }

    #[compio::test]
    #[ignore = "matched Session switching benchmark"]
    async fn switching_prepared_session_views() {
        let store = store();
        let sessions = Service::new(store.client());
        let children = orchestration::Service::new(sessions.clone(), Arc::new(IdleExecution));
        let reviews = review::Service::new(sessions.clone(), Arc::new(IdleExecution));
        let ids: Vec<_> = (0..128)
            .map(|i| session::Id::new(format!("ses_switch_{i}")).unwrap())
            .collect();
        let seed = ids.clone();
        store
            .submit(move |tx| {
                for id in seed {
                    let row = crate::test_support::record(id.as_lossless().as_str().unwrap());
                    SessionTable::insert(tx, &row)?;
                    TodoTable::put(
                        tx,
                        &rows::Todo {
                            session_id: row.id,
                            content: "Review".into(),
                            status: "pending".into(),
                            priority: "medium".into(),
                            position: 0,
                            time_created: 2,
                            time_updated: 2,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        sessions.pipeline.sync().await.unwrap();
        for width in [1, 32, 128] {
            let mut samples = Vec::new();
            let start = std::time::Instant::now();
            for i in 0..1024 {
                let id = &ids[i % width];
                let now = std::time::Instant::now();
                assert!(
                    sessions
                        .pending_list_staged_async(id)
                        .await
                        .unwrap()
                        .is_empty()
                );
                assert_eq!(sessions.todos_staged_async(id).await.unwrap().len(), 1);
                assert!(reviews.list_staged_async(id).await.unwrap().is_empty());
                assert!(
                    children
                        .page_staged_async(id, None, None)
                        .await
                        .unwrap()
                        .data
                        .is_empty()
                );
                samples.push(now.elapsed().as_nanos());
            }
            let rate = 1024.0 / start.elapsed().as_secs_f64();
            samples.sort_unstable();
            println!(
                "switch_ns width={width} n=1024 p50={} p95={} p99={} max={} switches_per_s={rate:.1}",
                samples[511], samples[972], samples[1013], samples[1023]
            );
        }
        store.shutdown().unwrap();
    }

    #[compio::test]
    async fn isolated_cold_collections_read_only_prepared_pages_after_invalidation() {
        let store = store();
        let service = Service::new(store.client());
        let id = session::Id::new("ses_one").unwrap();
        store
            .submit(|tx| {
                let payload = "x".repeat(32 * 1024);
                for position in (0..513).rev() {
                    let content: LosslessString = format!("{position}-{payload}").into();
                    PendingTable::insert(
                        tx,
                        &Pending {
                            id: format!("msg_{position}").into(),
                            session_id: "ses_one".into(),
                            type_: "user".into(),
                            data: ObjectEncoder::new().field("text", &content).finish(),
                            delivery: Some("queue".into()),
                            admitted_seq: position,
                            time_created: 1,
                        },
                    )?;
                    TodoTable::insert(
                        tx,
                        &rows::Todo {
                            session_id: "ses_one".into(),
                            content,
                            status: "pending".into(),
                            priority: "medium".into(),
                            position,
                            time_created: 1,
                            time_updated: 1,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        service.pipeline.sync().await.unwrap();
        let read = store.read_statement(64);
        let bounded = Service::new(read.client().clone());
        let pending = bounded.pending_list(&id);
        let todos = bounded.todos(&id);
        assert!(
            pending.is_ok() && todos.is_ok(),
            "cold owner scanned source rows: {:?}",
            read.usage()
        );
        let pending = pending.unwrap();
        let todos = todos.unwrap();
        assert_eq!((pending.len(), todos.len()), (513, 513));
        assert_eq!(pending[512].id.as_str(), Some("msg_512"));
        assert!(todos[128].content.as_str().unwrap().starts_with("128-"));
        assert!(
            !service
                .pipeline
                .state
                .pending
                .entries
                .load()
                .contains_key(&id)
        );
        assert!(
            !service
                .pipeline
                .state
                .todos
                .entries
                .load()
                .contains_key(&id)
        );
        drop((pending, todos));
        let before = read.usage().work;
        let previous = store.snapshot().unwrap();
        store
            .submit(|tx| {
                let key = super::super::key(&"msg_128".into());
                let mut row = tx.get::<PendingTable>(&key)?.unwrap();
                row.delivery = Some("steer".into());
                PendingTable::put(tx, &row)?;
                tx.delete::<PendingTable>(&super::super::key(&"msg_512".into()))?;
                tx.delete::<TodoTable>(&ycoding_store::tuple_key(&[
                    ycoding_store::KeyPart::String(&"ses_one".into()),
                    ycoding_store::KeyPart::I64(0),
                ]))?;
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        let pending = bounded.pending_list(&id).unwrap();
        let todos = bounded.todos(&id).unwrap();
        assert_eq!((pending.len(), todos.len()), (512, 512));
        assert_eq!(
            pending[128].delivery.as_ref().unwrap().as_str(),
            Some("steer")
        );
        assert!(todos[0].content.as_str().unwrap().starts_with("1-"));
        assert!(read.usage().work > before);
        assert!(
            read.usage()
                .tables
                .keys()
                .all(|name| *name == "session_collection_page")
        );
        assert_eq!(Service::pending_list_in(&previous, &id).unwrap().len(), 513);
        assert_eq!(Service::todos_in(&previous, &id).unwrap().len(), 513);
        drop(previous);
        store
            .submit(|tx| rows::delete(tx, &"ses_one".into()))
            .unwrap()
            .await
            .unwrap();
        while store.submit(rows::reclaim_next).unwrap().await.unwrap() {}
        assert!(
            service
                .pending_list_staged_async(&id)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(service.todos_staged_async(&id).await.unwrap().is_empty());
    }

    #[compio::test]
    async fn isolated_pending_reassignment_retires_only_the_old_and_new_owners() {
        let store = store();
        let service = Service::new(store.client());
        let first = session::Id::new("ses_one").unwrap();
        let second = session::Id::new("ses_other").unwrap();
        let unaffected = session::Id::new("ses_third").unwrap();
        store
            .submit(|tx| {
                SessionTable::insert(tx, &crate::test_support::record("ses_other"))?;
                SessionTable::insert(tx, &crate::test_support::record("ses_third"))?;
                PendingTable::insert(
                    tx,
                    &Pending {
                        id: "msg_moving".into(),
                        session_id: "ses_one".into(),
                        type_: "user".into(),
                        data: ObjectEncoder::new().field("text", "before").finish(),
                        delivery: Some("queue".into()),
                        admitted_seq: 1,
                        time_created: 2,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
        let previous = service.pending_list_shared(&first).await.unwrap();
        assert_eq!(previous.len(), 1);
        assert!(
            service
                .pending_list_shared(&second)
                .await
                .unwrap()
                .is_empty()
        );
        let untouched = service.pending_list_shared(&unaffected).await.unwrap();
        let todo = service.todos_shared(&first).await.unwrap();
        store
            .submit(|tx| {
                let mut row = tx
                    .get::<PendingTable>(&super::super::key(&"msg_moving".into()))?
                    .unwrap();
                row.session_id = "ses_other".into();
                PendingTable::put(tx, &row)
            })
            .unwrap()
            .await
            .unwrap();
        assert!(
            service
                .pending_list_shared(&first)
                .await
                .unwrap()
                .is_empty()
        );
        let moved = service.pending_list_shared(&second).await.unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].session_id, *second.as_lossless());
        assert!(Arc::ptr_eq(
            &untouched,
            &service.pending_list_shared(&unaffected).await.unwrap()
        ));
        assert!(Arc::ptr_eq(
            &todo,
            &service.todos_shared(&first).await.unwrap()
        ));
        store
            .submit(|tx| {
                let mut row = tx
                    .get::<PendingTable>(&super::super::key(&"msg_moving".into()))?
                    .unwrap();
                row.delivery = Some("steer".into());
                PendingTable::put(tx, &row)
            })
            .unwrap()
            .await
            .unwrap();
        let updated = service.pending_list_shared(&second).await.unwrap();
        assert_eq!(moved[0].delivery.as_ref().unwrap().as_str(), Some("queue"));
        assert_eq!(
            updated[0].delivery.as_ref().unwrap().as_str(),
            Some("steer")
        );
        assert!(Arc::ptr_eq(
            &updated,
            &service.pending_list_shared(&second).await.unwrap()
        ));
        assert!(Arc::ptr_eq(
            &untouched,
            &service.pending_list_shared(&unaffected).await.unwrap()
        ));
    }

    #[compio::test]
    async fn isolated_directory_deadline_observes_external_removal_without_reads_or_commits() {
        let store = store();
        let service = Service::new(store.client());
        let root = std::env::temp_dir().join(format!("ycoding-reconcile-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = LosslessString::from(root.to_str().unwrap());
        let directory = Directory {
            project_id: "prj_one".into(),
            directory: path.clone(),
            type_: None,
            strategy: None,
            time_created: 2,
        };
        store
            .submit(move |tx| DirectoryTable::insert(tx, &directory))
            .unwrap()
            .await
            .unwrap();
        service.pipeline.reconcile_directories().await.unwrap();
        let query = super::super::project::InventoryQuery {
            limit: 2,
            search: Some(path),
            after: None,
        };
        let available = || service.project_inventory(&query).unwrap().data[0].available;
        assert!(available());
        std::fs::remove_dir(&root).unwrap();
        let observed = service
            .pipeline
            .state
            .wait_for(|_| (!available()).then_some(()), u64::MAX);
        crate::exec::timeout(super::super::project::RECONCILE_INTERVAL * 2, observed)
            .await
            .unwrap()
            .unwrap();
        assert!(!available());
    }

    #[compio::test]
    async fn isolated_shutdown_returns_before_a_stalled_projection_and_tracks_retirement() {
        let store = store();
        let pipeline = ReadPipeline::for_client(&store.client());
        pipeline.sync().await.unwrap();
        let (started, entered) = std::sync::mpsc::channel();
        let (release, hold) = std::sync::mpsc::channel();
        *pipeline.state.before_read.lock().unwrap() = Some(Box::new(move || {
            started.send(()).unwrap();
            let _ = hold.recv_timeout(Duration::from_secs(3));
        }));
        pipeline.state.enqueue(|_, _| {});
        entered.recv_timeout(Duration::from_secs(5)).unwrap();
        store.shutdown().unwrap();
        let released_before_deadline = release.send(()).is_ok();
        crate::exec::timeout(Duration::from_secs(2), pipeline.state.retired.wait())
            .await
            .unwrap()
            .unwrap_err();
        assert!(!pipeline.state.dirty.lock().unwrap().active);
        assert!(
            released_before_deadline,
            "shutdown waited indefinitely on the read worker"
        );
        assert!(matches!(pipeline.sync().await, Err(Error::Closed)));
    }

    #[compio::test]
    async fn closing_an_idle_store_stops_the_worker() {
        let store = store();
        let pipeline = ReadPipeline::for_client(&store.client());
        pipeline.sync().await.unwrap();
        store.shutdown().unwrap();
        crate::exec::timeout(Duration::from_secs(2), pipeline.state.retired.wait())
            .await
            .unwrap()
            .unwrap_err();
        assert!(!pipeline.state.dirty.lock().unwrap().active);
        assert!(matches!(pipeline.sync().await, Err(Error::Closed)));
    }

    #[test]
    fn observer_retirement_fences_staging_snapshots_even_after_the_last_service_drops() {
        use std::sync::mpsc;

        let runtime = compio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("ycoding-staging-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("core.redb");
        let catalog = native::catalog(native::DatabaseKind::Core);
        let mut store =
            Store::initialize(&path, Options::core(), catalog, Metadata::new([74; 16], 1)).unwrap();
        seed(&store);
        let id = session::Id::new("ses_one").unwrap();
        for stall in [true, false] {
            let client = store.client();
            let service = Service::new(client.clone());
            runtime.block_on(service.pipeline.sync()).unwrap();
            runtime.block_on(service.skills_async(&id, &[])).unwrap();
            let state = service.pipeline.state.clone();
            let (started, entered) = mpsc::channel();
            let (release, held) = mpsc::channel();
            *state.after_snapshot.lock().unwrap() = Some(Box::new(move || {
                started.send(()).unwrap();
                held.recv_timeout(Duration::from_secs(10)).unwrap();
            }));
            let change = if stall {
                crate::session::lifecycle::Change::Pin
            } else {
                crate::session::lifecycle::Change::Unpin
            };
            assert!(runtime.block_on(service.change(&id, change)).unwrap());
            entered.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(client.active_snapshots(), 1);
            if stall {
                drop(service);
                let result = store.shutdown_within(Duration::from_secs(5));
                release.send(()).unwrap();
                assert!(
                    matches!(
                        result,
                        Err(Error::Domain {
                            kind: "projection_shutdown_timeout",
                            ..
                        })
                    ),
                    "shutdown with a pinned staging snapshot: {result:?}"
                );
                runtime.block_on(async {
                    crate::exec::timeout(Duration::from_secs(2), state.retired.wait())
                        .await
                        .unwrap()
                        .unwrap_err();
                });
            } else {
                let _release = client.observe_shutdown(move || release.send(()).unwrap());
                store.shutdown().unwrap();
                assert!(matches!(
                    runtime.block_on(service.pipeline.sync()),
                    Err(Error::Closed)
                ));
            }
            assert_eq!(client.active_snapshots(), 0);
            store = Store::open(&path, Options::core(), catalog).unwrap();
            let row = store
                .snapshot()
                .unwrap()
                .get::<SessionTable>(&super::super::key(id.as_lossless()))
                .unwrap()
                .unwrap();
            assert_eq!(row.time_pinned.is_some(), stall);
        }
        store.shutdown().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[compio::test]
    async fn fair_warming_resumes_across_budgeted_passes_without_starving_later_sessions() {
        let store = store();
        let ids = (0..12)
            .map(|index| session::Id::new(format!("ses_{index:02}")).unwrap())
            .collect::<Vec<_>>();
        store
            .submit({
                let ids = ids.clone();
                move |tx| {
                    for id in &ids {
                        SessionTable::insert(
                            tx,
                            &crate::test_support::record(id.as_lossless().as_str().unwrap()),
                        )?;
                        for position in 0..8 {
                            TodoTable::insert(
                                tx,
                                &rows::Todo {
                                    session_id: id.as_lossless().clone(),
                                    content: format!("item-{position}").into(),
                                    status: "pending".into(),
                                    priority: "medium".into(),
                                    position,
                                    time_created: 1,
                                    time_updated: 1,
                                },
                            )?;
                        }
                    }
                    Ok(())
                }
            })
            .unwrap()
            .await
            .unwrap();
        let cache = Cache::new(Service::todos_in, |rows| rows.len() * size_of::<Todo>());
        for id in &ids {
            cache.slot(id);
        }
        let all_keys = ids
            .iter()
            .map(|id| id.as_lossless().clone())
            .collect::<HashSet<_>>();
        cache.invalidate(&all_keys, false);

        let first = cache.warm_with_budget(&store.client(), Collection::Todos, 32);
        assert!(
            first.has_more,
            "first pass should hit budget and request continuation"
        );
        assert!(
            first.made_progress,
            "first pass should warm at least one session"
        );
        let warmed_after_first = ids
            .iter()
            .filter(|id| cache.slot(id).value.is_initialized())
            .count();
        assert!(
            warmed_after_first > 0 && warmed_after_first < ids.len(),
            "expected partial progress on first pass, got {warmed_after_first}"
        );

        let mut passes = 1usize;
        let mut status = first;
        while status.has_more {
            passes += 1;
            assert!(
                passes <= 20,
                "warming did not converge across continuations"
            );
            status = cache.warm_with_budget(&store.client(), Collection::Todos, 32);
        }
        for id in &ids {
            let slot = cache.slot(id);
            assert!(
                slot.value.is_initialized(),
                "session {} was starved during warming",
                id.as_lossless().as_str().unwrap()
            );
            assert_eq!(slot.value.get().unwrap().len(), 8);
        }
        store.shutdown().unwrap();
    }

    #[test]
    fn invalidate_preserves_last_access_so_cold_entries_do_not_evict_hot_sessions() {
        let cache = Cache::new(Service::todos_in, |rows| rows.len() * size_of::<Todo>());
        let cold = session::Id::new("ses_cold").unwrap();
        let hot = session::Id::new("ses_hot").unwrap();
        let cold_slot = cache.slot(&cold);
        let cold_ts = cold_slot.last_access.load(Ordering::Relaxed);
        let hot_slot = cache.slot(&hot);
        let hot_ts = hot_slot.last_access.load(Ordering::Relaxed);
        assert!(hot_ts > cold_ts);

        cache.invalidate(&HashSet::from(["ses_cold".into()]), false);
        let invalidated_cold = &cache.entries.load_full()[&cold].0;
        assert_eq!(
            invalidated_cold.last_access.load(Ordering::Relaxed),
            cold_ts
        );
        assert!(invalidated_cold.last_access.load(Ordering::Relaxed) < hot_ts);

        // Fill remaining capacity up to CACHE_CAPACITY; the next insertion must evict `cold`, not `hot`.
        for index in 0..(CACHE_CAPACITY - 2) {
            let filler = session::Id::new(format!("ses_fill_{index:02}")).unwrap();
            cache.slot(&filler);
        }
        let overflow = session::Id::new("ses_overflow").unwrap();
        cache.slot(&overflow);
        let entries = cache.entries.load_full();
        assert!(
            !entries.contains_key(&cold),
            "cold invalidated entry should be evicted first"
        );
        assert!(
            entries.contains_key(&hot),
            "hot session should survive eviction"
        );
    }

    #[test]
    fn single_oversized_entry_cannot_evict_cached_sessions() {
        let cache = Cache::new(Service::todos_in, |rows| rows.len() * size_of::<Todo>());
        let a = session::Id::new("ses_a").unwrap();
        let b = session::Id::new("ses_b").unwrap();
        let giant = session::Id::new("ses_giant").unwrap();
        cache.admit(&a, &cache.slot(&a), MAX_WARM_BYTES);
        cache.admit(&b, &cache.slot(&b), MAX_WARM_BYTES);
        cache.admit(&giant, &cache.slot(&giant), MAX_ENTRY_BYTES + 1);
        let entries = cache.entries.load_full();
        assert!(!entries.contains_key(&giant));
        assert!(entries.contains_key(&a));
        assert!(entries.contains_key(&b));
    }

    #[compio::test]
    async fn diagnostic_table_writes_invalidate_only_their_owning_session() {
        use ycoding_store::resources::DiagnosticRequest;
        use ycoding_store::session::DiagnosticMessage;

        let store = store();
        store
            .submit(|tx| SessionTable::insert(tx, &crate::test_support::record("ses_two")))
            .unwrap()
            .await
            .unwrap();
        let client = store.client();
        let pipeline = ReadPipeline::for_client(&client);
        let one = session::Id::new("ses_one").unwrap();
        let two = session::Id::new("ses_two").unwrap();

        let one_cur_before = pipeline.current_diagnostics(&client, &one).unwrap();
        let one_step_before = pipeline.step_diagnostics(&client, &one).unwrap();
        let two_cur_before = pipeline.current_diagnostics(&client, &two).unwrap();
        let two_step_before = pipeline.step_diagnostics(&client, &two).unwrap();

        let model_ref = Document::from_domain(
            &model::Ref::decode(&parse_json(r#"{"id":"model","providerID":"test"}"#).unwrap())
                .unwrap(),
        )
        .unwrap();
        store
            .submit(move |tx| {
                DiagnosticRequestTable::put(
                    tx,
                    &DiagnosticRequest {
                        id: "req_diag_1".into(),
                        session_id: "ses_one".into(),
                        request: 1,
                        step: 1,
                        assistant_message_id: None,
                        model: model_ref,
                        timing: None,
                        cost: None,
                        invalidation: "none".into(),
                        namespace: "ns".into(),
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();

        let one_cur_after_req = pipeline.current_diagnostics(&client, &one).unwrap();
        let one_step_after_req = pipeline.step_diagnostics(&client, &one).unwrap();
        let two_cur_after_req = pipeline.current_diagnostics(&client, &two).unwrap();
        let two_step_after_req = pipeline.step_diagnostics(&client, &two).unwrap();
        assert!(!Arc::ptr_eq(&one_cur_before, &one_cur_after_req));
        assert!(!Arc::ptr_eq(&one_step_before, &one_step_after_req));
        assert!(Arc::ptr_eq(&two_cur_before, &two_cur_after_req));
        assert!(Arc::ptr_eq(&two_step_before, &two_step_after_req));

        store
            .submit(|tx| {
                DiagnosticMessageTable::put(
                    tx,
                    &DiagnosticMessage {
                        id: "msg_diag_1".into(),
                        session_id: "ses_one".into(),
                        seq: 1,
                        measured: None,
                        compaction: None,
                        completed: 0,
                        legacy: 0,
                        skill_status: 0,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();

        let one_cur_after_msg = pipeline.current_diagnostics(&client, &one).unwrap();
        let one_step_after_msg = pipeline.step_diagnostics(&client, &one).unwrap();
        let two_cur_after_msg = pipeline.current_diagnostics(&client, &two).unwrap();
        let two_step_after_msg = pipeline.step_diagnostics(&client, &two).unwrap();
        assert!(!Arc::ptr_eq(&one_cur_after_req, &one_cur_after_msg));
        assert!(!Arc::ptr_eq(&one_step_after_req, &one_step_after_msg));
        assert!(Arc::ptr_eq(&two_cur_before, &two_cur_after_msg));
        assert!(Arc::ptr_eq(&two_step_before, &two_step_after_msg));
        store.shutdown().unwrap();
    }
}
use super::{
    diagnostics::{self, StepDiagnostics},
    index::SessionIndex,
    provider_request,
    store::Service,
    todo::Todo,
    workspace_view::{Readiness, StagedViews, readiness_in},
};
use arc_swap::{ArcSwap, ArcSwapOption};
use async_lock::OnceCell;
use futures_util::FutureExt;
use maitake_sync::WaitQueue;
use std::{
    collections::{HashMap, HashSet},
    fmt,
    pin::pin,
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use ycoding_schema::{LosslessString, session};
use ycoding_store::{
    Client, Error, Snapshot, TableSpec, WeakClient,
    analytics::facts::{BackfillTable, CursorTable, FactTable},
    analytics::operations::{self, Metric, Outcome},
    resources::{DiagnosticRequestTable, RequestTable, UsageTable},
    session::{
        DiagnosticMessageTable, MessageTable, Pending, PendingTable, SessionTable, TodoTable,
        TranscriptCheckpointTable, TranscriptRebuildTable, collection::Collection,
    },
    workspace_view::ViewTable,
};

const CACHE_CAPACITY: usize = 64;
const MAX_DIRTY_KEYS: usize = 4096;
const MAX_DIRTY_BYTES: usize = 4 * 1024 * 1024;

type Registry = Vec<(WeakClient, Weak<ReadPipeline>)>;
type Prepared<T> = Result<Arc<T>, SharedError>;
type Cached<T> = HashMap<session::Id, (Arc<CacheEntry<T>>, usize)>;

pub struct ReadPipeline {
    pub(super) checked: super::runner::success::Pending,
    state: Arc<State>,
    _projection_observation: ycoding_store::ProjectionObservation,
    _shutdown_observation: ycoding_store::ShutdownObservation,
}

struct State {
    client: WeakClient,
    dirty: Mutex<DirtyState>,
    probes: Arc<super::project::DirectoryProbes>,
    paths_revision: AtomicU64,
    directory_request: AtomicU64,
    directory_ready: AtomicU64,
    retired: WaitQueue,
    #[cfg(test)]
    before_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    after_snapshot: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    ready_wait: WaitQueue,
    committed_gen: AtomicU64,
    index: Arc<SessionIndex>,
    workspace_gen: AtomicU64,
    staged_gen: AtomicU64,
    failure: ArcSwapOption<Failure>,
    workspaces: ArcSwapOption<WorkspaceState>,
    pending: Arc<Cache<Vec<Pending>>>,
    todos: Arc<Cache<Vec<Todo>>>,
    current_diagnostics: Arc<Cache<diagnostics::Current>>,
    step_diagnostics: Arc<Cache<Option<StepDiagnostics>>>,
    skills: Arc<Cache<super::skill_status::Prepared>>,
    observed: AtomicU64,
    transcript_cache: super::transcript::Cache,
}

struct WorkspaceState {
    generation: u64,
    readiness: Result<Readiness, SharedError>,
    views: Option<Prepared<StagedViews>>,
}

#[derive(Clone, Debug)]
struct SharedError(Arc<Error>);

impl fmt::Display for SharedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for SharedError {}

impl From<Error> for SharedError {
    fn from(error: Error) -> Self {
        Self(Arc::new(error))
    }
}

impl SharedError {
    fn error(&self) -> Error {
        match self.0.as_ref() {
            Error::Domain { kind, message } => Error::Domain { kind, message },
            Error::Rejected(reason) => Error::Rejected(reason),
            Error::UnregisteredTable(name) => Error::UnregisteredTable(name),
            Error::UnregisteredIndex => Error::UnregisteredIndex,
            Error::SnapshotLimit => Error::SnapshotLimit,
            Error::DiskFull => Error::DiskFull,
            Error::Closed => Error::Closed,
            Error::WriterFenced => Error::WriterFenced,
            _ => Error::Record(Box::new(self.clone())),
        }
    }
}

struct Failure {
    generation: u64,
    error: SharedError,
}

#[derive(Default)]
struct DirtyState {
    stopped: bool,
    transcript_maintenance: bool,
    active: bool,
    notified: bool,
    backlog: Option<schedule::Work>,
    rejected: u32,
    submit_after: Option<std::time::Instant>,
    changes: Changes,
}

#[derive(Default)]
struct Changes {
    views: Keys,
    readiness: bool,
}

#[derive(Default)]
struct Keys {
    bytes: usize,
    all: bool,
    keys: HashSet<Vec<u8>>,
}

impl Keys {
    fn widen(&mut self) {
        *self = Self {
            all: true,
            ..Self::default()
        };
    }
    fn add(&mut self, key: &[u8]) {
        if self.all || self.keys.contains(key) {
            return;
        }
        self.bytes += key.len();
        if self.keys.len() >= MAX_DIRTY_KEYS || self.bytes > MAX_DIRTY_BYTES {
            self.widen();
        } else {
            self.keys.insert(key.to_vec());
        }
    }

    fn observe(
        &mut self,
        table: &'static str,
        tables: &[&'static str],
        keys: &[(&'static str, Vec<u8>)],
    ) {
        if self.all || !tables.contains(&table) {
            return;
        }
        let mut matching = keys.iter().filter(|(name, _)| *name == table).peekable();
        if matching.peek().is_none() {
            self.widen();
            return;
        }
        for (_, key) in matching {
            self.add(key);
        }
    }

    fn merge_into(self, target: &mut Self) {
        if self.all {
            target.widen();
            return;
        }
        for key in self.keys {
            target.add(&key);
        }
    }
}

impl Changes {
    fn merge_into(self, target: &mut Self) {
        self.views.merge_into(&mut target.views);
        target.readiness |= self.readiness;
    }
}

#[derive(Default)]
struct Owners {
    bytes: usize,
    ids: HashSet<LosslessString>,
    all: bool,
}

impl Owners {
    fn widen(&mut self) {
        *self = Self {
            all: true,
            ..Self::default()
        };
    }
    fn insert(&mut self, id: LosslessString) {
        if self.all || self.ids.contains(&id) {
            return;
        }
        self.bytes += id.heap_bytes();
        if self.ids.len() >= MAX_DIRTY_KEYS || self.bytes > MAX_DIRTY_BYTES {
            self.widen();
        } else {
            self.ids.insert(id);
        }
    }
    fn observe(&mut self, source: &str, keys: &[(&'static str, Vec<u8>)]) {
        if self.all {
            return;
        }
        let mut found = false;
        for (_, raw) in keys.iter().filter(|(name, _)| *name == source) {
            if raw.len() > MAX_DIRTY_BYTES {
                self.widen();
                return;
            }
            let Some(id) = first_string(raw) else {
                self.widen();
                return;
            };
            found = true;
            self.insert(id);
            if self.all {
                return;
            }
        }
        if !found {
            self.widen();
        }
    }
}

const MAX_WARM_BYTES: usize = 256 * 1024;
const CACHE_BYTES: usize = CACHE_CAPACITY * MAX_WARM_BYTES;
const MAX_ENTRY_BYTES: usize = CACHE_BYTES / 4;
const WARM_PASS_WORK_BUDGET: usize = 256;

#[derive(Clone, Copy, Default)]
pub(super) struct WarmPass {
    pub(super) has_more: bool,
    pub(super) made_progress: bool,
}

impl WarmPass {
    fn merge(self, other: Self) -> Self {
        Self {
            has_more: self.has_more || other.has_more,
            made_progress: self.made_progress || other.made_progress,
        }
    }
}

type Loader<T> = dyn Fn(&Snapshot, &session::Id) -> Result<T, Error> + Send + Sync;

struct Cache<T> {
    entries: ArcSwap<Cached<T>>,
    clock: AtomicU64,
    warm_cursor: Mutex<Option<session::Id>>,
    load: Box<Loader<T>>,
    weight: fn(&T) -> usize,
}

struct CacheEntry<T> {
    value: OnceCell<Arc<T>>,
    dispatch: async_lock::Mutex<()>,
    last_access: AtomicU64,
    warm: AtomicBool,
}

impl<T: Send + Sync + 'static> Cache<T> {
    fn new(
        load: impl Fn(&Snapshot, &session::Id) -> Result<T, Error> + Send + Sync + 'static,
        weight: fn(&T) -> usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            entries: ArcSwap::default(),
            clock: AtomicU64::default(),
            warm_cursor: Mutex::default(),
            load: Box::new(load),
            weight,
        })
    }

    fn vacant(&self, warm: bool) -> Arc<CacheEntry<T>> {
        self.vacant_at(warm, self.clock.fetch_add(1, Ordering::Relaxed))
    }

    fn vacant_at(&self, warm: bool, last_access: u64) -> Arc<CacheEntry<T>> {
        Arc::new(CacheEntry {
            value: OnceCell::new(),
            dispatch: async_lock::Mutex::new(()),
            warm: AtomicBool::new(warm),
            last_access: AtomicU64::new(last_access),
        })
    }

    fn slot(&self, id: &session::Id) -> Arc<CacheEntry<T>> {
        if id.as_lossless().heap_bytes() > 2048 {
            return self.vacant(false);
        }
        let mut current = self.entries.load_full();
        loop {
            if let Some((entry, _)) = current.get(id) {
                entry.last_access.fetch_max(
                    self.clock.fetch_add(1, Ordering::Relaxed),
                    Ordering::Relaxed,
                );
                return entry.clone();
            }
            let mut next = (*current).clone();
            if next.len() >= CACHE_CAPACITY
                && let Some(oldest) = next
                    .iter()
                    .min_by_key(|(_, (entry, _))| entry.last_access.load(Ordering::Relaxed))
                    .map(|(key, _)| key.clone())
            {
                next.remove(&oldest);
            }
            let slot = self.vacant(false);
            next.insert(id.clone(), (slot.clone(), 0));
            let previous = self.entries.compare_and_swap(&current, Arc::new(next));
            if Arc::ptr_eq(&previous, &current) {
                if current.len() >= CACHE_CAPACITY {
                    operations::record(Metric::SessionViewCacheEviction, 1, Outcome::Ok);
                }
                return slot;
            }
            current = arc_swap::Guard::into_inner(previous);
        }
    }

    fn retire(&self, owners: &Owners) {
        if owners.all {
            self.entries.store(Arc::default());
            return;
        }
        self.entries.rcu(|current| {
            let mut next = None;
            for id in &owners.ids {
                if let Ok(id) = session::Id::new(id.clone())
                    && current.contains_key(&id)
                {
                    next.get_or_insert_with(|| current.as_ref().clone())
                        .remove(&id);
                }
            }
            next.map_or_else(|| current.clone(), Arc::new)
        });
    }

    fn invalidate(&self, keys: &HashSet<LosslessString>, all: bool) {
        if !all && keys.is_empty() {
            return;
        }
        self.entries.rcu(|current| {
            let mut next = None;
            for (id, (entry, _)) in current
                .iter()
                .filter(|(id, _)| all || keys.contains(id.as_lossless()))
            {
                let last_access = entry.last_access.load(Ordering::Relaxed);
                next.get_or_insert_with(|| current.as_ref().clone())
                    .insert(id.clone(), (self.vacant_at(true, last_access), 0));
            }
            next.map_or_else(|| current.clone(), Arc::new)
        });
    }

    fn admit(&self, id: &session::Id, slot: &Arc<CacheEntry<T>>, bytes: usize) {
        operations::record(
            Metric::SessionViewCachedBytes,
            bytes as u64,
            if bytes <= MAX_ENTRY_BYTES {
                Outcome::Ok
            } else {
                Outcome::Busy
            },
        );
        self.entries.rcu(|current| {
            if !current
                .get(id)
                .is_some_and(|(entry, _)| Arc::ptr_eq(entry, slot))
            {
                return current.clone();
            }
            let mut next = current.as_ref().clone();
            if bytes > MAX_ENTRY_BYTES {
                next.remove(id);
                return Arc::new(next);
            }
            next.get_mut(id).expect("owner slot").1 = bytes;
            let mut total = next
                .values()
                .fold(0usize, |sum, (_, size)| sum.saturating_add(*size));
            if total <= CACHE_BYTES {
                return Arc::new(next);
            }
            let mut victims = current
                .iter()
                .filter(|(key, (_, size))| *key != id && *size > 0)
                .map(|(key, (entry, size))| (entry.last_access.load(Ordering::Relaxed), key, *size))
                .collect::<Vec<_>>();
            victims.sort_unstable_by_key(|(access, _, _)| *access);
            for (_, key, size) in victims {
                next.remove(key);
                total = total.saturating_sub(size);
                if total <= CACHE_BYTES {
                    break;
                }
            }
            Arc::new(next)
        });
    }

    fn warm(&self, client: &Client, collection: Collection) -> WarmPass {
        self.warm_with_budget(client, collection, WARM_PASS_WORK_BUDGET)
    }

    fn warm_with_budget(&self, client: &Client, collection: Collection, budget: usize) -> WarmPass {
        let entries = self.entries.load_full();
        let mut candidates = entries
            .iter()
            .filter(|(_, (entry, _))| entry.warm.load(Ordering::Relaxed))
            .map(|(id, (entry, _))| (id.clone(), entry.clone()))
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            *self
                .warm_cursor
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
            return WarmPass::default();
        }
        candidates.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
        let start = {
            let cursor = self
                .warm_cursor
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match cursor.as_ref() {
                Some(last) => match candidates.binary_search_by(|(id, _)| id.cmp(last)) {
                    Ok(index) => (index + 1) % candidates.len(),
                    Err(index) => index % candidates.len(),
                },
                None => 0,
            }
        };
        candidates.rotate_left(start);
        let statement = client.read_statement(budget);
        let mut last_processed = None;
        let mut has_more = false;
        let mut made_progress = false;
        for (index, (id, entry)) in candidates.iter().enumerate() {
            if statement.usage().work >= budget {
                has_more = true;
                break;
            }
            let Some(_guard) = entry.dispatch.try_lock() else {
                has_more = true;
                continue;
            };
            if !entry.warm.load(Ordering::Relaxed) {
                continue;
            }
            if entry.value.is_initialized() {
                entry.warm.store(false, Ordering::Relaxed);
                last_processed = Some(id.clone());
                made_progress = true;
                continue;
            }
            let work_before = statement.usage().work;
            let outcome = entry
                .value
                .get_or_try_init(|| async {
                    let snapshot = statement.client().background_projection_snapshot()?;
                    if !collection.warmable(&snapshot, id.as_lossless(), MAX_WARM_BYTES)? {
                        return Err(Error::Domain {
                            kind: "warm_skipped",
                            message: "not warmable",
                        });
                    }
                    let rows = (self.load)(&snapshot, id)?;
                    let bytes = (self.weight)(&rows);
                    if bytes > MAX_WARM_BYTES {
                        return Err(Error::Domain {
                            kind: "warm_skipped",
                            message: "exceeds warm byte cap",
                        });
                    }
                    self.admit(id, entry, bytes);
                    Ok(Arc::new(rows))
                })
                .now_or_never();
            match outcome {
                Some(Ok(_))
                | Some(Err(Error::Domain {
                    kind: "warm_skipped",
                    ..
                })) => {
                    entry.warm.store(false, Ordering::Relaxed);
                    last_processed = Some(id.clone());
                    made_progress = true;
                }
                Some(Err(Error::Rejected(_))) => {
                    let spent = statement.usage().work.saturating_sub(work_before);
                    if !made_progress && spent >= budget {
                        entry.warm.store(false, Ordering::Relaxed);
                        last_processed = Some(id.clone());
                        made_progress = true;
                        has_more = index + 1 < candidates.len();
                    } else {
                        has_more = true;
                    }
                    break;
                }
                Some(Err(Error::SnapshotLimit)) => {
                    has_more = true;
                    break;
                }
                Some(Err(_)) | None => {
                    entry.warm.store(false, Ordering::Relaxed);
                    last_processed = Some(id.clone());
                    made_progress = true;
                }
            }
        }
        if let Some(last) = last_processed {
            *self
                .warm_cursor
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(last);
        }
        WarmPass {
            has_more,
            made_progress,
        }
    }

    fn query_slot(&self, id: &session::Id) -> Arc<CacheEntry<T>> {
        let slot = self.slot(id);
        operations::record(
            Metric::SessionViewCacheHit,
            u64::from(slot.value.is_initialized()),
            Outcome::Ok,
        );
        slot
    }

    fn read_sync(&self, client: &Client, id: &session::Id) -> Result<Arc<T>, Error> {
        let weak = client.downgrade();
        weak.ensure_open()?;
        let slot = self.query_slot(id);
        let rows = self.fill(client, id, &slot)?;
        weak.ensure_open()?;
        Ok(rows)
    }

    fn fill(
        &self,
        client: &Client,
        id: &session::Id,
        slot: &Arc<CacheEntry<T>>,
    ) -> Result<Arc<T>, Error> {
        slot.value
            .get_or_try_init_blocking(|| {
                let rows = if operations::recording() {
                    let statement = client.read_statement(usize::MAX);
                    let result = (self.load)(&statement.client().projection_snapshot()?, id);
                    operations::record(
                        Metric::SessionViewStoreRows,
                        statement.usage().rows as u64,
                        if result.is_ok() {
                            Outcome::Ok
                        } else {
                            Outcome::Failed
                        },
                    );
                    result?
                } else {
                    (self.load)(&client.projection_snapshot()?, id)?
                };
                self.admit(id, slot, (self.weight)(&rows));
                Ok(Arc::new(rows))
            })
            .cloned()
    }

    fn read_now(&self, client: &Client, id: &session::Id) -> Result<T, Error>
    where
        T: Clone,
    {
        self.read_sync(client, id).map(Arc::unwrap_or_clone)
    }

    async fn read(
        self: &Arc<Self>,
        client: &WeakClient,
        id: &session::Id,
    ) -> Result<Arc<T>, Error> {
        client.ensure_open()?;
        let slot = self.query_slot(id);
        if let Some(rows) = slot.value.get() {
            return Ok(rows.clone());
        }
        let _guard = slot.dispatch.lock().await;
        client.ensure_open()?;
        if let Some(rows) = slot.value.get() {
            return Ok(rows.clone());
        }
        let db = client.upgrade().ok_or(Error::Closed)?;
        let cache = self.clone();
        let owner = id.clone();
        let entry = slot.clone();
        let rows = read_rows(move || cache.fill(&db, &owner, &entry)).await?;
        client.ensure_open()?;
        Ok(rows)
    }
}

pub(super) async fn read_rows<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    crate::exec::spawn_read_blocking(work)
        .await
        .map_err(|error| {
            if error.is_overloaded() {
                Error::QueueFull
            } else {
                Error::Closed
            }
        })?
}

#[cfg(test)]
thread_local! {
    pub(crate) static MAINTENANCE_STARTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl ReadPipeline {
    pub(super) fn for_refinement(client: &Client) -> Arc<Self> {
        Self::attach(client, false)
    }

    pub fn for_client(client: &Client) -> Arc<Self> {
        static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
        let mut registry = REGISTRY
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        registry.retain(|(_, pipeline)| pipeline.strong_count() > 0);
        if let Some(pipeline) = registry.iter().find_map(|(owner, pipeline)| {
            owner
                .refers_to(client)
                .then(|| pipeline.upgrade())
                .flatten()
        }) {
            return pipeline;
        }

        let pipeline = Self::attach(client, true);
        registry.push((client.downgrade(), Arc::downgrade(&pipeline)));
        pipeline
    }

    fn attach(client: &Client, maintenance: bool) -> Arc<Self> {
        let skills = maintenance.then(|| super::skill_status::Prepared::loader(client));
        let index = SessionIndex::for_client(client);
        let state = Arc::new(State {
            index,
            client: client.downgrade(),
            dirty: Mutex::new(DirtyState {
                transcript_maintenance: maintenance,
                changes: Changes {
                    views: Keys {
                        all: true,
                        ..Keys::default()
                    },
                    readiness: true,
                },
                ..DirtyState::default()
            }),
            probes: Arc::default(),
            paths_revision: AtomicU64::new(0),
            directory_request: AtomicU64::new(1),
            directory_ready: AtomicU64::new(0),
            retired: WaitQueue::new(),
            #[cfg(test)]
            before_read: Mutex::default(),
            #[cfg(test)]
            after_snapshot: Mutex::default(),
            ready_wait: WaitQueue::new(),
            committed_gen: AtomicU64::new(1),
            workspace_gen: AtomicU64::new(1),
            staged_gen: AtomicU64::new(0),
            failure: ArcSwapOption::empty(),
            workspaces: ArcSwapOption::empty(),
            pending: Cache::new(Service::pending_list_in, |rows| {
                rows.capacity() * size_of::<Pending>()
                    + rows
                        .iter()
                        .map(|row| {
                            row.id.heap_bytes()
                                + row.session_id.heap_bytes()
                                + row.type_.heap_bytes()
                                + row.delivery.as_ref().map_or(0, LosslessString::heap_bytes)
                                + row.data.heap_bytes()
                        })
                        .sum::<usize>()
            }),
            todos: Cache::new(Service::todos_in, |rows| {
                rows.capacity() * size_of::<Todo>()
                    + rows
                        .iter()
                        .map(|row| {
                            row.content.heap_bytes()
                                + row.status.heap_bytes()
                                + row.priority.heap_bytes()
                        })
                        .sum::<usize>()
            }),
            current_diagnostics: Cache::new(
                diagnostics::Current::load,
                diagnostics::Current::weight,
            ),
            step_diagnostics: Cache::new(
                |snapshot, id| diagnostics::read(snapshot, id, None),
                diagnostics::weight,
            ),
            skills: Cache::new(
                move |snapshot, id| {
                    let load = skills.as_ref().ok_or(Error::Closed)?;
                    load(snapshot, id)
                },
                super::skill_status::Prepared::weight,
            ),
            observed: AtomicU64::new(client.projection_position()),
            transcript_cache: super::transcript::Cache::default(),
        });
        if !maintenance {
            state.stop();
        }
        let observer = Arc::downgrade(&state);
        let projection_observation =
            client.observe_projections(move |tables, keys, events, position| {
                let Some(state) = observer.upgrade() else {
                    return false;
                };
                state
                    .transcript_cache
                    .observe(position, tables, keys, events);
                if maintenance
                    && tables.iter().any(|table| {
                        matches!(
                            *table,
                            SessionTable::NAME
                                | ycoding_store::project::ProjectTable::NAME
                                | ycoding_store::project::DirectoryTable::NAME
                        )
                    })
                {
                    let revision = state
                        .index
                        .snapshot()
                        .map_or(u64::MAX, |snapshot| snapshot.projects.paths_revision);
                    if state.paths_revision.swap(revision, Ordering::AcqRel) != revision {
                        state.request_directories();
                    }
                }
                state.invalidate_queries(tables, keys);
                state.observed.store(position, Ordering::Release);
                if maintenance
                    && (tables.iter().any(|name| {
                        matches!(
                            *name,
                            TranscriptRebuildTable::NAME | TranscriptCheckpointTable::NAME
                        )
                    }) || super::transcript::has_waiting_work(keys))
                {
                    state.schedule_transcript_maintenance();
                }
                let readiness = tables.contains(&ViewTable::NAME)
                    || tables.contains(&FactTable::NAME)
                    || tables.contains(&BackfillTable::NAME)
                    || keys.iter().any(|(table, primary)| {
                        *table == CursorTable::NAME
                            && first_string(primary)
                                .and_then(|name| name.to_utf8().ok())
                                .is_none_or(|name| {
                                    matches!(
                                        name.as_str(),
                                        ycoding_store::workspace_view::CONSUMER
                                            | "usage_fact.retired"
                                    )
                                })
                    });
                if readiness
                    || tables
                        .iter()
                        .any(|name| matches!(*name, PendingTable::NAME | TodoTable::NAME))
                {
                    let mut changes = Changes {
                        readiness,
                        views: Keys::default(),
                    };
                    changes.views.observe(ViewTable::NAME, tables, keys);
                    if tables.contains(&TodoTable::NAME) {
                        let mut owners = Owners::default();
                        owners.observe(TodoTable::NAME, keys);
                        state.todos.invalidate(&owners.ids, owners.all);
                    }
                    if tables.contains(&PendingTable::NAME) {
                        let mut owners = Owners::default();
                        owners.observe(ycoding_store::session::collection::PENDING_ORDER, keys);
                        state.pending.invalidate(&owners.ids, owners.all);
                    }
                    state.enqueue(|batch, generation| {
                        if readiness {
                            state.workspace_gen.store(generation, Ordering::Release);
                        }
                        changes.merge_into(batch);
                    });
                }
                true
            });
        state
            .transcript_cache
            .observe(client.projection_position(), &[], &[], &[]);
        let observer = Arc::downgrade(&state);
        let shutdown_observation = client.observe_shutdown(move || {
            if let Some(state) = observer.upgrade() {
                state.stop();
            }
        });
        if maintenance {
            #[cfg(test)]
            MAINTENANCE_STARTS.set(MAINTENANCE_STARTS.get() + 1);
            state.dispatch();
        }
        Arc::new(Self {
            state,
            checked: Default::default(),
            _projection_observation: projection_observation,
            _shutdown_observation: shutdown_observation,
        })
    }

    pub async fn reconcile_directories(&self) -> Result<(), Error> {
        let target = self.state.request_directories();
        self.state
            .wait_for(
                |_| (self.state.directory_ready.load(Ordering::Acquire) >= target).then_some(()),
                u64::MAX,
            )
            .await
    }

    pub async fn sync(&self) -> Result<(), Error> {
        self.sync_through(self.state.committed_gen.load(Ordering::Acquire))
            .await
    }

    async fn sync_through(&self, mut target: u64) -> Result<(), Error> {
        let state = &self.state;
        state.client.ensure_open()?;
        if state.staged_gen.load(Ordering::Acquire) >= target {
            return Ok(());
        }
        if let Some(failure) = state
            .failure
            .load()
            .as_ref()
            .filter(|failure| failure.generation >= target)
        {
            target = state.retry(failure.generation)?;
        }
        state
            .wait_for(|staged| (staged >= target).then_some(()), target)
            .await
    }

    pub(super) fn workspaces(&self) -> Result<Option<Result<Arc<StagedViews>, Readiness>>, Error> {
        self.state.client.ensure_open()?;
        let target = self.state.workspace_gen.load(Ordering::Acquire);
        let workspaces = self.state.workspaces.load();
        let Some(workspaces) = workspaces
            .as_ref()
            .filter(|state| state.generation >= target)
        else {
            return Ok(None);
        };
        match workspaces
            .readiness
            .as_ref()
            .copied()
            .map_err(SharedError::error)?
        {
            Readiness::Ready => Ok(Some(Ok(workspaces
                .views
                .as_ref()
                .ok_or(Error::Closed)?
                .as_ref()
                .map(Arc::clone)
                .map_err(SharedError::error)?))),
            readiness => Ok(Some(Err(readiness))),
        }
    }

    pub(super) async fn pending(&self, id: &session::Id) -> Result<Arc<Vec<Pending>>, Error> {
        self.state.pending.read(&self.state.client, id).await
    }

    pub(super) fn pending_now(
        &self,
        client: &Client,
        id: &session::Id,
    ) -> Result<Vec<Pending>, Error> {
        self.state.pending.read_now(client, id)
    }

    pub(super) async fn todos(&self, id: &session::Id) -> Result<Arc<Vec<Todo>>, Error> {
        self.state.todos.read(&self.state.client, id).await
    }

    pub(super) fn todos_now(&self, client: &Client, id: &session::Id) -> Result<Vec<Todo>, Error> {
        self.state.todos.read_now(client, id)
    }

    pub(super) fn current_diagnostics(
        &self,
        client: &Client,
        id: &session::Id,
    ) -> Result<Arc<diagnostics::Current>, Error> {
        self.state.current_diagnostics.read_sync(client, id)
    }

    pub(super) fn step_diagnostics(
        &self,
        client: &Client,
        id: &session::Id,
    ) -> Result<Arc<Option<StepDiagnostics>>, Error> {
        self.state.step_diagnostics.read_sync(client, id)
    }

    pub(super) fn skills(
        &self,
        client: &Client,
        id: &session::Id,
    ) -> Result<Arc<super::skill_status::Prepared>, Error> {
        let position = client.projection_position();
        let slot = self.state.skills.query_slot(id);
        let result = if self.state.observed.load(Ordering::Acquire) < position {
            Arc::new((self.state.skills.load)(
                &client.projection_snapshot()?,
                id,
            )?)
        } else {
            self.state.skills.fill(client, id, &slot)?
        };
        client.downgrade().ensure_open()?;
        Ok(result)
    }

    pub(super) async fn read_transcript<T: Send + 'static>(
        &self,
        read: impl FnOnce(Snapshot) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let client = self.state.client.upgrade().ok_or(Error::Closed)?;
        read_rows(move || read(client.transcript_snapshot()?)).await
    }

    pub(super) fn transcript_snapshot(&self) -> Result<Snapshot, Error> {
        self.state
            .client
            .upgrade()
            .ok_or(Error::Closed)?
            .transcript_snapshot()
    }

    pub(super) fn transcript_cache(&self) -> &super::transcript::Cache {
        &self.state.transcript_cache
    }

    pub fn trim_transcript_cache(&self, max_bytes: usize) -> usize {
        self.state.transcript_cache.trim_to(max_bytes)
    }
}

mod schedule;

impl Drop for ReadPipeline {
    fn drop(&mut self) {
        self.state.stop();
    }
}

impl State {
    fn invalidate_skills(&self, tables: &[&'static str], keys: &[(&'static str, Vec<u8>)]) {
        use ycoding_store::session::{
            ManifestTable, RevisionTable,
            prepared::{BarrierTable, WinnerTable},
        };
        let mut owners = Owners::default();
        for table in [WinnerTable::NAME, BarrierTable::NAME, RevisionTable::NAME] {
            if tables.contains(&table) {
                owners.observe(table, keys);
            }
        }
        if tables.contains(&ManifestTable::NAME) {
            for (id, (slot, _)) in self.skills.entries.load().iter() {
                if slot.value.get().is_none_or(|prepared| prepared.lineage) {
                    owners.insert(id.as_lossless().clone());
                }
            }
        }
        self.skills.invalidate(&owners.ids, owners.all);
    }

    fn invalidate_queries(&self, tables: &[&'static str], keys: &[(&'static str, Vec<u8>)]) {
        if tables.contains(&SessionTable::NAME) {
            let mut retired = Owners::default();
            retired.observe(SessionTable::NAME, keys);
            if !retired.all
                && let Ok(snapshot) = self.index.snapshot()
            {
                retired.ids.retain(|id| snapshot.get(id).is_none());
            }
            if retired.all || !retired.ids.is_empty() {
                self.pending.retire(&retired);
                self.todos.retire(&retired);
                self.current_diagnostics.retire(&retired);
                self.step_diagnostics.retire(&retired);
                self.skills.retire(&retired);
            }
        }
        self.invalidate_skills(tables, keys);
        let mut owners = Owners::default();
        if tables.contains(&RequestTable::NAME) {
            owners.observe(provider_request::REQUEST_ORDER, keys);
        } else if tables.contains(&DiagnosticRequestTable::NAME) {
            owners.observe("session_diagnostic_request_step_idx", keys);
        }
        if tables.contains(&MessageTable::NAME) {
            owners.observe("session_message_session_seq_idx", keys);
        } else if tables.contains(&DiagnosticMessageTable::NAME) {
            owners.observe(ycoding_store::DIAGNOSTIC_MESSAGE_OWNER_KEY, keys);
        }
        for table in [SessionTable::NAME, UsageTable::NAME] {
            if tables.contains(&table) {
                owners.observe(table, keys);
            }
        }
        self.current_diagnostics.invalidate(&owners.ids, owners.all);
        self.step_diagnostics.invalidate(&owners.ids, owners.all);
    }

    fn enqueue(self: &Arc<Self>, apply: impl FnOnce(&mut Changes, u64)) -> u64 {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped {
            return self.committed_gen.load(Ordering::Relaxed);
        }
        apply(
            &mut dirty.changes,
            self.committed_gen.load(Ordering::Relaxed) + 1,
        );
        let generation = self.committed_gen.fetch_add(1, Ordering::Release) + 1;
        drop(dirty);
        self.dispatch();
        generation
    }

    fn retry(self: &Arc<Self>, failed: u64) -> Result<u64, Error> {
        let dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped {
            return Err(self
                .failure
                .load()
                .as_ref()
                .map_or(Error::Closed, |failure| failure.error.error()));
        }
        let target = self.committed_gen.load(Ordering::Relaxed);
        if target == failed {
            self.committed_gen.store(target + 1, Ordering::Release);
            drop(dirty);
            self.dispatch();
            return Ok(target + 1);
        }
        Ok(target)
    }

    async fn wait_for<T>(
        &self,
        mut ready: impl FnMut(u64) -> Option<T>,
        target: u64,
    ) -> Result<T, Error> {
        loop {
            let mut wait = pin!(self.ready_wait.wait());
            let subscription = wait.as_mut().subscribe();
            self.client.ensure_open()?;
            if let Some(result) = ready(self.staged_gen.load(Ordering::Acquire)) {
                return Ok(result);
            }
            if let Some(failure) = self
                .failure
                .load()
                .as_ref()
                .filter(|failure| failure.generation >= target)
            {
                return Err(failure.error.error());
            }
            if let std::task::Poll::Ready(Err(_)) = subscription {
                return Err(Error::Closed);
            }
            wait.await.map_err(|_| Error::Closed)?;
        }
    }

    fn stage_generation(&self, changes: Changes, generation: u64) -> WarmPass {
        #[cfg(test)]
        if let Some(hook) = self.before_read.lock().unwrap().take() {
            hook();
        }
        let recovery = self.index.staging_during_recovery();
        let Some(client) = self.client.upgrade() else {
            self.stop();
            return WarmPass::default();
        };
        let read = if recovery.is_some() {
            self.index.recovery_snapshot(&client)
        } else {
            client.background_projection_snapshot().map(Arc::new)
        };
        let snapshot = match read {
            Ok(snapshot) => snapshot,
            Err(Error::Closed | Error::WriterFenced) => {
                self.stop();
                return WarmPass::default();
            }
            Err(error) => {
                let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
                changes.merge_into(&mut dirty.changes);
                drop(dirty);
                self.fail(generation, error);
                return WarmPass::default();
            }
        };
        #[cfg(test)]
        if let Some(hook) = self.after_snapshot.lock().unwrap().take() {
            hook();
        }
        if let Some(workspaces) = self.stage(&snapshot, changes, generation) {
            self.workspaces.store(Some(Arc::new(workspaces)));
        }
        drop(snapshot);
        drop(recovery);
        let warm = if !self.index.is_degraded() {
            self.pending
                .warm(&client, Collection::Pending)
                .merge(self.todos.warm(&client, Collection::Todos))
        } else {
            WarmPass::default()
        };
        self.staged_gen.store(generation, Ordering::Release);
        self.ready_wait.wake_all();
        warm
    }

    fn warm_continuation(&self) -> WarmPass {
        let Some(client) = self.client.upgrade() else {
            self.stop();
            return WarmPass::default();
        };
        if self.index.is_degraded() {
            return WarmPass::default();
        }
        self.pending
            .warm(&client, Collection::Pending)
            .merge(self.todos.warm(&client, Collection::Todos))
    }

    fn fail(&self, generation: u64, error: Error) {
        self.failure.store(Some(Arc::new(Failure {
            generation,
            error: error.into(),
        })));
        self.ready_wait.wake_all();
    }
}

impl State {
    fn stage(
        &self,
        snapshot: &Snapshot,
        changes: Changes,
        generation: u64,
    ) -> Option<WorkspaceState> {
        changes.readiness.then(|| {
            let readiness = readiness_in(snapshot).map_err(SharedError::from);
            let previous = self.workspaces.load();
            let views = previous
                .as_ref()
                .and_then(|previous| previous.views.clone());
            let modified = changes.views.all || !changes.views.keys.is_empty();
            let views = if readiness
                .as_ref()
                .is_ok_and(|ready| *ready == Readiness::Ready)
            {
                match views {
                    Some(Ok(previous)) if !modified => Some(Ok(previous)),
                    Some(Ok(previous)) if !changes.views.all => Some(
                        previous
                            .update(snapshot, &changes.views.keys)
                            .map(Arc::new)
                            .map_err(Into::into),
                    ),
                    _ => Some(
                        StagedViews::load(snapshot)
                            .map(Arc::new)
                            .map_err(Into::into),
                    ),
                }
            } else if modified {
                None
            } else {
                views
            };
            WorkspaceState {
                generation,
                readiness,
                views,
            }
        })
    }
}

pub(super) fn first_string(bytes: &[u8]) -> Option<LosslessString> {
    let mut rest = bytes.strip_prefix(&[4])?;
    let mut raw = Vec::new();
    loop {
        let (&byte, tail) = rest.split_first()?;
        rest = tail;
        if byte != 0 {
            raw.push(byte);
            continue;
        }
        let (&escaped, tail) = rest.split_first()?;
        rest = tail;
        match escaped {
            0 => break,
            255 => raw.push(0),
            _ => return None,
        }
    }
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    Some(LosslessString::from_utf16(
        raw.as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes)
            .collect(),
    ))
}
