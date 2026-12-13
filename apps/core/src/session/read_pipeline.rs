#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{orchestration, pending, review, review_fold};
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
        store.observe_projections(move |tables, _, _, _| {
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
        cache.warm(client);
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
        cache.warm(client);
        let first = read.usage().work;
        assert!(first > 0 && first <= 256);
        assert!(!cache.slot(&id).value.is_initialized());
        cache.warm(client);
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
    fn cqrs_cache_admission_charges_the_current_slot_once_and_evicts_by_bytes() {
        let cache = Cache::new(Service::todos_in, |rows| rows.len() * size_of::<Todo>());
        let a = session::Id::new("ses_a").unwrap();
        let b = session::Id::new("ses_b").unwrap();
        let c = session::Id::new("ses_c").unwrap();
        let old = cache.slot(&a);
        cache.admit(&a, &old, CACHE_BYTES);
        cache.invalidate(&HashSet::from(["ses_a".into()]), false);
        let current = cache.slot(&a);
        cache.admit(&a, &current, CACHE_BYTES / 2);
        cache.admit(&a, &old, usize::MAX);
        cache.admit(&b, &cache.slot(&b), CACHE_BYTES / 2);
        assert!(Arc::ptr_eq(&current, &cache.slot(&a)));
        cache.admit(&c, &cache.slot(&c), 1);
        let entries = cache.entries.load_full();
        assert_eq!(entries.len(), 2);
        assert!(!entries.contains_key(&b));
        assert_eq!(entries[&a].1, CACHE_BYTES / 2);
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
        cache.warm(read.client());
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
    async fn closing_an_idle_store_stops_the_worker() {
        let store = store();
        let pipeline = ReadPipeline::for_client(&store.client());
        pipeline.sync().await.unwrap();
        store.shutdown().unwrap();
        let completed = pipeline.worker.lock().unwrap().take().unwrap();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || send.send(completed.join()).unwrap());
        receive
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert!(matches!(pipeline.sync().await, Err(Error::Closed)));
    }
}
use super::{
    cow_btree::CowBTreeMap,
    diagnostics::{self, StepDiagnostics},
    index::SessionIndex,
    provider_request::{self, Accounts},
    store::Service,
    todo::Todo,
    workspace_view::{Readiness, StagedViews, readiness_in},
};
use arc_swap::{ArcSwap, ArcSwapOption};
use async_lock::OnceCell;
use futures_util::FutureExt;
use maitake_sync::WaitQueue;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fmt,
    pin::pin,
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use ycoding_schema::{LosslessString, session};
use ycoding_store::{
    Client, Error, Snapshot, TableSpec, WeakClient,
    analytics::facts::{BackfillTable, CursorTable, FactTable},
    analytics::operations::{self, Metric, Outcome},
    resources::{DiagnosticRequestTable, RequestTable, UsageTable},
    session::{
        DiagnosticMessageTable, MessageTable, Pending, PendingTable, SessionTable, TodoTable,
        TranscriptRebuildTable, TranscriptRetirementTable,
    },
    workspace_view::ViewTable,
};

const CACHE_CAPACITY: usize = 64;
const MAX_DIRTY_KEYS: usize = 4096;

type Registry = Vec<(WeakClient, Weak<ReadPipeline>)>;
type Prepared<T> = Result<Arc<T>, SharedError>;
type Cached<T> = HashMap<session::Id, (Arc<CacheEntry<T>>, usize)>;

pub struct ReadPipeline {
    state: Arc<State>,
    pub(super) directory_probes: super::project::DirectoryProbes,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct State {
    client: WeakClient,
    dirty: Mutex<DirtyState>,
    changed: Condvar,
    worker_lifetime: Mutex<()>,
    ready_wait: WaitQueue,
    committed_gen: AtomicU64,
    index: Arc<SessionIndex>,
    previous: ArcSwapOption<CowBTreeMap<LosslessString, LosslessString>>,
    workspace_gen: AtomicU64,
    staged_gen: AtomicU64,
    failure: ArcSwapOption<Failure>,
    workspaces: ArcSwapOption<WorkspaceState>,
    pending: Arc<Cache<Vec<Pending>>>,
    todos: Arc<Cache<Vec<Todo>>>,
    current_diagnostics: Arc<Cache<diagnostics::Current>>,
    step_diagnostics: Arc<Cache<Option<StepDiagnostics>>>,
    accounts: Arc<Cache<Accounts>>,
    accounts_observed: AtomicU64,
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
    maintenance_ready: bool,
    changes: Changes,
}

#[derive(Default)]
struct Changes {
    views: Keys,
    readiness: bool,
}

#[derive(Default)]
struct Keys {
    all: bool,
    keys: HashSet<Vec<u8>>,
}

impl Keys {
    fn add(&mut self, key: &[u8]) {
        if self.all || self.keys.contains(key) {
            return;
        }
        if self.keys.len() >= MAX_DIRTY_KEYS {
            self.all = true;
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
        self.all = matching.peek().is_none();
        for (_, key) in matching {
            self.add(key);
        }
    }

    fn merge_into(self, target: &mut Self) {
        target.all |= self.all;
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
    ids: HashSet<LosslessString>,
    all: bool,
}

impl Owners {
    fn observe(&mut self, source: &str, keys: &[(&'static str, Vec<u8>)]) {
        if self.all {
            return;
        }
        let mut found = false;
        for (_, raw) in keys.iter().filter(|(name, _)| *name == source) {
            let Some(id) = first_string(raw) else {
                self.all = true;
                return;
            };
            found = true;
            self.ids.insert(id);
            if self.ids.len() > MAX_DIRTY_KEYS {
                self.all = true;
                return;
            }
        }
        self.all = !found;
    }
}

const MAX_WARM_BYTES: usize = 256 * 1024;
const CACHE_BYTES: usize = CACHE_CAPACITY * MAX_WARM_BYTES;

struct Cache<T> {
    entries: ArcSwap<Cached<T>>,
    clock: AtomicU64,
    load: fn(&Snapshot, &session::Id) -> Result<T, Error>,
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
        load: fn(&Snapshot, &session::Id) -> Result<T, Error>,
        weight: fn(&T) -> usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            entries: ArcSwap::default(),
            clock: AtomicU64::default(),
            load,
            weight,
        })
    }

    fn vacant(&self, warm: bool) -> Arc<CacheEntry<T>> {
        Arc::new(CacheEntry {
            value: OnceCell::new(),
            dispatch: async_lock::Mutex::new(()),
            warm: AtomicBool::new(warm),
            last_access: AtomicU64::new(self.clock.fetch_add(1, Ordering::Relaxed)),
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

    fn invalidate(&self, keys: &HashSet<LosslessString>, all: bool) {
        if !all && keys.is_empty() {
            return;
        }
        self.entries.rcu(|current| {
            let mut next = None;
            for id in current
                .keys()
                .filter(|id| all || keys.contains(id.as_lossless()))
            {
                next.get_or_insert_with(|| current.as_ref().clone())
                    .insert(id.clone(), (self.vacant(true), 0));
            }
            next.map_or_else(|| current.clone(), Arc::new)
        });
    }

    fn admit(&self, id: &session::Id, slot: &Arc<CacheEntry<T>>, bytes: usize) {
        operations::record(
            Metric::SessionViewCachedBytes,
            bytes as u64,
            if bytes <= CACHE_BYTES {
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
            if bytes > CACHE_BYTES {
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

    fn warm(&self, client: &Client) {
        let entries = self.entries.load_full();
        if !entries
            .values()
            .any(|(entry, _)| entry.warm.load(Ordering::Relaxed))
        {
            return;
        }
        let statement = client.read_statement(256);
        let Ok(snapshot) = statement.client().snapshot() else {
            return;
        };
        for (id, (entry, _)) in entries.iter() {
            if entry.warm.swap(false, Ordering::Relaxed)
                && let Some(_guard) = entry.dispatch.try_lock()
            {
                let _ = entry
                    .value
                    .get_or_try_init(|| async {
                        let rows = (self.load)(&snapshot, id).map_err(|_| ())?;
                        let bytes = (self.weight)(&rows);
                        if bytes > MAX_WARM_BYTES {
                            return Err(());
                        }
                        self.admit(id, entry, bytes);
                        Ok(Arc::new(rows))
                    })
                    .now_or_never();
            }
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
                    let result = (self.load)(&statement.client().snapshot()?, id);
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
                    (self.load)(&client.snapshot()?, id)?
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

fn pending_owners(
    index: &SessionIndex,
) -> Option<Arc<CowBTreeMap<LosslessString, LosslessString>>> {
    index
        .snapshot()
        .ok()
        .map(|snapshot| Arc::new(snapshot.status.pending_by_id.clone()))
}

impl ReadPipeline {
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

        let index = SessionIndex::for_client(client);
        let state = Arc::new(State {
            previous: ArcSwapOption::from(pending_owners(&index)),
            index,
            client: client.downgrade(),
            dirty: Mutex::new(DirtyState {
                transcript_maintenance: true,
                changes: Changes {
                    views: Keys {
                        all: true,
                        ..Keys::default()
                    },
                    readiness: true,
                },
                ..DirtyState::default()
            }),
            changed: Condvar::new(),
            worker_lifetime: Mutex::new(()),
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
            accounts: Cache::new(Accounts::load, Accounts::weight),
            accounts_observed: AtomicU64::new(client.projection_position()),
            transcript_cache: super::transcript::Cache::default(),
        });
        let observer = Arc::downgrade(&state);
        client.observe_projections(move |tables, keys, _, position| {
            let Some(state) = observer.upgrade() else {
                return false;
            };
            state.transcript_cache.observe(position, tables, keys);
            state.invalidate_queries(tables, keys);
            state.accounts_observed.store(position, Ordering::Release);
            if tables.iter().any(|name| {
                matches!(
                    *name,
                    TranscriptRebuildTable::NAME | TranscriptRetirementTable::NAME
                )
            }) {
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
                                    ycoding_store::workspace_view::CONSUMER | "usage_fact.retired"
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
                    let mut pending = Keys::default();
                    pending.observe(PendingTable::NAME, tables, keys);
                    let current = pending_owners(&state.index);
                    let previous = state.previous.swap(current.clone());
                    let mut all = pending.all || previous.is_none() || current.is_none();
                    let mut owners = HashSet::new();
                    for raw in &pending.keys {
                        let mut found = false;
                        if let Some(input) = first_string(raw) {
                            for index in [previous.as_ref(), current.as_ref()].into_iter().flatten()
                            {
                                if let Some(owner) = index.get(&input) {
                                    owners.insert(owner.clone());
                                    found = true;
                                }
                            }
                        }
                        all |= !found;
                    }
                    state.pending.invalidate(&owners, all);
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
            .observe(client.projection_position(), &[], &[]);
        let observer = Arc::downgrade(&state);
        client.observe_shutdown(move || {
            if let Some(state) = observer.upgrade() {
                state.stop();
                if !matches!(state.client.ensure_open(), Err(Error::WriterFenced)) {
                    drop(
                        state
                            .worker_lifetime
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner),
                    );
                }
            }
        });

        let runner = state.clone();
        let worker = match thread::Builder::new()
            .name("ycoding-read-pipeline".into())
            .spawn(move || {
                let _finished = runner
                    .worker_lifetime
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let _lifetime = WorkerLifetime(&runner);
                runner.run();
            }) {
            Ok(worker) => Some(worker),
            Err(error) => {
                state.failure.store(Some(Arc::new(Failure {
                    generation: 1,
                    error: Error::Io(error).into(),
                })));
                state.stop();
                None
            }
        };
        let pipeline = Arc::new(Self {
            state,
            directory_probes: super::project::DirectoryProbes::default(),
            worker: Mutex::new(worker),
        });
        registry.push((client.downgrade(), Arc::downgrade(&pipeline)));
        pipeline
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

    pub(super) fn accounts(
        &self,
        client: &Client,
        id: &session::Id,
        digest: &str,
    ) -> Result<BTreeSet<LosslessString>, Error> {
        let cache = &self.state.accounts;
        let weak = client.downgrade();
        weak.ensure_open()?;
        let observed = self.state.accounts_observed.load(Ordering::Acquire);
        let slot = cache.query_slot(id);
        let accounts = cache.fill(client, id, &slot)?;
        let result = accounts.matching(client, id, digest, observed, |bytes| {
            cache.admit(id, &slot, bytes)
        })?;
        weak.ensure_open()?;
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
}

impl Drop for ReadPipeline {
    fn drop(&mut self) {
        self.state.stop();
        self.worker
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

struct WorkerLifetime<'a>(&'a State);

impl Drop for WorkerLifetime<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl Wake for State {
    fn wake(self: Arc<Self>) {
        self.dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .maintenance_ready = true;
        self.changed.notify_one();
    }
}

impl State {
    fn invalidate_queries(&self, tables: &[&'static str], keys: &[(&'static str, Vec<u8>)]) {
        let mut owners = Owners::default();
        if tables.contains(&RequestTable::NAME) {
            owners.observe(provider_request::REQUEST_ORDER, keys);
            if owners.all {
                self.accounts.invalidate(&owners.ids, true);
            } else {
                let mut reset = HashSet::new();
                let entries = self.accounts.entries.load_full();
                for (id, (entry, _)) in entries.iter() {
                    if owners.ids.contains(id.as_lossless())
                        && !entry
                            .value
                            .get()
                            .is_some_and(|accounts| accounts.observe(id, keys))
                    {
                        reset.insert(id.as_lossless().clone());
                    }
                }
                self.accounts.invalidate(&reset, false);
            }
        } else if tables.contains(&DiagnosticRequestTable::NAME) {
            owners.all = true;
        }
        if tables.contains(&MessageTable::NAME) {
            owners.observe("session_message_session_seq_idx", keys);
        } else if tables.contains(&DiagnosticMessageTable::NAME) {
            owners.all = true;
        }
        for table in [SessionTable::NAME, UsageTable::NAME] {
            if tables.contains(&table) {
                owners.observe(table, keys);
            }
        }
        self.current_diagnostics.invalidate(&owners.ids, owners.all);
        self.step_diagnostics.invalidate(&owners.ids, owners.all);
    }

    fn enqueue(&self, apply: impl FnOnce(&mut Changes, u64)) -> u64 {
        let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
        if dirty.stopped {
            return self.committed_gen.load(Ordering::Relaxed);
        }
        apply(
            &mut dirty.changes,
            self.committed_gen.load(Ordering::Relaxed) + 1,
        );
        self.changed.notify_one();
        self.committed_gen.fetch_add(1, Ordering::Release) + 1
    }

    fn retry(&self, failed: u64) -> Result<u64, Error> {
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
            self.changed.notify_one();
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

    fn stop(&self) {
        self.dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stopped = true;
        self.changed.notify_one();
        self.ready_wait.close();
    }

    fn schedule_transcript_maintenance(&self) {
        self.dirty
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .transcript_maintenance = true;
        self.changed.notify_one();
    }

    fn run(self: &Arc<Self>) {
        let waker = Waker::from(self.clone());
        let mut work = None;
        let mut deferred = Changes::default();
        let mut processed = 0;
        let mut retry_at: Option<Instant> = None;
        let mut delay = Duration::from_millis(25);
        loop {
            let (mut changes, generation, maintenance) = {
                let mut dirty = self.dirty.lock().unwrap_or_else(PoisonError::into_inner);
                while !dirty.stopped
                    && !dirty.maintenance_ready
                    && self.committed_gen.load(Ordering::Relaxed) == processed
                {
                    if work.is_none() && dirty.transcript_maintenance {
                        let Some(remaining) = retry_at
                            .and_then(|deadline| deadline.checked_duration_since(Instant::now()))
                        else {
                            break;
                        };
                        dirty = self
                            .changed
                            .wait_timeout(dirty, remaining)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0;
                    } else {
                        dirty = self
                            .changed
                            .wait(dirty)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                }
                if dirty.stopped {
                    return;
                }
                (
                    std::mem::take(&mut dirty.changes),
                    self.committed_gen.load(Ordering::Relaxed),
                    if work.is_some() {
                        std::mem::take(&mut dirty.maintenance_ready)
                    } else {
                        dirty.maintenance_ready = false;
                        retry_at.is_none_or(|deadline| Instant::now() >= deadline)
                            && std::mem::take(&mut dirty.transcript_maintenance)
                    },
                )
            };
            if maintenance {
                if work.is_none()
                    && let Some(client) = self.client.upgrade()
                {
                    work = Some(Box::pin(super::transcript::maintain(client)));
                }
                if let Some(task) = &mut work
                    && let Poll::Ready(result) =
                        task.as_mut().poll(&mut Context::from_waker(&waker))
                {
                    work = None;
                    retry_at = None;
                    if result.is_ok() {
                        delay = Duration::from_millis(25);
                    }
                    match result {
                        Ok(true) => self.schedule_transcript_maintenance(),
                        Ok(false)
                        | Err(Error::UnregisteredTable(_) | Error::Closed | Error::WriterFenced) => {
                        }
                        Err(
                            Error::QueueFull | Error::SnapshotLimit | Error::StorageBudgetExceeded,
                        ) => {
                            retry_at = Some(Instant::now() + delay);
                            delay = (delay * 2).min(Duration::from_secs(5));
                            self.schedule_transcript_maintenance();
                        }
                        Err(_) => tracing::warn!("active transcript maintenance did not finish"),
                    }
                }
            }
            if generation == processed {
                continue;
            }
            std::mem::take(&mut deferred).merge_into(&mut changes);
            processed = generation;
            let recovery = self.index.staging_during_recovery();
            let Some(client) = self.client.upgrade() else {
                return;
            };
            let snapshot = match client.snapshot() {
                Ok(snapshot) => snapshot,
                Err(Error::Closed | Error::WriterFenced) => return,
                Err(error) => {
                    deferred = changes;
                    self.fail(generation, error);
                    continue;
                }
            };
            let workspaces = self.stage(&snapshot, changes, generation);
            if let Some(workspaces) = workspaces {
                self.workspaces.store(Some(Arc::new(workspaces)));
            }
            drop(snapshot);
            drop(recovery);
            if !self.index.is_degraded() {
                self.pending.warm(&client);
                self.todos.warm(&client);
            }
            self.staged_gen.store(generation, Ordering::Release);
            self.ready_wait.wake_all();
        }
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

fn first_string(bytes: &[u8]) -> Option<LosslessString> {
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
