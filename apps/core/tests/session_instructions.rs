use ycoding_core::session::store::Service;
use ycoding_schema::{DomainEncode, JsonValue, parse_json, session};
use ycoding_store::{
    KeyPart,
    session::{InstructionStateTable, NewEvent},
    tuple_key,
};

#[path = "session_support/mod.rs"]
mod support;

fn update(id: &str, key: &str, hash: &str, created: i64) -> NewEvent {
    NewEvent {
        id: id.into(),
        aggregate_id: "ses_one".into(),
        created,
        type_: "session.instructions.updated.2".into(),
        data: parse_json(&format!(
            r#"{{"sessionID":"ses_one","delta":{{"{key}":"{hash}"}}}}"#
        ))
        .unwrap(),
    }
}

fn id() -> session::Id {
    session::Id::new("ses_one").unwrap()
}

#[compio::test]
async fn builtins_direct_event_driven_execution_and_preserve_git_identity() {
    use ycoding_core::instructions::{Observation, builtins};
    let sources = builtins::load(
        builtins::Environment {
            directory: "/project".into(),
            project_root: "/project".into(),
            git: true,
            platform: "test".into(),
            data: "/data/ycoding".into(),
        },
        std::sync::Arc::new(|| 0),
        ycoding_schema::session_scope::Scope::Bound,
    );
    for (key, required, forbidden) in [
        (
            "core/subagent-reuse",
            "Act on completion and failure events",
            "wait for a nudge",
        ),
        (
            "core/git-attribution",
            "use the existing Git author and committer identity",
            "the user's",
        ),
    ] {
        let source = sources
            .iter()
            .find(|source| ycoding_core::instructions::key(&source.key).as_str() == Some(key))
            .unwrap();
        let Observation::Value(JsonValue::String(text)) = (source.read)().await.unwrap() else {
            panic!("expected guidance for {key}")
        };
        let text = text.to_utf8().unwrap();
        assert!(text.contains(required), "{key}: missing {required}");
        assert!(!text.contains(forbidden), "{key}: contains {forbidden}");
    }
}

#[compio::test]
async fn overlapping_initial_observations_remain_quiet_until_instructions_change() {
    use ycoding_core::instructions;
    let store = support::store();
    store
        .submit(|tx| {
            ycoding_store::session::SessionTable::insert(tx, &support::record("ses_three"))
        })
        .unwrap()
        .await
        .unwrap();
    let service = Service::new(store.client());
    let sources = vec![instructions::constant("api/task", "Initial instructions")];
    let changed = vec![instructions::constant("api/task", "Changed instructions")];
    let ids: Vec<_> = ["ses_one", "ses_two", "ses_three"]
        .into_iter()
        .map(|id| session::Id::new(id).unwrap())
        .collect();
    for id in &ids {
        let first = service.observe_instructions(id, &sources).await.unwrap();
        let overlapping = service.observe_instructions(id, &sources).await.unwrap();
        service.commit_instructions(first, 1).await.unwrap();
        service.commit_instructions(overlapping, 2).await.unwrap();
        service.prepare_instructions(id, &sources, 3).await.unwrap();
        assert!(service.transcript(id).unwrap().is_empty());
        let assembly = service.assemble_instructions(id, &sources).unwrap();
        assert!(
            assembly
                .initial
                .to_utf8()
                .unwrap()
                .contains("Initial instructions")
        );
    }
    let first = service
        .observe_instructions(&ids[1], &changed)
        .await
        .unwrap();
    let overlapping = service
        .observe_instructions(&ids[1], &changed)
        .await
        .unwrap();
    service.commit_instructions(first, 4).await.unwrap();
    service.commit_instructions(overlapping, 4).await.unwrap();
    service
        .prepare_instructions(&ids[1], &changed, 5)
        .await
        .unwrap();
    let transcript = service.transcript(&ids[1]).unwrap();
    assert_eq!(transcript.len(), 1);
    assert!(
        matches!(&transcript[0], ycoding_schema::session_message::Info::System(message) if message.text.as_str() == Some("Instructions updated: api/task"))
    );
    assert!(service.transcript(&ids[0]).unwrap().is_empty());
    assert!(service.transcript(&ids[2]).unwrap().is_empty());
}

#[compio::test]
async fn disabled_guidance_publishes_removed_and_reenables_by_same_key() {
    use ycoding_core::instructions;
    let store = support::store();
    let service = Service::new(store.client());
    let sources = vec![instructions::constant("core/decision-use", "Use decision.")];
    service
        .prepare_instructions(&id(), &sources, 1)
        .await
        .unwrap();
    let initial = service
        .assemble_instructions(&id(), &sources)
        .unwrap()
        .current;
    let disabled = instructions::when(false, sources.clone());
    let observation = service
        .observe_instructions(&id(), &disabled)
        .await
        .unwrap();
    assert_eq!(
        observation.delta.encode(),
        parse_json(r#"{"core/decision-use":"removed"}"#).unwrap()
    );
    service.commit_instructions(observation, 2).await.unwrap();
    assert!(
        service
            .assemble_instructions(&id(), &disabled)
            .unwrap()
            .current
            .iter()
            .next()
            .is_none()
    );
    service
        .prepare_instructions(&id(), &sources, 3)
        .await
        .unwrap();
    assert_eq!(
        service
            .assemble_instructions(&id(), &sources)
            .unwrap()
            .current,
        initial
    );
    assert!(
        service
            .observe_instructions(&id(), &sources)
            .await
            .unwrap()
            .delta
            .0
            .iter()
            .next()
            .is_none()
    );
}

#[compio::test]
async fn hash_only_instruction_events_fold_initial_changed_and_removed_values() {
    let store = support::store();
    let service = Service::new(store.client());
    service
        .publish(update("evt_initial", "api/task", &"a".repeat(64), 1))
        .await
        .unwrap();
    service
        .publish(update("evt_changed", "api/task", &"b".repeat(64), 2))
        .await
        .unwrap();
    let state = store
        .snapshot()
        .unwrap()
        .get::<InstructionStateTable>(&tuple_key(&[KeyPart::String(&"ses_one".into())]))
        .unwrap()
        .unwrap();
    assert_eq!((state.epoch_start, state.through_seq), (0, 1));
    assert_eq!(
        state.initial_values.value(),
        &parse_json(&format!(r#"{{"api/task":"{}"}}"#, "a".repeat(64))).unwrap()
    );
    assert_eq!(
        state.current_values.value(),
        &parse_json(&format!(r#"{{"api/task":"{}"}}"#, "b".repeat(64))).unwrap()
    );
    service
        .publish(update("evt_removed", "api/task", "removed", 3))
        .await
        .unwrap();
    let state = store
        .snapshot()
        .unwrap()
        .get::<InstructionStateTable>(&tuple_key(&[KeyPart::String(&"ses_one".into())]))
        .unwrap()
        .unwrap();
    assert_eq!(state.current_values.value(), &parse_json("{}").unwrap());
    assert_eq!(service.context(&id()).unwrap(), vec![]);
    let window = service
        .snapshot(
            &id(),
            100,
            None,
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap();
    assert_eq!(window.messages.len(), 2);
    for message in window.messages {
        let JsonValue::Object(message) = message.encode() else {
            panic!()
        };
        assert_eq!(
            message.get(&"type".into()),
            Some(&JsonValue::String("system".into()))
        );
        assert_eq!(
            message.get(&"text".into()),
            Some(&JsonValue::String("Instructions updated: api/task".into()))
        );
    }
    assert_eq!(window.watermark, Some(2));
}

#[compio::test]
async fn derived_notices_survive_missing_or_stale_cache_without_repair_on_reads() {
    let store = support::store();
    let service = Service::new(store.client());
    service
        .publish(update("evt_initial", "api/task", &"a".repeat(64), 1))
        .await
        .unwrap();
    service
        .publish(update("evt_changed", "api/task", &"b".repeat(64), 2))
        .await
        .unwrap();
    let expected = service
        .snapshot(
            &id(),
            100,
            None,
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap();
    store
        .submit(|tx| {
            tx.delete::<InstructionStateTable>(&tuple_key(&[KeyPart::String(&"ses_one".into())]))?;
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        service
            .snapshot(
                &id(),
                100,
                None,
                &ycoding_core::generation_activity::Service::new(0, 0)
            )
            .unwrap(),
        expected
    );
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<InstructionStateTable>(&tuple_key(&[KeyPart::String(&"ses_one".into())]))
            .unwrap()
            .is_none()
    );
}

#[compio::test]
async fn backward_windows_keep_notices_with_their_projected_message_span() {
    let store = support::store();
    let service = Service::new(store.client());
    service
        .publish(update("evt_initial", "api/task", &"a".repeat(64), 1))
        .await
        .unwrap();
    for (index, hash) in [(1, "b"), (2, "c"), (3, "d")] {
        service
            .publish(NewEvent {
                id: format!("evt_message_{index}").into(),
                aggregate_id: "ses_one".into(),
                created: index * 2,
                type_: "session.synthetic.1".into(),
                data: parse_json(&format!(
                    r#"{{"sessionID":"ses_one","text":"message {index}"}}"#
                ))
                .unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(update(
                &format!("evt_update_{index}"),
                "api/task",
                &hash.repeat(64),
                index * 2 + 1,
            ))
            .await
            .unwrap();
    }
    let expected = service.transcript(&id()).unwrap();
    assert_eq!(expected.len(), 6);
    let activity = ycoding_core::generation_activity::Service::new(0, 0);
    let mut before = None;
    let mut pages = Vec::new();
    loop {
        let page = service
            .snapshot(&id(), 1, before.as_deref(), &activity)
            .unwrap();
        assert_eq!(page.messages.len(), 1);
        pages.push((*page.messages[0]).clone());
        match page.before {
            Some(cursor) => {
                assert_ne!(before.as_deref(), Some(cursor.as_str()));
                before = Some(cursor);
                assert!(pages.len() < 7);
            }
            None => break,
        }
    }
    pages.reverse();
    assert_eq!(pages, expected);
}

#[compio::test]
async fn notices_sit_at_their_update_position_in_the_transcript_and_in_backward_windows() {
    let store = support::store();
    let service = Service::new(store.client());
    let message = |id: &str, seq: i64, data: &str| ycoding_store::session::Message {
        id: id.into(),
        session_id: "ses_one".into(),
        type_: "synthetic".into(),
        seq,
        time_created: seq,
        time_updated: seq,
        data: parse_json(data).unwrap(),
    };
    store
        .submit(move |tx| {
            for (id, seq, text) in [
                ("msg_prompt", 2, "Prompt"),
                ("msg_assistant", 6, "Answer"),
                ("msg_later", 8, "Later"),
            ] {
                ycoding_store::session::MessageTable::insert(
                    tx,
                    &message(
                        id,
                        seq,
                        &format!(r#"{{"text":"{text}","time":{{"created":{seq}}}}}"#),
                    ),
                )?;
            }
            ycoding_store::session::reserve_sequence(tx, &"ses_one".into(), 0)
        })
        .unwrap()
        .wait()
        .unwrap();
    for (seq, id, key) in [
        (1, "evt_instruction_initial", "core/environment"),
        (4, "evt_instruction_date", "core/date"),
        (9, "evt_instruction_files", "core/instructions"),
    ] {
        store
            .submit(move |tx| {
                ycoding_store::session::reserve_sequence(tx, &"ses_one".into(), seq - 1)
            })
            .unwrap()
            .wait()
            .unwrap();
        service
            .publish(update(id, key, &"a".repeat(64), seq))
            .await
            .unwrap();
    }
    let label = |message: &ycoding_schema::session_message::Info| match message {
        ycoding_schema::session_message::Info::System(system) => system.text.to_utf8().unwrap(),
        other => {
            let JsonValue::Object(fields) = other.encode() else {
                panic!()
            };
            let Some(JsonValue::String(id)) = fields.get(&"id".into()) else {
                panic!()
            };
            id.to_utf8().unwrap()
        }
    };
    let full = service
        .transcript(&id())
        .unwrap()
        .iter()
        .map(label)
        .collect::<Vec<_>>();
    assert_eq!(
        full,
        [
            "msg_prompt",
            "Instructions updated: core/date",
            "msg_assistant",
            "msg_later",
            "Instructions updated: core/instructions",
        ]
    );
    let newest = service
        .snapshot(
            &id(),
            2,
            None,
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap();
    assert_eq!(
        newest
            .messages
            .iter()
            .map(|message| label(message))
            .collect::<Vec<_>>(),
        ["msg_later", "Instructions updated: core/instructions"]
    );
    let middle = service
        .snapshot(
            &id(),
            2,
            newest.before.as_deref(),
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap();
    assert_eq!(
        middle
            .messages
            .iter()
            .map(|message| label(message))
            .collect::<Vec<_>>(),
        ["Instructions updated: core/date", "msg_assistant"]
    );
    let oldest = service
        .snapshot(
            &id(),
            2,
            middle.before.as_deref(),
            &ycoding_core::generation_activity::Service::new(0, 0),
        )
        .unwrap();
    assert_eq!(
        oldest
            .messages
            .iter()
            .map(|message| label(message))
            .collect::<Vec<_>>(),
        ["msg_prompt"]
    );
    assert!(oldest.before.is_none());
    let paged = oldest
        .messages
        .iter()
        .chain(&middle.messages)
        .chain(&newest.messages)
        .map(|message| label(message))
        .collect::<Vec<_>>();
    assert_eq!(paged, full);
}

#[compio::test]
async fn forked_session_does_not_leak_pre_compaction_parent_instruction_updates_before_checkpoint()
{
    use ycoding_core::{
        instructions,
        session::{
            compaction_job::{AdmitInput, EndInput, Lease, Target},
            context_manifest::parse_manifest,
            history_pruning,
        },
    };
    use ycoding_schema::{
        DomainDecode, ObjectEncoder, schema::NonNegativeInt, session_compaction, session_message,
    };
    use ycoding_store::session::{
        ContextState, ContextStateTable, MessageTable, Revision, RevisionTable, SessionTable,
        reserve_sequence,
    };

    let store = support::store();
    let service = Service::new(store.client());
    store
        .submit(|tx| {
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: "ses_one".into(),
                    revision: 0,
                    parent_revision: None,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activation_event_id: None,
                    activation_sequence: None,
                    time_created: 0,
                },
            )?;
            ContextStateTable::insert(
                tx,
                &ContextState {
                    session_id: "ses_one".into(),
                    status: "active".into(),
                    revision: 0,
                    manifest_digest: None,
                    covered_through_message_id: None,
                    covered_through_seq: None,
                    activated_event_id: None,
                    time_activated: None,
                    error_code: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();

    let initial_sources = vec![instructions::constant("api/task", "Initial instructions")];
    let updated_sources = vec![instructions::constant(
        "api/task",
        "Pre-compaction instructions",
    )];
    service
        .prepare_instructions(&id(), &initial_sources, 1)
        .await
        .unwrap();

    store
        .submit(|tx| reserve_sequence(tx, &"ses_one".into(), 4))
        .unwrap()
        .await
        .unwrap();
    service
        .prepare_instructions(&id(), &updated_sources, 5)
        .await
        .unwrap();

    store
        .submit(|tx| reserve_sequence(tx, &"ses_one".into(), 9))
        .unwrap()
        .await
        .unwrap();
    service
        .publish(NewEvent {
            id: "evt_covered".into(),
            aggregate_id: "ses_one".into(),
            created: 10,
            type_: "session.synthetic.1".into(),
            data: parse_json(r#"{"sessionID":"ses_one","text":"Covered message"}"#).unwrap(),
        })
        .await
        .unwrap();

    store
        .submit(|tx| reserve_sequence(tx, &"ses_one".into(), 14))
        .unwrap()
        .await
        .unwrap();
    service
        .publish(NewEvent {
            id: "evt_fork_target".into(),
            aggregate_id: "ses_one".into(),
            created: 15,
            type_: "session.synthetic.1".into(),
            data: parse_json(r#"{"sessionID":"ses_one","text":"Fork target message"}"#).unwrap(),
        })
        .await
        .unwrap();

    let covered_id = session_message::Id::new("msg_covered").unwrap();
    let covered_row = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&tuple_key(&[KeyPart::String(&"msg_covered".into())]))
        .unwrap()
        .unwrap();
    assert_eq!(covered_row.seq, 10);

    let target_id = session_message::Id::new("msg_fork_target").unwrap();
    let target_row = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&tuple_key(&[KeyPart::String(&"msg_fork_target".into())]))
        .unwrap()
        .unwrap();
    assert_eq!(target_row.seq, 15);

    let job = service
        .compaction_admit(
            AdmitInput {
                id: None,
                session: id(),
                trigger: session_compaction::Trigger::Manual,
                requested_through_message: covered_id.clone(),
                requested_through_seq: 10,
                base_context_revision: 0,
                target_max_input_tokens: 1_000,
                config_digest: "c".repeat(64),
                pressure: None,
            },
            16,
        )
        .await
        .unwrap();
    let job_id = session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap();
    service
        .compaction_claim(
            Target::Job(job_id.clone()),
            Lease {
                owner: "owner".into(),
                now: 17,
                expires_at: 60_000,
            },
        )
        .await
        .unwrap()
        .unwrap();

    let covered = ObjectEncoder::new()
        .field("messageID", "msg_covered")
        .field("seq", &10.0)
        .finish();
    let manifest = ObjectEncoder::new()
        .field("schemaVersion", &1.0)
        .field("baseContextRevision", &0.0)
        .field("coveredThrough", &covered)
        .field("protectedState", &JsonValue::Array(vec![]))
        .field("exclusions", &JsonValue::Array(vec![]))
        .field("inputTokens", &1_000.0)
        .field("retainedTokens", &100.0)
        .field(
            "summary",
            &ObjectEncoder::new()
                .field("text", "Compacted checkpoint summary")
                .field("coveredThrough", &covered)
                .field("digest", &instructions::hash(&covered_row.data).encode())
                .finish(),
        )
        .finish();
    store
        .submit(move |tx| reserve_sequence(tx, &"ses_one".into(), 19))
        .unwrap()
        .await
        .unwrap();

    service
        .compaction_end(EndInput {
            basis: None,
            fence: None,
            id: job_id,
            owner: "owner".into(),
            manifest: parse_manifest(&manifest).unwrap(),
            revision: 1,
            boundary: session_compaction::Boundary {
                message_id: covered_id,
                seq: NonNegativeInt::new(10).unwrap(),
            },
            metrics: session_compaction::Metrics {
                excluded_messages: NonNegativeInt::new(2).unwrap(),
                excluded_parts: NonNegativeInt::new(0).unwrap(),
                input_tokens: NonNegativeInt::new(1_000).unwrap(),
                retained_tokens: NonNegativeInt::new(100).unwrap(),
            },
            now: 20,
        })
        .await
        .unwrap();

    let checkpoint = history_pruning::checkpoint(&store.snapshot().unwrap(), &id())
        .unwrap()
        .unwrap();
    assert_eq!(checkpoint.through, 10);

    let child = service.fork(&id(), Some(target_id)).await.unwrap();
    let child_row = store
        .snapshot()
        .unwrap()
        .get::<SessionTable>(&tuple_key(&[KeyPart::String(child.id.as_lossless())]))
        .unwrap()
        .unwrap();
    assert_eq!(child_row.fork_seq, Some(14));

    let assembly = service
        .assemble_instructions(&child.id, &updated_sources)
        .unwrap();
    assert!(
        assembly.updates.iter().all(|entry| entry.seq > 10),
        "expected no pre-compaction instruction updates (seq <= 10), got {:?}",
        assembly.updates
    );
    assert!(
        assembly
            .initial
            .to_utf8()
            .unwrap()
            .contains("Pre-compaction instructions"),
        "expected checkpoint initial instructions to contain pre-compaction update"
    );

    let history = service.context(&child.id).unwrap();
    let checkpoint = history
        .iter()
        .position(|message| {
            matches!(
                message,
                session_message::Info::Synthetic(synthetic)
                    if synthetic
                        .text
                        .to_utf8()
                        .unwrap_or_default()
                        .contains("<conversation-checkpoint>")
            )
        })
        .expect("the copy starts its next request at the summary");
    assert!(
        history[..checkpoint]
            .iter()
            .all(|message| !matches!(message, session_message::Info::System(_))),
        "pre-compaction instruction notice leaked before checkpoint: {:?}",
        &history[..=checkpoint]
    );
}

#[compio::test]
async fn forked_session_preserves_copied_skill_origin_metadata() {
    use ycoding_core::session::skill;
    use ycoding_schema::{LosslessString, session_message, stringify_json};
    use ycoding_store::{
        resources::{get_kv, set_kv},
        session::Document,
    };

    let automatic_key =
        |session_id: &session::Id, message_id: &session_message::Id| -> LosslessString {
            format!(
                "skill-automatic:{}:{}",
                stringify_json(&session_id.encode()),
                stringify_json(&message_id.encode()),
            )
            .into()
        };

    let store = support::store();
    let service = Service::new(store.client());
    let parent = id();

    skill::activate(
        &service,
        &parent,
        parse_json(
            r#"{"id":"explicit-skill","name":"Explicit Skill","text":"Explicit body","directory":"/skills/explicit"}"#,
        )
        .unwrap(),
        1,
    )
    .await
    .unwrap();
    skill::activate(
        &service,
        &parent,
        parse_json(
            r#"{"id":"auto-skill","name":"Auto Skill","text":"Auto body","directory":"/skills/auto"}"#,
        )
        .unwrap(),
        2,
    )
    .await
    .unwrap();

    let parent_skills: Vec<session_message::Skill> = service
        .transcript(&parent)
        .unwrap()
        .into_iter()
        .filter_map(|message| match message {
            session_message::Info::Skill(item) => Some(item),
            _ => None,
        })
        .collect();
    assert_eq!(parent_skills.len(), 2);
    let parent_explicit = parent_skills
        .iter()
        .find(|item| item.skill.as_str() == Some("explicit-skill"))
        .unwrap();
    let parent_auto = parent_skills
        .iter()
        .find(|item| item.skill.as_str() == Some("auto-skill"))
        .unwrap();

    assert_eq!(
        get_kv(
            &store.snapshot().unwrap(),
            &automatic_key(&parent, &parent_explicit.id)
        )
        .unwrap()
        .map(|doc| doc.value().clone()),
        Some(JsonValue::Bool(false))
    );

    let auto_kv_key = automatic_key(&parent, &parent_auto.id);
    store
        .submit(move |tx| set_kv(tx, &auto_kv_key, &Document::new(JsonValue::Bool(true))?, 2))
        .unwrap()
        .await
        .unwrap();

    let child = service.fork(&parent, None).await.unwrap();
    let child_skills: Vec<session_message::Skill> = service
        .transcript(&child.id)
        .unwrap()
        .into_iter()
        .filter_map(|message| match message {
            session_message::Info::Skill(item) => Some(item),
            _ => None,
        })
        .collect();
    assert_eq!(child_skills.len(), 2);

    let child_explicit = child_skills
        .iter()
        .find(|item| item.skill.as_str() == Some("explicit-skill"))
        .unwrap();
    let child_auto = child_skills
        .iter()
        .find(|item| item.skill.as_str() == Some("auto-skill"))
        .unwrap();
    assert_ne!(child_explicit.id, parent_explicit.id);
    assert_ne!(child_auto.id, parent_auto.id);

    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        get_kv(&snapshot, &automatic_key(&child.id, &child_explicit.id))
            .unwrap()
            .map(|doc| doc.value().clone()),
        Some(JsonValue::Bool(false))
    );
    assert_eq!(
        get_kv(&snapshot, &automatic_key(&child.id, &child_auto.id))
            .unwrap()
            .map(|doc| doc.value().clone()),
        Some(JsonValue::Bool(true))
    );
}

#[compio::test]
async fn observing_effective_instructions_does_not_repair_a_missing_projection() {
    let store = support::store();
    let service = Service::new(store.client());
    let sources = vec![ycoding_core::instructions::constant(
        "api/task",
        "Initial instructions",
    )];
    service
        .prepare_instructions(&id(), &sources, 1)
        .await
        .unwrap();
    let state_key = || tuple_key(&[KeyPart::String(id().as_lossless())]);
    assert!(
        store
            .submit(move |tx| tx.delete::<InstructionStateTable>(&state_key()))
            .unwrap()
            .await
            .unwrap()
    );
    let observation = service.observe_instructions(&id(), &sources).await.unwrap();
    assert!(observation.delta.0.is_empty());
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<InstructionStateTable>(&state_key())
            .unwrap()
            .is_none(),
        "observation submitted a repair write"
    );
    service.commit_instructions(observation, 2).await.unwrap();
    assert!(
        store
            .snapshot()
            .unwrap()
            .get::<InstructionStateTable>(&state_key())
            .unwrap()
            .is_some()
    );
}
