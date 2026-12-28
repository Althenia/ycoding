use std::{future::Future, pin::Pin, sync::Arc};
use ycoding_core::session::{
    compaction_execution::{self, ManifestFuture},
    compaction_job::{AdmitInput, CompactionError, EndInput, FailInput, Lease, Target},
    context_manifest::{Manifest, manifest_digest, parse_manifest},
    runner::Clock,
    store::Service,
};
use ycoding_schema::{
    DomainDecode, JsonValue, parse_json, schema::NonNegativeInt, session, session_compaction,
    session_message, session_message::Info,
};
use ycoding_store::{
    TableSpec,
    resources::{StateBlob, StateBlobTable, StateLink, StateLinkTable},
    session::{
        ContextState, ContextStateTable, Document, Exclusion, ExclusionTable, ManifestTable,
        Message, MessageTable, Revision, RevisionTable, Sequence, SequenceTable,
        prepared::{Account, AccountTable},
    },
};

#[path = "session_support/mod.rs"]
mod support;

fn id() -> session::Id {
    session::Id::new("ses_one").unwrap()
}

async fn prepared() -> (ycoding_store::Store, Service, session_message::Id, i64) {
    prepared_in(support::store()).await
}

async fn prepared_in(
    store: ycoding_store::Store,
) -> (ycoding_store::Store, Service, session_message::Id, i64) {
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
        .wait()
        .unwrap();
    let service = Service::new(store.client());
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new("msg_input").unwrap(),
            session_id: id(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(r#"{"type":"user","data":{"text":"History"},"delivery":"steer"}"#)
                    .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_input").unwrap(),
            created: 1,
        })
        .await
        .unwrap();
    service.promote_steers(&id(), 2).await.unwrap();
    let seq = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"msg_input".into()),
        ]))
        .unwrap()
        .unwrap()
        .seq;
    (
        store,
        service,
        session_message::Id::new("msg_input").unwrap(),
        seq,
    )
}

fn admission(
    message: &session_message::Id,
    seq: i64,
    trigger: session_compaction::Trigger,
) -> AdmitInput {
    AdmitInput {
        id: None,
        session: id(),
        trigger,
        requested_through_message: message.clone(),
        requested_through_seq: seq,
        base_context_revision: 0,
        target_max_input_tokens: 1000,
        config_digest: "c".repeat(64),
        pressure: Some(session_compaction::Pressure {
            estimated_input_tokens: NonNegativeInt::new(900).unwrap(),
            safe_input_tokens: NonNegativeInt::new(800).unwrap(),
        }),
    }
}

fn compactions(service: &Service) -> Vec<session_message::Compaction> {
    service
        .context(&id())
        .unwrap()
        .into_iter()
        .filter_map(|message| match message {
            Info::Compaction(compaction) => Some(compaction),
            _ => None,
        })
        .collect()
}

fn event_types(store: &ycoding_store::Store) -> Vec<String> {
    let prefix = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(&"ses_one".into())]);
    store
        .snapshot()
        .unwrap()
        .index_range::<ycoding_store::session::EventTable>(
            "event_aggregate_seq_idx",
            ycoding_store::IndexQuery {
                lower: std::ops::Bound::Unbounded,
                upper: std::ops::Bound::Unbounded,
                prefix: Some(&prefix),
                order: ycoding_store::IndexOrder::Ascending,
                after: None,
                limit: 1000,
            },
        )
        .unwrap()
        .into_iter()
        .map(|event| event.record.type_.as_str().unwrap().to_string())
        .filter(|kind| kind.starts_with("session.compaction"))
        .collect()
}

fn lease(owner: &str, now: i64, expires_at: i64) -> Lease {
    Lease {
        owner: owner.into(),
        now,
        expires_at,
    }
}

#[compio::test]
async fn admission_projects_one_pending_message_and_is_idempotent_by_identity_and_trigger() {
    let (store, service, message, seq) = prepared().await;
    let job = service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Automatic),
            10,
        )
        .await
        .unwrap();
    assert_eq!(job.status.as_str(), Some("pending"));
    assert_eq!(job.trigger.as_str(), Some("mandatory"));
    let all = compactions(&service);
    let [session_message::Compaction::Pending(pending)] = all.as_slice() else {
        panic!()
    };
    assert_eq!(
        pending
            .pressure
            .as_ref()
            .unwrap()
            .estimated_input_tokens
            .get(),
        900
    );
    let advised = service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Automatic),
            11,
        )
        .await
        .unwrap();
    assert_eq!(advised.id, job.id);
    let reused = AdmitInput {
        id: Some(session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap()),
        target_max_input_tokens: 999,
        ..admission(&message, seq, session_compaction::Trigger::Automatic)
    };
    assert!(matches!(
        service.compaction_admit(reused, 12).await,
        Err(CompactionError::Conflict { .. })
    ));
    let stale = AdmitInput {
        base_context_revision: 3,
        ..admission(&message, seq, session_compaction::Trigger::Manual)
    };
    assert!(matches!(
        service.compaction_admit(stale, 13).await,
        Err(CompactionError::Conflict { .. })
    ));
    assert_eq!(event_types(&store), vec!["session.compaction.admitted.2"]);
}

#[compio::test]
async fn an_incompatible_admission_supersedes_the_pending_job_and_a_compatible_one_extends_it() {
    let (store, service, message, seq) = prepared().await;
    let first = service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Automatic),
            10,
        )
        .await
        .unwrap();
    let changed = AdmitInput {
        target_max_input_tokens: 500,
        ..admission(&message, seq, session_compaction::Trigger::Manual)
    };
    let second = service.compaction_admit(changed, 11).await.unwrap();
    assert_ne!(second.id, first.id);
    let old = service
        .compaction_job(
            &session_compaction::Id::decode(&JsonValue::String(first.id.clone())).unwrap(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(old.status.as_str(), Some("failed"));
    assert_eq!(
        old.error_code.as_ref().and_then(|code| code.as_str()),
        Some("superseded")
    );
    assert!(compactions(&service).iter().any(|message| matches!(
        message,
        session_message::Compaction::Failed(failed) if failed.code == session_compaction::FailureCode::Superseded
    )));
    assert_eq!(
        event_types(&store),
        vec![
            "session.compaction.admitted.2",
            "session.compaction.failed.2",
            "session.compaction.admitted.2"
        ]
    );
    let pending = service.compaction_pending(&id()).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, second.id);
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new("msg_later").unwrap(),
            session_id: id(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(r#"{"type":"user","data":{"text":"Later"},"delivery":"steer"}"#)
                    .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_later").unwrap(),
            created: 3,
        })
        .await
        .unwrap();
    service.promote_steers(&id(), 4).await.unwrap();
    let later_seq = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"msg_later".into()),
        ]))
        .unwrap()
        .unwrap()
        .seq;
    let extended = service
        .compaction_admit(
            AdmitInput {
                target_max_input_tokens: 500,
                ..admission(
                    &session_message::Id::new("msg_later").unwrap(),
                    later_seq,
                    session_compaction::Trigger::Manual,
                )
            },
            14,
        )
        .await
        .unwrap();
    assert_eq!(extended.id, second.id);
    assert_eq!(extended.requested_through_seq, later_seq);
    assert_eq!(
        extended.requested_through_message_id.as_str(),
        Some("msg_later")
    );
}

#[compio::test]
async fn a_claim_runs_the_job_once_and_only_an_expired_lease_is_reclaimed() {
    let (store, service, message, seq) = prepared().await;
    let job = service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Automatic),
            10,
        )
        .await
        .unwrap();
    let claimed = service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 30))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.status.as_str(), Some("running"));
    assert_eq!(claimed.attempts, 1);
    assert!(matches!(
        compactions(&service).as_slice(),
        [session_message::Compaction::Running(_)]
    ));
    assert!(
        service
            .compaction_claim(Target::Session(id()), lease("owner-b", 25, 40))
            .await
            .unwrap()
            .is_none()
    );
    let job_id = session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap();
    assert!(matches!(
        service
            .compaction_heartbeat(job_id.clone(), "owner-b".into(), 50)
            .await,
        Err(CompactionError::Ownership { .. })
    ));
    let extended = service
        .compaction_heartbeat(job_id.clone(), "owner-a".into(), 60)
        .await
        .unwrap();
    assert_eq!(extended.lease_expires_at, Some(60));
    assert!(
        service
            .compaction_claim(Target::Job(job_id.clone()), lease("owner-b", 59, 70))
            .await
            .unwrap()
            .is_none()
    );
    let reclaimed = service
        .compaction_claim(Target::Job(job_id), lease("owner-b", 60, 70))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reclaimed.attempts, 2);
    assert_eq!(
        reclaimed
            .lease_owner
            .as_ref()
            .and_then(|owner| owner.as_str()),
        Some("owner-b")
    );
    assert!(matches!(
        service
            .compaction_claim(Target::Session(id()), lease("", 1, 2))
            .await,
        Err(CompactionError::Conflict { .. })
    ));
    assert_eq!(
        event_types(&store),
        vec![
            "session.compaction.admitted.2",
            "session.compaction.started.2"
        ]
    );
}

fn manifest(message: &str, seq: i64) -> Manifest {
    let content = format!(
        r#"{{"schemaVersion":1,"baseContextRevision":0,"coveredThrough":{{"messageID":"{message}","seq":{seq}}},"protectedState":[],"exclusions":[],"inputTokens":10,"retainedTokens":5}}"#
    );
    parse_manifest(&parse_json(&content).unwrap()).unwrap()
}

fn settlement(
    job: &ycoding_store::session::Job,
    owner: &str,
    manifest: Manifest,
    revision: i64,
) -> EndInput {
    EndInput {
        basis: None,
        fence: None,
        id: session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap(),
        owner: owner.into(),
        manifest,
        revision,
        boundary: session_compaction::Boundary {
            message_id: session_message::Id::decode(&JsonValue::String(
                job.requested_through_message_id.clone(),
            ))
            .unwrap(),
            seq: NonNegativeInt::new(job.requested_through_seq).unwrap(),
        },
        metrics: session_compaction::Metrics {
            excluded_messages: NonNegativeInt::new(2).unwrap(),
            excluded_parts: NonNegativeInt::new(3).unwrap(),
            input_tokens: NonNegativeInt::new(10).unwrap(),
            retained_tokens: NonNegativeInt::new(5).unwrap(),
        },
        now: 40,
    }
}

/// An ended job names a receipt, never the summary itself.
fn receipt(job: &ycoding_store::session::Job, manifest: &Manifest) -> String {
    ycoding_core::session::context_manifest::payload_digest(
        &parse_json(&format!(
            r#"{{"receipt":{{"jobID":"{}","manifestDigest":"{}"}}}}"#,
            job.id.to_utf8().unwrap(),
            manifest_digest(manifest)
        ))
        .unwrap(),
    )
}

#[compio::test]
async fn settlement_atomically_publishes_the_manifest_and_active_revision_once() {
    let (store, service, message, seq) = prepared().await;
    service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Automatic),
            10,
        )
        .await
        .unwrap();
    let running = service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 30))
        .await
        .unwrap()
        .unwrap();
    let candidate = manifest("msg_input", seq);
    let digest = manifest_digest(&candidate);
    let bad = manifest("msg_other", seq);
    let has_manifest = |digest: &str| {
        store
            .snapshot()
            .unwrap()
            .get::<ManifestTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(&digest.into()),
            ]))
            .unwrap()
            .is_some()
    };
    assert!(matches!(
        service
            .compaction_end(settlement(&running, "owner-a", bad.clone(), 1))
            .await,
        Err(CompactionError::Conflict { .. })
    ));
    assert!(!has_manifest(&manifest_digest(&bad)));
    assert!(matches!(
        service
            .compaction_end(settlement(&running, "owner-b", candidate.clone(), 1))
            .await,
        Err(CompactionError::Ownership { .. })
    ));
    assert!(matches!(
        service
            .compaction_end(settlement(&running, "owner-a", candidate.clone(), 5))
            .await,
        Err(CompactionError::Conflict { .. })
    ));
    assert!(!has_manifest(&digest));
    let ended = service
        .compaction_end(settlement(&running, "owner-a", candidate.clone(), 1))
        .await
        .unwrap();
    assert_eq!(ended.status.as_str(), Some("ended"));
    assert!(has_manifest(&digest));
    assert_eq!(
        ended
            .manifest_digest
            .as_ref()
            .and_then(|value| value.as_str()),
        Some(receipt(&ended, &candidate).as_str())
    );
    let all = compactions(&service);
    let [session_message::Compaction::Completed(completed)] = all.as_slice() else {
        panic!()
    };
    assert_eq!(completed.revision.get(), 1);
    assert_eq!(completed.metrics.excluded_parts.get(), 3);
    let state = store
        .snapshot()
        .unwrap()
        .get::<ContextStateTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"ses_one".into()),
        ]))
        .unwrap()
        .unwrap();
    assert_eq!(state.revision, 1);
    assert_eq!(
        state
            .manifest_digest
            .as_ref()
            .and_then(|value| value.as_str()),
        Some(digest.as_str())
    );
    assert_eq!(
        state
            .covered_through_message_id
            .as_ref()
            .and_then(|value| value.as_str()),
        Some("msg_input")
    );
    assert_eq!(state.covered_through_seq, Some(seq));
    let revision = store
        .snapshot()
        .unwrap()
        .get::<RevisionTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"ses_one".into()),
            ycoding_store::KeyPart::I64(1),
        ]))
        .unwrap()
        .unwrap();
    assert_eq!(revision.parent_revision, Some(0));
    assert_eq!(
        revision
            .manifest_digest
            .as_ref()
            .and_then(|value| value.as_str()),
        Some(digest.as_str())
    );
    assert_eq!(
        service
            .compaction_end(settlement(&running, "owner-a", candidate, 1))
            .await
            .unwrap()
            .id,
        ended.id
    );
    assert!(matches!(
        service
            .compaction_end(settlement(&running, "owner-a", bad, 1))
            .await,
        Err(CompactionError::Conflict { .. })
    ));
    assert_eq!(
        event_types(&store),
        vec![
            "session.compaction.admitted.2",
            "session.compaction.started.2",
            "session.compaction.ended.2"
        ]
    );
}

fn state_link(store: &ycoding_store::Store, message: &str, digest: &str) {
    let message = message.to_string();
    let digest = digest.to_string();
    store
        .submit(move |tx| {
            ycoding_store::resources::capture_state(
                tx,
                &StateBlob {
                    digest: digest.as_str().into(),
                    provider: "openai".into(),
                    model_id: "gpt".into(),
                    item_type: "compaction".into(),
                    content: Document::new(parse_json(r#"{"type":"compaction"}"#).unwrap())?,
                    time_created: 1,
                },
                &StateLink {
                    session_id: "ses_one".into(),
                    message_id: message.as_str().into(),
                    part_ordinal: 0,
                    part_kind: "reasoning".into(),
                    provider: "openai".into(),
                    model_id: "gpt".into(),
                    blob_digest: digest.as_str().into(),
                    context_revision: 0,
                    time_created: 1,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn has_state_link(store: &ycoding_store::Store, message: &str) -> bool {
    store
        .snapshot()
        .unwrap()
        .get::<StateLinkTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"ses_one".into()),
            ycoding_store::KeyPart::String(&message.into()),
            ycoding_store::KeyPart::I64(0),
            ycoding_store::KeyPart::String(&"reasoning".into()),
        ]))
        .unwrap()
        .is_some()
}

fn has_state_blob(store: &ycoding_store::Store, digest: &str) -> bool {
    store
        .snapshot()
        .unwrap()
        .get::<StateBlobTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&digest.into()),
        ]))
        .unwrap()
        .is_some()
}

async fn reclaimed(store: &ycoding_store::Store) {
    while store
        .submit(ycoding_store::session::reclaim_next)
        .unwrap()
        .await
        .unwrap()
    {}
}

#[compio::test]
async fn activation_rebases_provider_state_links_through_the_boundary_and_keeps_later_ones() {
    let (store, service, message, seq) = prepared().await;
    state_link(&store, "msg_input", &"a".repeat(64));
    state_link(&store, "msg_after", &"b".repeat(64));
    service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Automatic),
            10,
        )
        .await
        .unwrap();
    let running = service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 30))
        .await
        .unwrap()
        .unwrap();
    assert!(has_state_link(&store, "msg_input"));
    service
        .compaction_end(settlement(
            &running,
            "owner-a",
            manifest("msg_input", seq),
            1,
        ))
        .await
        .unwrap();
    reclaimed(&store).await;
    assert!(!has_state_link(&store, "msg_input"));
    assert!(has_state_link(&store, "msg_after"));
    assert!(!has_state_blob(&store, &"a".repeat(64)));
    assert!(has_state_blob(&store, &"b".repeat(64)));
}

#[compio::test]
async fn activating_a_summary_costs_the_same_for_any_amount_of_covered_provider_state() {
    const LINKS: i64 = 12_000;
    let (store, service, message, seq) = prepared().await;
    let digest = "a".repeat(64);
    state_link(&store, "msg_input", &digest);
    for start in (1..LINKS).step_by(1_000) {
        let digest = digest.clone();
        store
            .submit(move |tx| {
                for ordinal in start..(start + 1_000).min(LINKS) {
                    StateLinkTable::put(
                        tx,
                        &StateLink {
                            session_id: "ses_one".into(),
                            message_id: "msg_input".into(),
                            part_ordinal: ordinal,
                            part_kind: "reasoning".into(),
                            provider: "openai".into(),
                            model_id: "gpt".into(),
                            blob_digest: digest.as_str().into(),
                            context_revision: 0,
                            time_created: 1,
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
    }
    service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Manual),
            10,
        )
        .await
        .unwrap();
    let running = service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 30))
        .await
        .unwrap()
        .unwrap();
    let activation = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let measured = activation.clone();
    let _observed = store.observe_projections(move |_, keys, _, _| {
        if keys.iter().any(|(table, _)| *table == RevisionTable::NAME) {
            measured.store(keys.len(), std::sync::atomic::Ordering::SeqCst);
        }
        true
    });
    service
        .compaction_end(settlement(
            &running,
            "owner-a",
            manifest("msg_input", seq),
            1,
        ))
        .await
        .unwrap();
    let activation = activation.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        (1..100).contains(&activation),
        "the activation changed {activation} entries"
    );
    reclaimed(&store).await;
    assert!(
        store
            .snapshot()
            .unwrap()
            .scan::<StateLinkTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 1)
            .unwrap()
            .is_empty()
    );
    assert!(!has_state_blob(&store, &digest));
}

const TAIL: usize = 4;

fn answer(name: &str, seq: i64) -> Message {
    Message {
        id: name.into(),
        session_id: "ses_one".into(),
        type_: "assistant".into(),
        seq,
        time_created: 1,
        time_updated: 1,
        data: parse_json(
            r#"{"agent":"build","model":{"providerID":"openai","id":"gpt"},"content":[{"type":"text","text":"Answer"}],"finish":"stop","time":{"created":1,"completed":2}}"#,
        )
        .unwrap(),
    }
}

/// Answers with their own provider state and account row, and as many exclusions of revision 0.
async fn seed_answers(store: &ycoding_store::Store, covered: usize, first: i64) -> Message {
    let excluded = "e".repeat(64);
    store
        .submit({
            let excluded = excluded.clone();
            move |tx| {
                ManifestTable::insert(
                    tx,
                    &ycoding_store::session::Manifest {
                        digest: excluded.as_str().into(),
                        schema_version: 1,
                        content: Document::new(parse_json("{}").unwrap())?,
                        input_tokens: 1,
                        retained_tokens: 1,
                        time_created: 1,
                    },
                )
            }
        })
        .unwrap()
        .await
        .unwrap();
    let total = covered + TAIL;
    for start in (0..total).step_by(500) {
        let excluded = excluded.clone();
        store
            .submit(move |tx| {
                for index in start..(start + 500).min(total) {
                    let name = format!("msg_answer_{index:06}");
                    let digest = format!("{index:064x}");
                    MessageTable::insert(tx, &answer(&name, first + index as i64))?;
                    ycoding_store::resources::capture_state(
                        tx,
                        &StateBlob {
                            digest: digest.as_str().into(),
                            provider: "openai".into(),
                            model_id: "gpt".into(),
                            item_type: "reasoning".into(),
                            content: Document::new(parse_json(r#"{"type":"reasoning"}"#).unwrap())?,
                            time_created: 1,
                        },
                        &StateLink {
                            session_id: "ses_one".into(),
                            message_id: name.as_str().into(),
                            part_ordinal: 0,
                            part_kind: "reasoning".into(),
                            provider: "openai".into(),
                            model_id: "gpt".into(),
                            blob_digest: digest.as_str().into(),
                            context_revision: 0,
                            time_created: 1,
                        },
                    )?;
                    AccountTable::insert(
                        tx,
                        &Account {
                            owner: "ses_one".into(),
                            digest: "account".into(),
                            assistant: name.as_str().into(),
                            count: 1,
                        },
                    )?;
                    if index < covered {
                        ExclusionTable::insert(
                            tx,
                            &Exclusion {
                                session_id: "ses_one".into(),
                                context_revision: 0,
                                target_key: digest.as_str().into(),
                                target_kind: "message".into(),
                                target_selector: Document::new(
                                    parse_json(&format!(r#"{{"messageID":"{name}"}}"#)).unwrap(),
                                )?,
                                dependency_group: None,
                                reason: "stale_tool_result".into(),
                                manifest_digest: excluded.as_str().into(),
                            },
                        )?;
                    }
                }
                SequenceTable::put(
                    tx,
                    &Sequence {
                        aggregate_id: "ses_one".into(),
                        seq: first + total as i64,
                        owner_id: None,
                    },
                )
            })
            .unwrap()
            .await
            .unwrap();
    }
    answer(
        &format!("msg_answer_{:06}", covered - 1),
        first + covered as i64 - 1,
    )
}

/// Reads what the next request replays and returns the rows it took from each table.
fn replayed(store: &ycoding_store::Store) -> std::collections::BTreeMap<&'static str, usize> {
    let reads = store.read_statement(usize::MAX);
    let service = Service::new(reads.client().clone());
    let history = service.model_history(&id()).unwrap();
    assert!(matches!(
        &history[0].message,
        Info::Synthetic(summary) if summary.text.to_utf8().unwrap().contains("Earlier summary")
    ));
    let assistants = history
        .into_iter()
        .filter_map(|entry| match entry.message {
            Info::Assistant(assistant) => Some(assistant.id.as_lossless().clone()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(assistants.len(), TAIL);
    let accounts = service
        .provider_accounts(&id(), "account", &assistants)
        .unwrap();
    assert_eq!(accounts, assistants);
    let states = service
        .provider_states(&id(), &"openai".into(), &"gpt".into(), &accounts)
        .unwrap();
    assert_eq!(states.len(), TAIL);
    assert!(
        service
            .provider_states(&id(), &"openai".into(), &"other".into(), &accounts)
            .unwrap()
            .is_empty()
    );
    assert!(
        service
            .provider_accounts(&id(), "other", &assistants)
            .unwrap()
            .is_empty()
    );
    reads.usage().tables
}

async fn replay_reads(covered: usize) -> Vec<std::collections::BTreeMap<&'static str, usize>> {
    let home =
        std::env::temp_dir().join(format!("ycoding-replay-{}-{covered}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let path = home.join("core.redb");
    let store = ycoding_store::Store::initialize(
        &path,
        ycoding_store::Options::core(),
        support::CATALOG,
        ycoding_store::Metadata::new([9; 16], 1),
    )
    .unwrap();
    store.submit(support::seed).unwrap().wait().unwrap();
    let (store, service, _, seq) = prepared_in(store).await;
    let last = seed_answers(&store, covered, seq + 1).await;
    let boundary = session_message::Id::new(last.id.to_utf8().unwrap()).unwrap();
    service
        .compaction_admit(
            admission(&boundary, last.seq, session_compaction::Trigger::Manual),
            10,
        )
        .await
        .unwrap();
    let running = service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 30))
        .await
        .unwrap()
        .unwrap();
    let digest = ycoding_core::session::context_manifest::payload_digest(&last.data);
    let through = format!(
        r#"{{"messageID":"{}","seq":{}}}"#,
        last.id.to_utf8().unwrap(),
        last.seq
    );
    let content = format!(
        r#"{{"schemaVersion":1,"baseContextRevision":0,"coveredThrough":{through},"protectedState":[],"exclusions":[],"summary":{{"text":"Earlier summary","coveredThrough":{through},"digest":"{digest}"}},"inputTokens":10,"retainedTokens":5}}"#
    );
    service
        .compaction_end(settlement(
            &running,
            "owner-a",
            parse_manifest(&parse_json(&content).unwrap()).unwrap(),
            1,
        ))
        .await
        .unwrap();
    let mut reads = vec![replayed(&store)];
    store
        .submit(ycoding_store::session::reclaim_next)
        .unwrap()
        .await
        .unwrap();
    reads.push(replayed(&store));
    drop(service);
    store.shutdown().unwrap();
    let store = ycoding_store::Store::open(&path, ycoding_store::Options::core(), support::CATALOG)
        .unwrap();
    let service = Service::new(store.client());
    reads.push(replayed(&store));
    reclaimed(&store).await;
    reads.push(replayed(&store));
    drop(service);
    let snapshot = store.snapshot().unwrap();

    let links = snapshot
        .scan::<StateLinkTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            TAIL + 1,
        )
        .unwrap();
    assert_eq!(links.len(), TAIL);
    assert!(
        snapshot
            .scan::<ExclusionTable>(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, 1,)
            .unwrap()
            .is_empty()
    );
    drop(snapshot);
    store.shutdown().unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    reads
}

#[compio::test]
async fn a_request_after_a_summary_reads_only_its_own_tail_before_during_and_after_cleanup() {
    let short = replay_reads(50).await;
    let long = replay_reads(12_000).await;
    for reads in short.iter().chain(&long) {
        assert_eq!(reads, &short[0]);
        assert_eq!(reads.get(ExclusionTable::NAME), None);
        for table in [
            AccountTable::NAME,
            StateLinkTable::NAME,
            StateBlobTable::NAME,
        ] {
            assert!(reads[table] <= 2 * TAIL, "{table}: {reads:?}");
        }
        assert!(reads[MessageTable::NAME] <= TAIL + 8, "{reads:?}");
    }
    assert_eq!(long, short);
}

#[compio::test]
async fn a_fork_replays_the_provider_state_of_the_messages_it_copied_and_drops_it_with_the_fork() {
    let (store, service, _, seq) = prepared().await;
    seed_answers(&store, 1, seq + 1).await;
    let child = service.fork(&id(), None).await.unwrap().id;
    let assistants = service
        .model_history(&child)
        .unwrap()
        .into_iter()
        .filter_map(|entry| match entry.message {
            Info::Assistant(assistant) => Some(assistant.id.as_lossless().clone()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(assistants.len(), TAIL + 1);
    let accounts = service
        .provider_accounts(&child, "account", &assistants)
        .unwrap();
    assert_eq!(accounts, assistants);
    let states = service
        .provider_states(&child, &"openai".into(), &"gpt".into(), &accounts)
        .unwrap();
    assert_eq!(states.len(), TAIL + 1);
    assert!(
        service
            .provider_accounts(&child, "other", &assistants)
            .unwrap()
            .is_empty()
    );
    service.remove(&child).await.unwrap();
    let snapshot = store.snapshot().unwrap();
    let all = std::ops::Bound::<&[u8]>::Unbounded;
    assert_eq!(
        snapshot
            .scan::<AccountTable>(all, all, 2 * TAIL + 4)
            .unwrap()
            .len(),
        TAIL + 1
    );
    assert_eq!(
        snapshot
            .scan::<StateLinkTable>(all, all, 2 * TAIL + 4)
            .unwrap()
            .len(),
        TAIL + 1
    );
}

#[compio::test]
async fn failures_follow_the_status_and_owner_rules_and_deterministic_ones_are_remembered() {
    let (_store, service, message, seq) = prepared().await;
    let job = service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Automatic),
            10,
        )
        .await
        .unwrap();
    let job_id = session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap();
    let fail = |owner: Option<&str>, code| FailInput {
        id: job_id.clone(),
        owner: owner.map(str::to_string),
        code,
        now: 50,
    };
    assert!(matches!(
        service
            .compaction_fail(fail(None, session_compaction::FailureCode::ProviderFailed))
            .await,
        Err(CompactionError::Conflict { .. })
    ));
    service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 30))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        service
            .compaction_fail(fail(
                Some("owner-b"),
                session_compaction::FailureCode::ContextLimitUnresolved
            ))
            .await,
        Err(CompactionError::Ownership { .. })
    ));
    let failed = service
        .compaction_fail(fail(
            Some("owner-a"),
            session_compaction::FailureCode::ContextLimitUnresolved,
        ))
        .await
        .unwrap();
    assert_eq!(
        failed
            .error_message
            .as_ref()
            .and_then(|value| value.as_str()),
        Some("Compaction did not resolve the context limit")
    );
    assert!(matches!(
        service
            .compaction_fail(fail(
                Some("owner-a"),
                session_compaction::FailureCode::Cancelled
            ))
            .await,
        Err(CompactionError::Conflict { .. })
    ));
    let all = compactions(&service);
    let [session_message::Compaction::Failed(message_failed)] = all.as_slice() else {
        panic!()
    };
    assert_eq!(
        message_failed.error.r#type.as_str(),
        Some("compaction_context_limit_unresolved")
    );
    let unchanged = admission(&message, seq, session_compaction::Trigger::Automatic);
    assert!(
        service
            .compaction_has_unchanged_deterministic_failure(AdmitInput { ..unchanged })
            .await
            .unwrap()
    );
    let changed = AdmitInput {
        target_max_input_tokens: 1,
        ..admission(&message, seq, session_compaction::Trigger::Automatic)
    };
    assert!(
        !service
            .compaction_has_unchanged_deterministic_failure(changed)
            .await
            .unwrap()
    );
}

async fn fail_claimed(
    service: &Service,
    message: &session_message::Id,
    seq: i64,
    code: session_compaction::FailureCode,
    now: i64,
) {
    let job = service
        .compaction_admit(
            admission(message, seq, session_compaction::Trigger::Automatic),
            now,
        )
        .await
        .unwrap();
    service
        .compaction_claim(Target::Session(id()), lease("owner-a", now + 1, now + 100))
        .await
        .unwrap()
        .unwrap();
    service
        .compaction_fail(FailInput {
            id: session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap(),
            owner: Some("owner-a".into()),
            code,
            now: now + 2,
        })
        .await
        .unwrap();
}

async fn remembered(service: &Service, input: AdmitInput) -> bool {
    service
        .compaction_has_unchanged_deterministic_failure(input)
        .await
        .unwrap()
}

#[compio::test]
async fn w48_r2_a_remembered_deterministic_failure_matches_only_its_boundary_revision_policy_and_target()
 {
    let (_store, service, message, seq) = prepared().await;
    fail_claimed(
        &service,
        &message,
        seq,
        session_compaction::FailureCode::InvalidManifest,
        10,
    )
    .await;
    let unchanged = || admission(&message, seq, session_compaction::Trigger::Automatic);
    assert!(remembered(&service, unchanged()).await);
    for changed in [
        AdmitInput {
            requested_through_seq: seq + 1,
            ..unchanged()
        },
        AdmitInput {
            requested_through_message: session_message::Id::new("msg_later").unwrap(),
            ..unchanged()
        },
        AdmitInput {
            base_context_revision: 1,
            ..unchanged()
        },
        AdmitInput {
            config_digest: "e".repeat(64),
            ..unchanged()
        },
        AdmitInput {
            target_max_input_tokens: 999,
            ..unchanged()
        },
    ] {
        assert!(!remembered(&service, changed).await);
    }
}

#[compio::test]
async fn w48_r2_provider_protected_state_and_migration_failures_are_never_remembered() {
    let (_store, service, message, seq) = prepared().await;
    for (index, code) in [
        session_compaction::FailureCode::ProviderFailed,
        session_compaction::FailureCode::ProtectedStateChanged,
        session_compaction::FailureCode::MigrationFailed,
    ]
    .into_iter()
    .enumerate()
    {
        fail_claimed(&service, &message, seq, code, 10 + 10 * index as i64).await;
        assert!(
            !remembered(
                &service,
                admission(&message, seq, session_compaction::Trigger::Automatic)
            )
            .await
        );
    }
}

#[compio::test]
async fn compaction_end_accepts_a_summary_boundary_earlier_than_manifest_boundary_and_keeps_tail_state_links()
 {
    let (store, service, _message, seq) = prepared().await;
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new("msg_after").unwrap(),
            session_id: id(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(r#"{"type":"user","data":{"text":"After"},"delivery":"steer"}"#)
                    .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_after").unwrap(),
            created: 3,
        })
        .await
        .unwrap();
    service.promote_steers(&id(), 4).await.unwrap();
    let input_row = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"msg_input".into()),
        ]))
        .unwrap()
        .unwrap();
    let after_seq = store
        .snapshot()
        .unwrap()
        .get::<MessageTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"msg_after".into()),
        ]))
        .unwrap()
        .unwrap()
        .seq;
    assert!(after_seq > seq);
    state_link(&store, "msg_input", &"a".repeat(64));
    state_link(&store, "msg_after", &"b".repeat(64));
    let after_id = session_message::Id::new("msg_after").unwrap();
    service
        .compaction_admit(
            admission(&after_id, after_seq, session_compaction::Trigger::Automatic),
            10,
        )
        .await
        .unwrap();
    let running = service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 30))
        .await
        .unwrap()
        .unwrap();
    let summary_digest = ycoding_core::session::context_manifest::payload_digest(&input_row.data);
    let content = format!(
        r#"{{"schemaVersion":1,"baseContextRevision":0,"coveredThrough":{{"messageID":"msg_after","seq":{after_seq}}},"protectedState":[],"exclusions":[],"summary":{{"text":"Earlier summary","coveredThrough":{{"messageID":"msg_input","seq":{seq}}},"digest":"{summary_digest}"}},"inputTokens":10,"retainedTokens":5}}"#
    );
    let ended = service
        .compaction_end(settlement(
            &running,
            "owner-a",
            parse_manifest(&parse_json(&content).unwrap()).unwrap(),
            1,
        ))
        .await
        .unwrap();
    assert_eq!(ended.status.as_str(), Some("ended"));
    reclaimed(&store).await;
    assert!(!has_state_link(&store, "msg_input"));
    assert!(has_state_link(&store, "msg_after"));
    assert!(!has_state_blob(&store, &"a".repeat(64)));
    assert!(has_state_blob(&store, &"b".repeat(64)));
}

type Wait = Pin<Box<dyn Future<Output = ()> + Send>>;
type Waiting = Arc<dyn Fn() -> Wait + Send + Sync>;

struct SteppedClock {
    heartbeat: async_channel::Receiver<()>,
    waiting: Waiting,
}

impl Clock for SteppedClock {
    fn now(&self) -> i64 {
        20
    }
    fn sleep(&self, milliseconds: u64) -> Wait {
        if milliseconds > 1_000 {
            let heartbeat = self.heartbeat.clone();
            return Box::pin(async move { heartbeat.recv().await.unwrap() });
        }
        (self.waiting)()
    }
}

async fn record(service: &Service, kind: &str, now: i64, data: String) {
    service
        .publish(ycoding_store::session::NewEvent {
            id: format!("evt_late_{now}").as_str().into(),
            aggregate_id: "ses_one".into(),
            created: now,
            type_: kind.into(),
            data: parse_json(&data).unwrap(),
        })
        .await
        .unwrap();
}

async fn say(service: &Service, message: &str, now: i64) {
    service
        .admit(ycoding_core::session::pending::Request {
            id: session_message::Id::new(message).unwrap(),
            session_id: id(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(r#"{"type":"user","data":{"text":"Later"},"delivery":"steer"}"#)
                    .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new(format!("evt_{message}")).unwrap(),
            created: now,
        })
        .await
        .unwrap();
    service.promote_steers(&id(), now + 1).await.unwrap();
}

async fn undo(service: &Service, to: &str, now: i64) {
    record(
        service,
        "session.revert.staged.1",
        now,
        format!(r#"{{"sessionID":"ses_one","revert":{{"messageID":"{to}"}}}}"#),
    )
    .await;
    record(
        service,
        "session.revert.committed.1",
        now + 1,
        format!(r#"{{"sessionID":"ses_one","to":"{to}"}}"#),
    )
    .await;
}

#[compio::test]
async fn a_finished_summary_activates_after_later_messages_but_not_after_a_change_it_covers() {
    for (change, activates) in [
        ("nothing", true),
        ("append", true),
        ("append and undo", true),
        ("edit", false),
        ("edit of a later message", true),
        ("other source", false),
    ] {
        let (store, service, _, _) = prepared().await;
        record(
            &service,
            "session.skill.activated.1",
            5,
            r#"{"sessionID":"ses_one","id":"alpha","name":"Alpha","text":"Alpha body"}"#.into(),
        )
        .await;
        let message = session_message::Id::new("msg_late_5").unwrap();
        let seq = store
            .snapshot()
            .unwrap()
            .get::<MessageTable>(&ycoding_store::tuple_key(&[
                ycoding_store::KeyPart::String(message.as_lossless()),
            ]))
            .unwrap()
            .unwrap()
            .seq;
        service
            .compaction_admit(
                admission(&message, seq, session_compaction::Trigger::Manual),
                10,
            )
            .await
            .unwrap();
        let running = service
            .compaction_claim(Target::Session(id()), lease("owner-a", 20, 30))
            .await
            .unwrap()
            .unwrap();
        store
            .submit(move |tx| {
                ycoding_store::session::watch_source(
                    tx,
                    &"ses_one".into(),
                    &"source-a".into(),
                    seq,
                    21,
                )
            })
            .unwrap()
            .await
            .unwrap();
        let deactivate = |activation: &str| {
            format!(
                r#"{{"sessionID":"ses_one","id":"alpha","activationMessageID":"{activation}","reason":"conflict_resolved"}}"#
            )
        };
        match change {
            "append" => say(&service, "msg_later", 22).await,
            "append and undo" => {
                say(&service, "msg_later", 22).await;
                undo(&service, "msg_later", 24).await;
            }
            "edit" => {
                record(
                    &service,
                    "session.skill.deactivated.1",
                    22,
                    deactivate("msg_late_5"),
                )
                .await;
            }
            "edit of a later message" => {
                record(
                    &service,
                    "session.skill.activated.1",
                    22,
                    r#"{"sessionID":"ses_one","id":"beta","name":"Beta","text":"Beta body"}"#
                        .into(),
                )
                .await;
                record(
                    &service,
                    "session.skill.deactivated.1",
                    23,
                    deactivate("msg_late_22"),
                )
                .await;
            }
            _ => {}
        }
        let mut input = settlement(&running, "owner-a", manifest("msg_late_5", seq), 1);
        input.basis = Some(
            if change == "other source" {
                "source-b"
            } else {
                "source-a"
            }
            .into(),
        );
        let ended = service.compaction_end(input).await;
        assert_eq!(ended.is_ok(), activates, "{change}: {ended:?}");
        if !activates {
            assert!(
                matches!(&ended, Err(CompactionError::Conflict { message, .. })
                    if message.contains("canonical Session history")),
                "{change}: {ended:?}"
            );
        }
    }
}

async fn second_summary_reads(covered: usize) -> std::collections::BTreeMap<&'static str, usize> {
    use ycoding_core::session::{compaction, compaction_policy, summary_toon};
    let (store, service, _, seq) = prepared().await;
    let last = seed_answers(&store, covered, seq + 1).await;
    let boundary = session_message::Id::new(last.id.to_utf8().unwrap()).unwrap();
    service
        .compaction_admit(
            admission(&boundary, last.seq, session_compaction::Trigger::Manual),
            10,
        )
        .await
        .unwrap();
    let running = service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 30))
        .await
        .unwrap()
        .unwrap();
    let summary = summary_toon::encode(&summary_toon::Memory {
        through_sequence: last.seq,
        objective: "Keep EARLIER-OBJECTIVE".into(),
        in_progress: vec![],
        pending: vec![],
        blocked: vec![],
        decision: vec![],
        skill: vec![],
        requirements: vec![],
        acceptance_criteria: vec![],
        current_state: "Earlier state".into(),
        facts: vec![],
        preferences: vec![],
        constraints: vec![],
        completed: vec![],
        unresolved: vec![],
        important_identifiers: vec![],
        continuation: "Continue".into(),
    });
    let through = format!(
        r#"{{"messageID":"{}","seq":{}}}"#,
        last.id.to_utf8().unwrap(),
        last.seq
    );
    let content = format!(
        r#"{{"schemaVersion":1,"baseContextRevision":0,"coveredThrough":{through},"protectedState":[],"exclusions":[],"summary":{{"text":{text},"coveredThrough":{through},"digest":"{digest}"}},"inputTokens":10,"retainedTokens":5}}"#,
        text = ycoding_schema::stringify_json(&JsonValue::String(summary.as_str().into())),
        digest = ycoding_core::session::context_manifest::payload_digest(&last.data),
    );
    service
        .compaction_end(settlement(
            &running,
            "owner-a",
            parse_manifest(&parse_json(&content).unwrap()).unwrap(),
            1,
        ))
        .await
        .unwrap();
    let first = last.seq + TAIL as i64 + 100;
    store
        .submit(move |tx| {
            for index in 0..8 {
                MessageTable::insert(
                    tx,
                    &Message {
                        data: parse_json(&format!(
                            r#"{{"agent":"build","model":{{"providerID":"openai","id":"gpt"}},"content":[{{"type":"text","text":"{}"}}],"finish":"stop","time":{{"created":1,"completed":2}}}}"#,
                            "later answer ".repeat(400)
                        ))
                        .unwrap(),
                        ..answer(&format!("msg_later_{index}"), first + index)
                    },
                )?;
            }
            SequenceTable::put(
                tx,
                &Sequence {
                    aggregate_id: "ses_one".into(),
                    seq: first + 8,
                    owner_id: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    reclaimed(&store).await;
    service
        .compaction_admit(
            AdmitInput {
                base_context_revision: 1,
                target_max_input_tokens: 4_000,
                ..admission(
                    &session_message::Id::new("msg_later_7").unwrap(),
                    first + 7,
                    session_compaction::Trigger::Manual,
                )
            },
            50,
        )
        .await
        .unwrap();
    let running = service
        .compaction_claim(Target::Session(id()), lease("owner-b", 60, 90))
        .await
        .unwrap()
        .unwrap();
    let reads = store.read_statement(usize::MAX);
    let policy = compaction_policy::resolve(&[]);
    let manifest = compaction::manifest(compaction::Input {
        store: &Service::new(reads.client().clone()),
        job: &running,
        policy: &policy,
        helper_input_tokens: None,
        rank: None,
        token_ratio: 1.0,
        overhead_tokens: 0,
        generate: None,
        live_state: Arc::new(|_| Ok(compaction::LiveState::default())),
    })
    .await
    .unwrap();
    let text = manifest.summary.unwrap().text.to_utf8().unwrap();
    assert!(text.contains("EARLIER-OBJECTIVE"), "{text}");
    reads.usage().tables
}

#[compio::test]
async fn a_second_summary_reads_only_what_came_after_the_first() {
    let short = second_summary_reads(100).await;
    let long = second_summary_reads(5_000).await;
    assert_eq!(short, long);
    assert!(long.values().sum::<usize>() < 200, "{long:?}");
}

fn continuation_state(
    revision: i64,
    generation: i64,
) -> ycoding_core::session::continuation::State {
    ycoding_core::session::continuation::State {
        fingerprint: ycoding_core::session::continuation::Fingerprint {
            session: "ses_one".into(),
            context_revision: revision,
            continuation_generation: generation,
            provider: "openai".into(),
            route_id: "openai-responses".into(),
            model_id: "gpt-test".into(),
            variant: None,
            connection_identity_digest: "a".repeat(64).as_str().into(),
            represented_through_message_id: None,
            represented_message_count: 0,
            prompt_cache_key: "cache".into(),
            instructions_digest: "b".repeat(64).as_str().into(),
            tools_digest: "c".repeat(64).as_str().into(),
            options_digest: "d".repeat(64).as_str().into(),
            volatile_context_digest: "e".repeat(64).as_str().into(),
        },
        response_id: "resp_1".into(),
    }
}

fn has_continuation(store: &ycoding_store::Store) -> bool {
    store
        .snapshot()
        .unwrap()
        .get::<ycoding_store::resources::ContinuationTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"ses_one".into()),
        ]))
        .unwrap()
        .is_some()
}

#[compio::test]
async fn activation_replaces_the_provider_continuation_once_and_a_repeated_reply_keeps_the_next_one()
 {
    let (store, service, job, seq) = running_job().await;
    let authority = service.continuation_authority(&id()).await.unwrap();
    assert!(
        service
            .remember_continuation(
                continuation_state(authority.context_revision, authority.generation),
                11,
            )
            .await
            .unwrap()
    );
    let running = service
        .compaction_claim(Target::Job(job.clone()), lease("owner-a", 20, 30))
        .await
        .unwrap()
        .unwrap();
    let ending = || settlement(&running, "owner-a", manifest("msg_input", seq), 1);
    service.compaction_end(ending()).await.unwrap();
    assert!(!has_continuation(&store));
    let renewed = service.continuation_authority(&id()).await.unwrap();
    assert_eq!(
        (renewed.context_revision, renewed.generation),
        (1, authority.generation + 1)
    );
    assert!(
        !service
            .remember_continuation(
                continuation_state(authority.context_revision, authority.generation),
                41,
            )
            .await
            .unwrap(),
        "an answer that started before the summary must not bring its continuation back"
    );
    assert!(
        service
            .remember_continuation(continuation_state(1, renewed.generation), 42)
            .await
            .unwrap()
    );

    let reopened = Service::new(store.client());
    let builder = |_: ycoding_store::session::Job| -> ManifestFuture<'_> {
        panic!("an activated summary is not built again")
    };
    let clock = ycoding_core::session::runner::WallClock;
    let settled = compaction_execution::run(&reopened, &clock, &job, &builder)
        .await
        .unwrap();
    assert_eq!(settled.status.as_str(), Some("ended"));
    let _ = service.compaction_end(ending()).await;
    assert_eq!(
        reopened.cancel_interrupted_compactions(50).await.unwrap(),
        0
    );
    let kept = reopened.continuation_authority(&id()).await.unwrap();
    assert_eq!(
        (kept.context_revision, kept.generation),
        (1, renewed.generation)
    );
    assert!(has_continuation(&store));
}

#[compio::test]
async fn a_restart_settles_pending_and_running_summaries_without_a_prompt() {
    for claimed in [false, true] {
        let (store, service, job, _) = running_job().await;
        if claimed {
            service
                .compaction_claim(Target::Job(job.clone()), lease("owner-a", 20, i64::MAX))
                .await
                .unwrap()
                .unwrap();
        }
        let restarted = Service::new(store.client());
        assert_eq!(
            restarted.cancel_interrupted_compactions(50).await.unwrap(),
            1
        );
        let settled = restarted.compaction_job(&job).unwrap().unwrap();
        assert_eq!(settled.status.as_str(), Some("failed"));
        assert_eq!(
            settled.error_code.as_ref().and_then(|code| code.as_str()),
            Some("cancelled")
        );
        assert!(settled.lease_owner.is_none());
        assert!(
            restarted
                .compaction_pending(&id())
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            restarted.cancel_interrupted_compactions(51).await.unwrap(),
            0
        );
        assert_eq!(
            event_types(&store)
                .iter()
                .filter(|kind| kind.starts_with("session.compaction.failed"))
                .count(),
            1
        );
    }
}

fn watches_source(store: &ycoding_store::Store) -> bool {
    store
        .snapshot()
        .unwrap()
        .get::<ycoding_store::resources::KvTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&ycoding_store::session::source_key(&"ses_one".into())),
        ]))
        .unwrap()
        .is_some()
}

#[compio::test]
async fn a_summary_that_lost_its_lease_or_its_session_leaves_no_source_marker() {
    for (change, watches) in [("nothing", true), ("lease", false), ("session", false)] {
        let (store, service, job, _) = running_job().await;
        let running = service
            .compaction_claim(Target::Job(job.clone()), lease("owner-a", 20, 30))
            .await
            .unwrap()
            .unwrap();
        match change {
            "lease" => {
                service
                    .compaction_claim(Target::Job(job.clone()), lease("owner-b", 31, 60))
                    .await
                    .unwrap()
                    .unwrap();
            }
            "session" => {
                service.remove(&id()).await.unwrap();
            }
            _ => {}
        }
        let policy = ycoding_core::session::compaction_policy::resolve(&[]);
        let drafted =
            ycoding_core::session::compaction::draft(ycoding_core::session::compaction::Input {
                store: &service,
                job: &running,
                policy: &policy,
                helper_input_tokens: None,
                rank: None,
                token_ratio: 1.0,
                overhead_tokens: 0,
                generate: None,
                live_state: Arc::new(|_| {
                    Ok(ycoding_core::session::compaction::LiveState::default())
                }),
            })
            .await;
        if !watches {
            assert!(
                matches!(drafted, Err(session_compaction::FailureCode::Superseded)),
                "{change}"
            );
        }
        assert_eq!(watches_source(&store), watches, "{change}");
    }
}

fn smaller_manifest(seq: i64) -> Manifest {
    let content = format!(
        r#"{{"schemaVersion":1,"baseContextRevision":0,"coveredThrough":{{"messageID":"msg_input","seq":{seq}}},"protectedState":[],"exclusions":[],"inputTokens":10,"retainedTokens":4}}"#
    );
    parse_manifest(&parse_json(&content).unwrap()).unwrap()
}

fn owner(job: &ycoding_store::session::Job) -> String {
    job.lease_owner
        .as_ref()
        .and_then(|value| value.as_str())
        .unwrap()
        .to_string()
}

async fn running_job() -> (ycoding_store::Store, Service, session_compaction::Id, i64) {
    let (store, service, message, seq) = prepared().await;
    let job = service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Automatic),
            10,
        )
        .await
        .unwrap();
    let job = session_compaction::Id::decode(&JsonValue::String(job.id)).unwrap();
    (store, service, job, seq)
}

fn assert_one_summary(
    store: &ycoding_store::Store,
    job: &ycoding_store::session::Job,
    expected: &Manifest,
) {
    assert_eq!(job.status.as_str(), Some("ended"));
    assert_eq!(
        job.manifest_digest
            .as_ref()
            .and_then(|value| value.as_str()),
        Some(receipt(job, expected).as_str())
    );
    let events = event_types(store);
    let count = |kind: &str| {
        events
            .iter()
            .filter(|event| event.starts_with(kind))
            .count()
    };
    assert_eq!(count("session.compaction.ended"), 1, "{events:?}");
    assert_eq!(count("session.compaction.failed"), 0, "{events:?}");
}

#[compio::test]
async fn a_heartbeat_that_finds_its_own_job_settled_returns_the_settled_job() {
    let (store, service, id, seq) = running_job().await;
    let (beat, heartbeat) = async_channel::unbounded();
    let clock = SteppedClock {
        heartbeat,
        waiting: Arc::new(|| -> Wait { Box::pin(std::future::ready(())) }),
    };
    let builder = |job: ycoding_store::session::Job| -> ManifestFuture<'_> {
        let (service, beat) = (service.clone(), beat.clone());
        Box::pin(async move {
            service
                .compaction_end(settlement(
                    &job,
                    &owner(&job),
                    manifest("msg_input", seq),
                    1,
                ))
                .await
                .unwrap();
            beat.send(()).await.unwrap();
            std::future::pending::<Result<Manifest, session_compaction::FailureCode>>().await
        })
    };
    let job = ycoding_core::exec::timeout(
        std::time::Duration::from_secs(30),
        compaction_execution::run(&service, &clock, &id, &builder),
    )
    .await
    .expect("the run did not finish")
    .expect("a settled job must not fail its own run");
    assert_one_summary(&store, &job, &manifest("msg_input", seq));
}

#[derive(Clone, Copy, Debug)]
enum AfterTakeover {
    Heartbeat,
    Settle,
    Fail,
}

#[compio::test]
async fn a_run_that_lost_its_lease_waits_for_the_new_owner_and_writes_no_second_summary() {
    for next in [
        AfterTakeover::Heartbeat,
        AfterTakeover::Settle,
        AfterTakeover::Fail,
    ] {
        let (store, service, id, seq) = running_job().await;
        let (beat, heartbeat) = async_channel::unbounded();
        let clock = SteppedClock {
            heartbeat,
            waiting: {
                let (service, id) = (service.clone(), id.clone());
                Arc::new(move || -> Wait {
                    let (service, id) = (service.clone(), id.clone());
                    Box::pin(async move {
                        let job = service.compaction_job(&id).unwrap().unwrap();
                        if job.status.as_str() == Some("running") {
                            service
                                .compaction_end(settlement(
                                    &job,
                                    "owner-b",
                                    smaller_manifest(seq),
                                    1,
                                ))
                                .await
                                .unwrap();
                        }
                    })
                })
            },
        };
        let builder = |job: ycoding_store::session::Job| -> ManifestFuture<'_> {
            let (service, id, beat) = (service.clone(), id.clone(), beat.clone());
            Box::pin(async move {
                let expired = job.lease_expires_at.unwrap() + 1;
                service
                    .compaction_claim(Target::Job(id), lease("owner-b", expired, expired * 2))
                    .await
                    .unwrap()
                    .expect("the expired lease is taken over");
                match next {
                    AfterTakeover::Heartbeat => {
                        beat.send(()).await.unwrap();
                        std::future::pending().await
                    }
                    AfterTakeover::Settle => Ok(manifest("msg_input", seq)),
                    AfterTakeover::Fail => Err(session_compaction::FailureCode::ProviderFailed),
                }
            })
        };
        let job = ycoding_core::exec::timeout(
            std::time::Duration::from_secs(30),
            compaction_execution::run(&service, &clock, &id, &builder),
        )
        .await
        .expect("the run did not finish")
        .unwrap_or_else(|error| panic!("{next:?}: a lost lease failed the run: {error}"));
        assert_one_summary(&store, &job, &smaller_manifest(seq));
    }
}

fn job_name(name: &str) -> session_compaction::Id {
    session_compaction::Id::decode(&JsonValue::String(name.into())).unwrap()
}

fn asking(name: &str, message: &session_message::Id, seq: i64) -> AdmitInput {
    AdmitInput {
        id: Some(job_name(name)),
        ..admission(message, seq, session_compaction::Trigger::Manual)
    }
}

async fn supersede(service: &Service, job: &ycoding_store::session::Job, owner: &str, now: i64) {
    service
        .compaction_fail(FailInput {
            id: session_compaction::Id::decode(&JsonValue::String(job.id.clone())).unwrap(),
            owner: Some(owner.into()),
            code: session_compaction::FailureCode::Superseded,
            now,
        })
        .await
        .unwrap();
}

#[compio::test]
async fn every_accepted_request_keeps_its_summary_after_supersession_many_requests_and_a_reopen() {
    let (store, service, message, seq) = prepared().await;
    service
        .compaction_admit(
            admission(&message, seq, session_compaction::Trigger::Automatic),
            10,
        )
        .await
        .unwrap();
    let first = service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 1_000))
        .await
        .unwrap()
        .unwrap();
    for index in 0..64 {
        let joined = service
            .compaction_request(
                asking(&format!("cmp_ask_{index:02}"), &message, seq),
                true,
                30,
            )
            .await
            .unwrap();
        assert_eq!(joined.id, first.id);
    }
    assert!(matches!(
        service
            .compaction_request(asking("cmp_ask_64", &message, seq), true, 31)
            .await,
        Err(CompactionError::Conflict { .. })
    ));
    assert!(
        service
            .compaction_requested(&id(), &job_name("cmp_ask_64"))
            .await
            .unwrap()
            .is_none(),
        "a refused request leaves no receipt"
    );

    supersede(&service, &first, "owner-a", 40).await;
    let second = service
        .compaction_request(asking("cmp_ask_01", &message, seq), true, 50)
        .await
        .unwrap();
    assert_ne!(second.id, first.id);
    say(&service, "msg_changed", 51).await;

    let reopened = Service::new(store.client());
    for name in ["cmp_ask_00", "cmp_ask_01", "cmp_ask_63"] {
        let kept = reopened
            .compaction_request(asking(name, &message, seq), true, 60)
            .await
            .unwrap();
        assert_eq!(kept.id, second.id, "{name}");
    }
    let running = reopened
        .compaction_claim(Target::Session(id()), lease("owner-b", 70, 1_000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(running.id, second.id);
    for index in 64..80 {
        reopened
            .compaction_request(asking(&format!("cmp_ask_{index}"), &message, seq), true, 80)
            .await
            .unwrap();
    }
    reopened
        .compaction_end(settlement(
            &running,
            "owner-b",
            manifest("msg_input", seq),
            1,
        ))
        .await
        .unwrap();
    let admitted = event_types(&store).len();
    for name in ["cmp_ask_00", "cmp_ask_64", "cmp_ask_79"] {
        let settled = reopened
            .compaction_request(asking(name, &message, seq), true, 90)
            .await
            .unwrap();
        assert_eq!(settled.id, second.id, "{name}");
        assert_eq!(settled.status.as_str(), Some("ended"));
    }
    assert_eq!(event_types(&store).len(), admitted);
    assert!(
        reopened
            .compaction_requested(
                &session::Id::new("ses_other").unwrap(),
                &job_name("cmp_ask_00")
            )
            .await
            .unwrap()
            .is_none(),
        "a request belongs to its own Session"
    );
}

#[compio::test]
async fn deleting_a_session_removes_its_running_summary_without_reading_the_other_ones() {
    use ycoding_store::session::{Job, JobTable, SessionTable};
    let (store, service, _, _) = running_job().await;
    let own = service
        .compaction_claim(Target::Session(id()), lease("owner-a", 20, 1_000))
        .await
        .unwrap()
        .unwrap();
    let template = own.clone();
    store
        .submit(move |tx| {
            let session = tx
                .get::<SessionTable>(&ycoding_store::tuple_key(&[
                    ycoding_store::KeyPart::String(&"ses_one".into()),
                ]))?
                .unwrap();
            let mut revision = tx
                .get::<RevisionTable>(&ycoding_store::tuple_key(&[
                    ycoding_store::KeyPart::String(&"ses_one".into()),
                    ycoding_store::KeyPart::I64(0),
                ]))?
                .unwrap();
            for index in 0..300 {
                let name = format!("ses_busy_{index:03}");
                let mut other = session.clone();
                other.id = name.as_str().into();
                SessionTable::insert(tx, &other)?;
                revision.session_id = name.as_str().into();
                RevisionTable::insert(tx, &revision)?;
                JobTable::insert(
                    tx,
                    &Job {
                        id: format!("cmp_busy_{index:03}").as_str().into(),
                        session_id: name.as_str().into(),
                        lease_expires_at: Some(10 + index),
                        ..template.clone()
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .await
        .unwrap();
    let measured = store.read_statement(usize::MAX);
    let service = Service::new(measured.client().clone());
    let before = measured.usage().rows;
    service.remove(&id()).await.unwrap();
    let read = measured.usage().rows - before;
    assert!(read < 300, "the deletion read {read} rows");
    let snapshot = store.snapshot().unwrap();
    let jobs = snapshot
        .scan::<JobTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            1_000,
        )
        .unwrap();
    assert_eq!(jobs.len(), 300);
    assert!(jobs.iter().all(|job| job.id != own.id));
}
