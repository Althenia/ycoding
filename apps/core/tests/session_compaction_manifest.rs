use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use ycoding_core::session::{
    compaction::{self, Input, LiveState},
    compaction_execution,
    compaction_job::{AdmitInput, Lease, Target},
    compaction_policy::{Info, resolve},
    compaction_summary::{Generate, SUMMARY_TEMPLATE, bounded_text},
    context_manifest::{Manifest, ProtectedStateEntry, ProtectedStateSource},
    context_pressure::estimate,
    runner::Clock,
    store::Service,
    summary_toon::{self, Memory, ParseOptions},
};
use ycoding_schema::{
    JsonValue, parse_json, schema::NonNegativeInt, session, session_compaction, session_message,
};
use ycoding_store::session::{
    ContextState, ContextStateTable, Job, ManifestTable, Message, MessageTable, Revision,
    RevisionTable,
};

#[path = "session_support/mod.rs"]
mod support;

struct StillClock;

impl Clock for StillClock {
    fn now(&self) -> i64 {
        10
    }
    fn sleep(&self, milliseconds: u64) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            if milliseconds >= 10_000 {
                std::future::pending::<()>().await;
            }
            ycoding_core::exec::yield_now().await;
        })
    }
}

fn prepared(texts: &[String]) -> (ycoding_store::Store, Service) {
    let store = support::store();
    let rows = texts.to_vec();
    store
        .submit(move |tx| {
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
            )?;
            for (index, text) in rows.iter().enumerate() {
                let seq = index as i64 + 1;
                let last = index + 1 == rows.len();
                let (kind, data) = if last {
                    (
                        "user",
                        format!(
                            r#"{{"text":{},"time":{{"created":{seq},"consumed":{seq}}}}}"#,
                            ycoding_schema::stringify_json(&JsonValue::String(text.as_str().into()))
                        ),
                    )
                } else {
                    (
                        "assistant",
                        format!(
                            r#"{{"agent":"build","model":{{"providerID":"test","id":"manifest-model"}},"content":[{{"type":"text","text":{}}}],"finish":"stop","time":{{"created":{seq},"completed":{seq}}}}}"#,
                            ycoding_schema::stringify_json(&JsonValue::String(text.as_str().into()))
                        ),
                    )
                };
                MessageTable::insert(
                    tx,
                    &Message {
                        id: format!("msg_{seq:02}").as_str().into(),
                        session_id: "ses_one".into(),
                        type_: kind.into(),
                        seq,
                        time_created: seq,
                        time_updated: seq,
                        data: parse_json(&data).unwrap(),
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let service = Service::new(store.client());
    (store, service)
}

async fn waiting(
    service: &Service,
    count: usize,
    trigger: session_compaction::Trigger,
    target: i64,
) -> Job {
    service
        .compaction_admit(
            AdmitInput {
                id: None,
                session: session::Id::new("ses_one").unwrap(),
                trigger,
                requested_through_message: session_message::Id::new(format!("msg_{count:02}"))
                    .unwrap(),
                requested_through_seq: count as i64,
                base_context_revision: 0,
                target_max_input_tokens: target,
                config_digest: "c".repeat(64),
                pressure: None,
            },
            5,
        )
        .await
        .unwrap()
}

async fn admit(
    service: &Service,
    count: usize,
    trigger: session_compaction::Trigger,
    target: i64,
) -> Job {
    let admitted = waiting(service, count, trigger, target).await;
    service
        .compaction_claim(
            Target::Job(compaction_execution::job_id(&admitted.id).unwrap()),
            Lease {
                owner: "owner-a".into(),
                now: 6,
                expires_at: 1_000,
            },
        )
        .await
        .unwrap()
        .unwrap()
}

fn policy(keep_recent: i64, passes: i64) -> ycoding_core::session::compaction_policy::Resolved {
    resolve(&[Info {
        keep_recent_messages: Some(keep_recent),
        max_internal_passes: Some(passes),
        ..Info::default()
    }])
}

struct Recorder {
    prompts: Mutex<Vec<String>>,
    calls: AtomicUsize,
}

fn recorder() -> Arc<Recorder> {
    Arc::new(Recorder {
        prompts: Mutex::new(Vec::new()),
        calls: AtomicUsize::new(0),
    })
}

fn through(prompt: &str) -> i64 {
    let marker = "up to and including ";
    let start = prompt.find(marker).unwrap() + marker.len();
    prompt[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap()
}

fn memory(through: i64) -> Memory {
    Memory {
        through_sequence: through,
        objective: "Model-authored checkpoint".into(),
        in_progress: vec![],
        pending: vec![],
        blocked: vec![],
        decision: vec![],
        skill: vec![],
        requirements: vec![],
        acceptance_criteria: vec![],
        current_state: "Model-authored state".into(),
        facts: vec![],
        preferences: vec![],
        constraints: vec![],
        completed: vec![],
        unresolved: vec![],
        important_identifiers: vec![],
        continuation: "Continue".into(),
    }
}

fn no_live_state() -> compaction::LoadLiveState {
    Arc::new(|_: &session::Id| Ok(LiveState::default()))
}

async fn build(
    store: &Service,
    job: &Job,
    policy: &ycoding_core::session::compaction_policy::Resolved,
    recorder: &Arc<Recorder>,
    respond: Option<&(dyn Fn(usize, i64) -> Option<String> + Sync)>,
) -> Result<Manifest, session_compaction::FailureCode> {
    build_with(store, job, policy, recorder, respond, no_live_state()).await
}

async fn build_with(
    store: &Service,
    job: &Job,
    policy: &ycoding_core::session::compaction_policy::Resolved,
    recorder: &Arc<Recorder>,
    respond: Option<&(dyn Fn(usize, i64) -> Option<String> + Sync)>,
    live_state: compaction::LoadLiveState,
) -> Result<Manifest, session_compaction::FailureCode> {
    let record = recorder.clone();
    let generate =
        move |prompt: String, _| -> Pin<Box<dyn Future<Output = Option<String>> + Send + '_>> {
            let call = record.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let through = through(&prompt);
            record.prompts.lock().unwrap().push(prompt);
            Box::pin(async move { respond.and_then(|respond| respond(call, through)) })
        };
    let generate: Generate<'_> = &generate;
    compaction::manifest(Input {
        store,
        job,
        policy,
        helper_input_tokens: respond.and(job.target_max_input_tokens),
        rank: None,
        token_ratio: 1.0,
        overhead_tokens: 0,
        generate: respond.map(|_| generate),
        live_state,
    })
    .await
}

fn summary_text(manifest: &Manifest) -> String {
    manifest
        .summary
        .as_ref()
        .expect("a rolling summary")
        .text
        .to_utf8()
        .unwrap()
}

fn assert_strict_summary(manifest: &Manifest, through: i64) {
    let parsed = summary_toon::parse(
        &summary_text(manifest),
        &ParseOptions {
            through_sequence: through,
        },
    )
    .expect("canonical TOON checkpoint");
    assert_eq!(summary_toon::encode(&parsed), summary_text(manifest));
    assert!(manifest.retained_tokens < manifest.input_tokens);
}

fn long(label: &str, count: usize) -> Vec<String> {
    (0..count)
        .map(|index| format!("unique {label} material {index} ").repeat(120))
        .chain(["Compaction boundary".to_string()])
        .collect()
}

#[compio::test]
async fn helper_requests_are_bounded_toon_batches_authored_by_the_template_system_prompt() {
    let texts = long("checkpoint", 6);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let recorder = recorder();
    let respond = |_: usize, through: i64| Some(summary_toon::encode(&memory(through)));
    let manifest = build(&service, &job, &policy(1, 8), &recorder, Some(&respond))
        .await
        .unwrap();
    let prompts = recorder.prompts.lock().unwrap().clone();
    assert!(prompts.len() > 1);
    assert_eq!(
        prompts
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        prompts.len()
    );
    assert!(prompts.iter().all(|prompt| {
        !prompt.contains("Output exactly one TOON document")
            && estimate(&format!("{SUMMARY_TEMPLATE}\n\n{prompt}")) <= 4_096
    }));
    assert_eq!(manifest.covered_through.seq.get(), texts.len() as i64);
    assert!(manifest.exclusions.is_empty());
    assert_strict_summary(&manifest, texts.len() as i64 - 1);
    assert!(summary_text(&manifest).contains("Model-authored checkpoint"));
}

#[compio::test]
async fn malformed_helper_output_falls_back_to_one_request_and_a_local_canonical_checkpoint() {
    let texts = long("malformed fallback", 1);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        100_000,
    )
    .await;
    let recorder = recorder();
    let respond = |_: usize, _: i64| Some(r#"{"schemaVersion":1}"#.to_string());
    let manifest = build(&service, &job, &policy(0, 2), &recorder, Some(&respond))
        .await
        .unwrap();
    assert_eq!(recorder.calls.load(Ordering::SeqCst), 1);
    assert_strict_summary(&manifest, 2);
}

#[compio::test]
async fn a_helper_provider_failure_stops_later_batches_and_completes_from_the_local_checkpoint() {
    let texts = long("provider fallback", 6);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let recorder = recorder();
    let respond = |_: usize, _: i64| None;
    let manifest = build(&service, &job, &policy(1, 8), &recorder, Some(&respond))
        .await
        .unwrap();
    assert_eq!(recorder.calls.load(Ordering::SeqCst), 1);
    assert_strict_summary(&manifest, texts.len() as i64 - 1);
}

#[compio::test]
async fn invalid_later_batch_keeps_accepted_memory_and_stops_provider_calls() {
    let texts = long("invalid later batch", 10);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let recorder = recorder();
    let respond = |call: usize, through: i64| {
        Some(if call == 1 {
            summary_toon::encode(&Memory {
                requirements: vec!["Carry the accepted checkpoint forward".into()],
                ..memory(through)
            })
        } else {
            summary_toon::encode(&memory(through - 1))
        })
    };
    let manifest = build(&service, &job, &policy(0, 8), &recorder, Some(&respond))
        .await
        .unwrap();
    assert_eq!(recorder.calls.load(Ordering::SeqCst), 2);
    assert_strict_summary(&manifest, texts.len() as i64);
    assert!(summary_text(&manifest).contains("Carry the accepted checkpoint forward"));
}

#[compio::test]
async fn without_a_helper_model_no_provider_request_is_made_and_the_checkpoint_still_reduces() {
    let texts = long("local checkpoint", 2);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        2_048,
    )
    .await;
    let recorder = recorder();
    let manifest = build(&service, &job, &policy(1, 8), &recorder, None)
        .await
        .unwrap();
    assert_eq!(recorder.calls.load(Ordering::SeqCst), 0);
    assert_strict_summary(&manifest, 2);
}

#[compio::test]
async fn later_helper_batches_merge_without_erasing_earlier_memory() {
    let texts = (0..10)
        .map(|index| format!("ordinary batch material {index} {}", "detail ".repeat(400)))
        .chain(["Compaction boundary".to_string()])
        .collect::<Vec<_>>();
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let recorder = recorder();
    let respond = |call: usize, through: i64| {
        Some(summary_toon::encode(&if call == 1 {
            Memory {
                objective: "Preserve BATCH-OBJECTIVE-1".into(),
                requirements: vec!["Keep BATCH-REQUIREMENT-1".into()],
                ..memory(through)
            }
        } else {
            Memory {
                objective: "Later helper output omitted the earlier memory".into(),
                ..memory(through)
            }
        }))
    };
    let manifest = build(&service, &job, &policy(0, 8), &recorder, Some(&respond))
        .await
        .unwrap();
    assert!(recorder.calls.load(Ordering::SeqCst) > 1);
    assert!(summary_text(&manifest).contains("BATCH-OBJECTIVE-1"));
    assert!(summary_text(&manifest).contains("BATCH-REQUIREMENT-1"));
}

#[compio::test]
async fn an_exhausted_internal_pass_limit_keeps_the_accumulated_helper_memory() {
    let texts = (0..10)
        .map(|index| format!("pass exhaustion material {index} {}", "detail ".repeat(400)))
        .chain(["Compaction boundary".to_string()])
        .collect::<Vec<_>>();
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let recorder = recorder();
    let respond = |_: usize, through: i64| {
        Some(summary_toon::encode(&Memory {
            objective: "Preserve PASS-OBJECTIVE-1".into(),
            pending: vec!["Continue PASS-PENDING-1 after local batches".into()],
            ..memory(through)
        }))
    };
    let manifest = build(&service, &job, &policy(0, 1), &recorder, Some(&respond))
        .await
        .unwrap();
    assert_eq!(recorder.calls.load(Ordering::SeqCst), 1);
    assert!(summary_text(&manifest).contains("PASS-OBJECTIVE-1"));
    assert!(summary_text(&manifest).contains("PASS-PENDING-1"));
}

#[compio::test]
async fn a_target_too_small_for_any_batch_still_activates_a_reducing_checkpoint() {
    let texts = vec![
        format!("irreducible target source {}", "material ".repeat(600)),
        "Compaction boundary".to_string(),
    ];
    let (_store, service) = prepared(&texts);
    let job = admit(&service, 1, session_compaction::Trigger::Automatic, 1).await;
    let recorder = recorder();
    let manifest = build(&service, &job, &policy(0, 8), &recorder, None)
        .await
        .unwrap();
    assert!(manifest.retained_tokens < manifest.input_tokens);
}

#[compio::test]
async fn live_state_is_loaded_once_after_generation_and_retained_and_protected_in_the_manifest() {
    let texts = long("live state", 2);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        100_000,
    )
    .await;
    let recorder = recorder();
    let respond = |_: usize, through: i64| Some(summary_toon::encode(&memory(through)));
    let loads = Arc::new(AtomicUsize::new(0));
    let entry = ProtectedStateEntry {
        source: ProtectedStateSource::Todos,
        revision: NonNegativeInt::new(3).unwrap(),
        digest: "a".repeat(64).as_str().into(),
    };
    let live: compaction::LoadLiveState = {
        let loads = loads.clone();
        let entry = entry.clone();
        Arc::new(move |_: &session::Id| {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok(LiveState {
                required_texts: vec![
                    "Authoritative current Session state (JSON): {\"todos\":[\"LIVE-TODO-1\"]}"
                        .into(),
                ],
                protected_state: vec![entry.clone()],
            })
        })
    };
    let manifest = build_with(
        &service,
        &job,
        &policy(0, 8),
        &recorder,
        Some(&respond),
        live,
    )
    .await
    .unwrap();
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    assert_eq!(recorder.calls.load(Ordering::SeqCst), 1);
    assert!(summary_text(&manifest).contains("LIVE-TODO-1"));
    assert_eq!(manifest.protected_state, vec![entry]);
}

#[compio::test]
async fn a_failed_live_state_load_fails_the_manifest_with_its_code() {
    let texts = long("live state failure", 2);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        100_000,
    )
    .await;
    let recorder = recorder();
    let live: compaction::LoadLiveState =
        Arc::new(|_: &session::Id| Err(session_compaction::FailureCode::MigrationFailed));
    let failure = build_with(&service, &job, &policy(0, 8), &recorder, None, live)
        .await
        .unwrap_err();
    assert_eq!(failure, session_compaction::FailureCode::MigrationFailed);
}

#[compio::test]
async fn a_boundary_that_is_not_canonical_history_is_unresolved() {
    let texts = long("missing boundary", 2);
    let (_store, service) = prepared(&texts);
    let mut job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    job.requested_through_message_id = "msg_missing".into();
    let recorder = recorder();
    assert_eq!(
        build(&service, &job, &policy(1, 8), &recorder, None)
            .await
            .unwrap_err(),
        session_compaction::FailureCode::ContextLimitUnresolved
    );
}

fn run_with<'a>(
    service: &'a Service,
    id: &'a session_compaction::Id,
    builder: compaction_execution::Builder<'a>,
) -> impl Future<Output = Result<Job, ycoding_core::session::compaction_job::CompactionError>> + 'a
{
    compaction_execution::run(service, &StillClock, id, builder)
}

fn job_id(job: &Job) -> session_compaction::Id {
    <session_compaction::Id as ycoding_schema::DomainDecode>::decode(&JsonValue::String(
        job.id.clone(),
    ))
    .unwrap()
}

#[compio::test]
async fn running_a_job_stores_the_manifest_and_activates_the_checkpoint_in_one_settlement() {
    let texts = long("activation", 3);
    let (store, service) = prepared(&texts);
    let job = waiting(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let id = job_id(&job);
    let recorder = recorder();
    let policy = policy(0, 8);
    let builder = |job: Job| -> compaction_execution::ManifestFuture<'_> {
        let service = &service;
        let policy = &policy;
        let recorder = &recorder;
        Box::pin(async move { build(service, &job, policy, recorder, None).await })
    };
    let ended = run_with(&service, &id, &builder).await.unwrap();
    assert_eq!(ended.status.as_str(), Some("ended"));
    let state = store
        .snapshot()
        .unwrap()
        .get::<ContextStateTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"ses_one".into()),
        ]))
        .unwrap()
        .unwrap();
    assert_eq!(state.revision, 1);
    assert_eq!(state.covered_through_seq, Some(texts.len() as i64));
    let history = service
        .model_history(&session::Id::new("ses_one").unwrap())
        .unwrap();
    let first = &history[0];
    let session_message::Info::Synthetic(checkpoint) = &first.message else {
        panic!("the active checkpoint replaces the covered history")
    };
    assert!(
        checkpoint
            .id
            .as_lossless()
            .to_utf8()
            .unwrap()
            .starts_with("msg_compaction_")
    );
    assert!(
        checkpoint
            .text
            .to_utf8()
            .unwrap()
            .contains("<conversation-checkpoint>")
    );
}

#[compio::test]
async fn a_timed_out_helper_releases_the_running_job_with_a_local_checkpoint() {
    let texts = long("timed out helper", 6);
    let (_store, service) = prepared(&texts);
    let job = waiting(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let id = job_id(&job);
    let mut policy = policy(1, 8);
    policy.timeout_seconds = 1;
    let calls = AtomicUsize::new(0);
    let generate = |prompt: String, _| -> Pin<Box<dyn Future<Output = Option<String>> + Send>> {
        assert_eq!(
            service
                .compaction_job(&id)
                .unwrap()
                .unwrap()
                .status
                .as_str(),
            Some("running")
        );
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let through = through(&prompt);
            return Box::pin(async move {
                Some(summary_toon::encode(&Memory {
                    requirements: vec!["Keep accepted evidence on timeout".into()],
                    ..memory(through)
                }))
            });
        }
        Box::pin(std::future::pending())
    };
    let builder = |job: Job| -> compaction_execution::ManifestFuture<'_> {
        let service = &service;
        let policy = &policy;
        let generate = &generate;
        Box::pin(async move {
            compaction::manifest(Input {
                store: service,
                job: &job,
                policy,
                helper_input_tokens: Some(4_096),
                rank: None,
                token_ratio: 1.0,
                overhead_tokens: 0,
                generate: Some(generate),
                live_state: no_live_state(),
            })
            .await
        })
    };
    let ended = ycoding_core::exec::timeout(
        std::time::Duration::from_secs(20),
        run_with(&service, &id, &builder),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(ended.status.as_str(), Some("ended"));
    assert!(ended.manifest_digest.is_some());
    let history = service
        .model_history(&session::Id::new("ses_one").unwrap())
        .unwrap();
    let Some(session_message::Info::Synthetic(checkpoint)) =
        history.first().map(|entry| &entry.message)
    else {
        panic!("expected the activated checkpoint");
    };
    assert!(
        checkpoint
            .text
            .to_utf8()
            .unwrap()
            .contains("Keep accepted evidence on timeout")
    );
    assert!(
        service
            .compaction_pending(&session::Id::new("ses_one").unwrap())
            .await
            .unwrap()
            .is_empty()
    );
}

#[compio::test]
async fn a_protected_state_change_is_retried_once_per_attempt_and_other_failures_fail_the_job() {
    let texts = long("retry", 3);
    let (_store, service) = prepared(&texts);
    let job = waiting(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let id = job_id(&job);
    let recorder = recorder();
    let policy = policy(0, 8);
    let attempts = AtomicUsize::new(0);
    let builder = |job: Job| -> compaction_execution::ManifestFuture<'_> {
        let service = &service;
        let policy = &policy;
        let recorder = &recorder;
        let attempts = &attempts;
        Box::pin(async move {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(session_compaction::FailureCode::ProtectedStateChanged);
            }
            build(service, &job, policy, recorder, None).await
        })
    };
    let ended = run_with(&service, &id, &builder).await.unwrap();
    assert_eq!(ended.status.as_str(), Some("ended"));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    let (_store, service) = prepared(&texts);
    let job = waiting(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let id = job_id(&job);
    let always = AtomicUsize::new(0);
    let builder = |_: Job| -> compaction_execution::ManifestFuture<'_> {
        let always = &always;
        Box::pin(async move {
            always.fetch_add(1, Ordering::SeqCst);
            Err(session_compaction::FailureCode::ProtectedStateChanged)
        })
    };
    let failed = run_with(&service, &id, &builder).await.unwrap();
    assert_eq!(always.load(Ordering::SeqCst), 8);
    assert_eq!(failed.status.as_str(), Some("failed"));
    assert_eq!(
        failed.error_code.as_ref().and_then(|code| code.as_str()),
        Some("protected_state_changed")
    );

    let (_store, service) = prepared(&texts);
    let job = waiting(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let id = job_id(&job);
    let builder = |_: Job| -> compaction_execution::ManifestFuture<'_> {
        Box::pin(async { Err(session_compaction::FailureCode::ContextLimitUnresolved) })
    };
    let failed = run_with(&service, &id, &builder).await.unwrap();
    assert_eq!(
        failed.error_code.as_ref().and_then(|code| code.as_str()),
        Some("context_limit_unresolved")
    );
    assert_eq!(NonNegativeInt::new(0).unwrap().get(), 0);
}

#[compio::test]
async fn advisory_compaction_with_default_keep_recent_messages_compacts_when_fewer_than_20_large_messages_exceed_target()
 {
    let texts = long("oversized", 7);
    let (store, service) = prepared(&texts);
    let job = waiting(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let id = job_id(&job);
    let recorder = recorder();
    let policy = resolve(&[]);
    assert_eq!(policy.keep_recent_messages, 20);
    let builder = |job: Job| -> compaction_execution::ManifestFuture<'_> {
        let service = &service;
        let policy = &policy;
        let recorder = &recorder;
        Box::pin(async move { build(service, &job, policy, recorder, None).await })
    };
    let ended = run_with(&service, &id, &builder).await.unwrap();
    assert_eq!(ended.status.as_str(), Some("ended"));
    let snapshot = store.snapshot().unwrap();
    let digest = &snapshot
        .get::<ContextStateTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(&"ses_one".into()),
        ]))
        .unwrap()
        .unwrap()
        .manifest_digest
        .unwrap();
    let stored = snapshot
        .get::<ManifestTable>(&ycoding_store::tuple_key(&[
            ycoding_store::KeyPart::String(digest),
        ]))
        .unwrap()
        .unwrap();
    assert!(stored.retained_tokens < stored.input_tokens);
    let history = service
        .model_history(&session::Id::new("ses_one").unwrap())
        .unwrap();
    assert!(history.len() >= 2);
    let session_message::Info::Synthetic(checkpoint) = &history[0].message else {
        panic!("the active checkpoint replaces the covered history")
    };
    assert!(
        checkpoint
            .text
            .to_utf8()
            .unwrap()
            .contains("<conversation-checkpoint>")
    );
    assert!(history[1..].iter().any(|entry| entry.seq > history[0].seq));
}

#[compio::test]
async fn compaction_summary_stays_within_max_manifest_bytes_across_many_messages() {
    let texts = (0..59)
        .map(|index| {
            format!(
                "Step {index} reviewed handler_{index}, parser_{index}, store_{index}, worker_{index}, and transport_{index}. {}",
                format!("Payload chunk {index} ").repeat(40)
            )
        })
        .chain(["Compaction boundary".to_string()])
        .collect::<Vec<_>>();
    assert_eq!(texts.len(), 60);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let recorder = recorder();
    let mut policy = policy(0, 8);
    policy.max_manifest_bytes = 4_096;
    let manifest = build(&service, &job, &policy, &recorder, None)
        .await
        .unwrap();
    assert!(summary_text(&manifest).len() <= 4_096);
    assert!(manifest.retained_tokens < manifest.input_tokens);
}

#[compio::test]
async fn a_thousand_rows_with_a_multi_megabyte_payload_build_promptly_within_the_byte_budget() {
    let mut texts = (0..1_200)
        .map(|index| format!("Row {index} touched handler_{index} and store_{index}."))
        .collect::<Vec<_>>();
    texts[600] = format!(
        "Large attachment data:image/png;base64,{}! tail marker {}",
        "QUJD".repeat(1_000_000),
        "filler sentence. ".repeat(200_000)
    );
    texts.push("Compaction boundary".into());
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_000_000,
    )
    .await;
    let recorder = recorder();
    let mut policy = policy(0, 8);
    policy.max_manifest_bytes = 16_384;
    let manifest = ycoding_core::exec::timeout(
        std::time::Duration::from_secs(60),
        build(&service, &job, &policy, &recorder, None),
    )
    .await
    .expect("manifest building did not finish within 60 seconds")
    .unwrap();
    assert!(summary_text(&manifest).len() <= 16_384);
    assert!(manifest.retained_tokens < manifest.input_tokens);
    assert_eq!(recorder.calls.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn a_zero_manifest_byte_budget_means_unbounded_for_every_checkpoint_stage() {
    let texts = long("unbounded", 3);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let recorder = recorder();
    let mut policy = policy(0, 8);
    policy.max_manifest_bytes = 0;
    let manifest = build(&service, &job, &policy, &recorder, None)
        .await
        .unwrap();
    assert_strict_summary(&manifest, texts.len() as i64);
    assert!(manifest.retained_tokens < manifest.input_tokens);
}

#[test]
fn bounded_text_truncates_multibyte_text_on_character_boundaries_in_one_linear_pass() {
    let truncated = bounded_text(&"é".repeat(10_000), 100);
    assert_eq!(truncated.chars().count(), 100);
    assert!(truncated.starts_with('é') && truncated.ends_with('é'));
    assert_eq!(truncated.matches('…').count(), 1);

    assert_eq!(bounded_text("日本語のテキスト", 3), "日本語");
    assert_eq!(bounded_text("  a\0b  ", 16), "ab");
    assert_eq!(bounded_text("abcdef", 0), "");
    assert_eq!(bounded_text("   ", 16), "");
}

#[test]
fn bounded_text_omits_base64_data_urls_without_scanning_quadratically() {
    let payload = format!(
        "before data:image/png;base64,{}! after",
        "A".repeat(5_000_000)
    );
    assert_eq!(bounded_text(&payload, 64), "before [binary omitted]! after");
    assert_eq!(
        bounded_text("DATA:image/png;BASE64,QUJD", 64),
        "[binary omitted]"
    );
    let plain = "data:text/plain;base32,abc data:;base64,AAAA";
    assert_eq!(bounded_text(plain, 128), plain);
    let adversarial = "data:".repeat(200_000);
    assert_eq!(bounded_text(&adversarial, 32).chars().count(), 32);
}

#[compio::test]
async fn compaction_scales_metrics_and_tail_budget_by_provider_token_ratio_and_overhead() {
    let texts = (0..12)
        .map(|index| format!("message {index:02} {}", "x".repeat(4000)))
        .collect::<Vec<_>>();
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        350_000,
    )
    .await;
    let policy = policy(10, 8);
    let baseline = compaction::manifest(Input {
        store: &service,
        job: &job,
        policy: &policy,
        helper_input_tokens: None,
        rank: None,
        token_ratio: 1.0,
        overhead_tokens: 0,
        generate: None,
        live_state: no_live_state(),
    })
    .await
    .unwrap();
    let overhead_tokens = 15_000;
    let token_ratio = 2.2;
    let scaled = compaction::manifest(Input {
        store: &service,
        job: &job,
        policy: &policy,
        helper_input_tokens: None,
        rank: None,
        token_ratio,
        overhead_tokens,
        generate: None,
        live_state: no_live_state(),
    })
    .await
    .unwrap();
    assert_eq!(
        scaled.input_tokens,
        ycoding_core::session::context_pressure::scale_tokens(
            baseline.input_tokens + overhead_tokens,
            token_ratio,
        )
    );
    assert!(scaled.retained_tokens < scaled.input_tokens);
    assert!(scaled.retained_tokens > baseline.retained_tokens);
}

#[compio::test]
async fn compaction_keeps_only_newest_team_view_in_retained_tail_and_preserves_stored_rows() {
    let store = support::store();
    store
        .submit(move |tx| {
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
            )?;
            let rows = [
                ("msg_01", "user", 1_i64, r#"{"text":"start task","time":{"created":1,"consumed":1}}"#.to_string()),
                ("msg_02", "assistant", 2_i64, format!(r#"{{"agent":"build","model":{{"providerID":"test","id":"m"}},"content":[{{"type":"text","text":"{}"}}],"finish":"stop","time":{{"created":2,"completed":2}}}}"#, "a".repeat(2000))),
                ("msg_03", "synthetic", 3_i64, format!(r#"{{"metadata":{{"contextSource":"team-view"}},"text":"tv old {}","description":"TeamView update","time":{{"created":3}}}}"#, "b".repeat(4000))),
                ("msg_04", "synthetic", 4_i64, format!(r#"{{"metadata":{{"contextSource":"team-view"}},"text":"tv mid {}","description":"TeamView update","time":{{"created":4}}}}"#, "c".repeat(4000))),
                ("msg_05", "synthetic", 5_i64, format!(r#"{{"metadata":{{"contextSource":"team-view"}},"text":"tv new {}","description":"TeamView update","time":{{"created":5}}}}"#, "d".repeat(4000))),
                ("msg_06", "user", 6_i64, r#"{"text":"keep this user prompt","time":{"created":6,"consumed":6}}"#.to_string()),
            ];
            for (id, kind, seq, data) in rows {
                MessageTable::insert(
                    tx,
                    &Message {
                        id: id.into(),
                        session_id: "ses_one".into(),
                        type_: kind.into(),
                        seq,
                        time_created: seq,
                        time_updated: seq,
                        data: parse_json(&data).unwrap(),
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let service = Service::new(store.client());
    let job = admit(&service, 6, session_compaction::Trigger::Automatic, 50_000).await;
    let policy = policy(6, 8);
    let manifest = compaction::manifest(Input {
        store: &service,
        job: &job,
        policy: &policy,
        helper_input_tokens: None,
        rank: None,
        token_ratio: 1.0,
        overhead_tokens: 0,
        generate: None,
        live_state: no_live_state(),
    })
    .await
    .unwrap();
    assert!(manifest.retained_tokens < manifest.input_tokens);
    use ycoding_schema::DomainEncode;
    let manifest_digest =
        ycoding_core::session::context_manifest::payload_digest(&manifest.encode());
    let blob = ycoding_store::session::Manifest {
        digest: manifest_digest.as_str().into(),
        schema_version: 1,
        content: ycoding_store::session::Document::new(manifest.encode()).unwrap(),
        input_tokens: manifest.input_tokens,
        retained_tokens: manifest.retained_tokens,
        time_created: 10,
    };
    let revision_digest = manifest_digest.clone();
    store
        .submit(move |tx| {
            ycoding_store::session::ManifestTable::insert(tx, &blob)?;
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: "ses_one".into(),
                    revision: 1,
                    parent_revision: Some(0),
                    manifest_digest: Some(revision_digest.as_str().into()),
                    covered_through_message_id: Some("msg_06".into()),
                    covered_through_seq: Some(6),
                    activation_event_id: Some("evt_act".into()),
                    activation_sequence: Some(10),
                    time_created: 10,
                },
            )?;
            ContextStateTable::put(
                tx,
                &ContextState {
                    session_id: "ses_one".into(),
                    status: "active".into(),
                    revision: 1,
                    manifest_digest: Some(manifest_digest.as_str().into()),
                    covered_through_message_id: Some("msg_06".into()),
                    covered_through_seq: Some(6),
                    activated_event_id: Some("evt_act".into()),
                    time_activated: Some(10),
                    error_code: None,
                },
            )?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let visible = ycoding_core::session::model_history::select(
        &store.client().snapshot().unwrap(),
        &session::Id::new("ses_one").unwrap(),
    )
    .unwrap();
    let tv_ids = visible
        .iter()
        .filter(|entry| {
            matches!(&entry.message, session_message::Info::Synthetic(s) if s.description.as_ref().and_then(|d| d.as_str()) == Some("TeamView update"))
        })
        .map(|entry| entry.message.id().as_lossless().to_utf8().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(tv_ids, vec!["msg_05".to_string()]);
    assert!(
        visible
            .iter()
            .any(|entry| entry.message.id().as_lossless().as_str() == Some("msg_06"))
    );
    for stored_id in ["msg_03", "msg_04", "msg_05", "msg_06"] {
        assert!(
            store
                .client()
                .snapshot()
                .unwrap()
                .get::<MessageTable>(&ycoding_store::tuple_key(&[
                    ycoding_store::KeyPart::String(&stored_id.into(),)
                ]))
                .unwrap()
                .is_some()
        );
    }
}

#[compio::test]
async fn compaction_ratio_2_2_on_500k_stays_under_200k_and_avoids_immediate_recompact() {
    let texts = (0..16)
        .map(|index| format!("turn {index:02} {}", "z".repeat(4000)))
        .collect::<Vec<_>>();
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        350_000,
    )
    .await;
    let policy = policy(10, 8);
    let token_ratio = 2.2;
    let overhead_tokens = 15_000;
    let manifest = compaction::manifest(Input {
        store: &service,
        job: &job,
        policy: &policy,
        helper_input_tokens: None,
        rank: None,
        token_ratio,
        overhead_tokens,
        generate: None,
        live_state: no_live_state(),
    })
    .await
    .unwrap();
    assert!(
        manifest.retained_tokens < 200_000,
        "retained_tokens {} must stay under 200,000",
        manifest.retained_tokens
    );
    let next_small_step = manifest.retained_tokens + 2_000;
    let capabilities = ycoding_core::session::context_pressure::Capabilities {
        context_window_tokens: 500_000,
        max_output_tokens: 32_000,
        context_safety_margin_tokens: 0,
    };
    assert!(
        !ycoding_core::session::context_pressure::compaction_due(
            ycoding_core::session::context_pressure::hard_input_cap_tokens(&capabilities),
            next_small_step
        ),
        "small step after compaction ({next_small_step} tokens) must not re-admit compaction"
    );
}

#[compio::test]
async fn model_history_deduplicates_retained_tail_team_views_preserves_appends_and_survives_reload()
{
    let dir = std::env::temp_dir().join(format!(
        "ycoding_part_a_reload_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let db_path = dir.join("store.redb");
    std::fs::create_dir_all(&dir).unwrap();
    let store = ycoding_store::Store::initialize(
        &db_path,
        ycoding_store::Options::core(),
        support::CATALOG,
        ycoding_store::Metadata::new([7; 16], 1),
    )
    .unwrap();
    store
        .submit(move |tx| {
            support::seed(tx)?;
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
            RevisionTable::insert(
                tx,
                &Revision {
                    session_id: "ses_one".into(),
                    revision: 1,
                    parent_revision: Some(0),
                    manifest_digest: None,
                    covered_through_message_id: Some("msg_tv_6".into()),
                    covered_through_seq: Some(6),
                    activation_event_id: Some("evt_act".into()),
                    activation_sequence: Some(10),
                    time_created: 10,
                },
            )?;
            ContextStateTable::insert(
                tx,
                &ContextState {
                    session_id: "ses_one".into(),
                    status: "active".into(),
                    revision: 1,
                    manifest_digest: None,
                    covered_through_message_id: Some("msg_tv_6".into()),
                    covered_through_seq: Some(6),
                    activated_event_id: Some("evt_act".into()),
                    time_activated: Some(10),
                    error_code: None,
                },
            )?;
            let rows = [
                ("msg_01", "user", 1_i64, r#"{"text":"start","time":{"created":1,"consumed":1}}"#),
                ("msg_tv_3", "synthetic", 3_i64, r#"{"metadata":{"contextSource":"team-view"},"text":"tv old","description":"TeamView update","time":{"created":3}}"#),
                ("msg_tv_5", "synthetic", 5_i64, r#"{"metadata":{"contextSource":"team-view"},"text":"tv tail older","description":"TeamView update","time":{"created":5}}"#),
                ("msg_tv_6", "synthetic", 6_i64, r#"{"metadata":{"contextSource":"team-view"},"text":"tv tail newest","description":"TeamView update","time":{"created":6}}"#),
                ("msg_tv_7", "synthetic", 7_i64, r#"{"metadata":{"contextSource":"team-view"},"text":"tv post compaction","description":"TeamView update","time":{"created":7}}"#),
            ];
            for (id, kind, seq, data) in rows {
                MessageTable::insert(
                    tx,
                    &Message {
                        id: id.into(),
                        session_id: "ses_one".into(),
                        type_: kind.into(),
                        seq,
                        time_created: seq,
                        time_updated: seq,
                        data: parse_json(data).unwrap(),
                    },
                )?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
    let session_id = session::Id::new("ses_one").unwrap();
    let ids = |store: &ycoding_store::Store| {
        ycoding_core::session::model_history::select(
            &store.client().snapshot().unwrap(),
            &session_id,
        )
        .unwrap()
        .into_iter()
        .map(|entry| entry.message.id().as_lossless().to_utf8().unwrap())
        .collect::<Vec<_>>()
    };
    let before_reload = ids(&store);
    assert_eq!(before_reload, vec!["msg_01", "msg_tv_6", "msg_tv_7"]);
    drop(store);
    let reopened =
        ycoding_store::Store::open(&db_path, ycoding_store::Options::core(), support::CATALOG)
            .unwrap();
    let after_reload = ids(&reopened);
    assert_eq!(after_reload, before_reload);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&dir);
}

#[compio::test]
async fn a_helper_without_a_known_window_is_bounded_by_the_job_target() {
    let texts = long("checkpoint", 6);
    let (_store, service) = prepared(&texts);
    let job = admit(
        &service,
        texts.len(),
        session_compaction::Trigger::Automatic,
        4_096,
    )
    .await;
    let policy = policy(1, 8);
    let recorder = recorder();
    let record = recorder.clone();
    let generate =
        move |prompt: String, _| -> Pin<Box<dyn Future<Output = Option<String>> + Send + '_>> {
            record.calls.fetch_add(1, Ordering::SeqCst);
            let through = through(&prompt);
            Box::pin(async move { Some(summary_toon::encode(&memory(through))) })
        };
    let generate: Generate<'_> = &generate;
    let manifest = compaction::manifest(Input {
        store: &service,
        job: &job,
        policy: &policy,
        helper_input_tokens: None,
        rank: None,
        token_ratio: 1.0,
        overhead_tokens: 0,
        generate: Some(generate),
        live_state: no_live_state(),
    })
    .await
    .unwrap();
    assert!(recorder.calls.load(Ordering::SeqCst) > 0);
    assert!(summary_text(&manifest).contains("Model-authored checkpoint"));
    assert!(manifest.retained_tokens < manifest.input_tokens);
}
