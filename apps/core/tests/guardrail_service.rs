include!("policy_fixture.rs");
use std::sync::{Arc, Mutex};
use ycoding_core::process::guardrails::{CustomLayer, Error, Guardrails, Input, Limits, Settings};
use ycoding_core::tools::policy::Effect;
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, guardrail, parse_json,
    session_id::SessionId,
};

fn rule(id: &str, decision: &str, resource: &str) -> guardrail::Rule {
    guardrail::Rule::decode(
        &parse_json(&format!(
            r#"{{"id":"{id}","source":"custom","decision":"{decision}","actions":["shell"],"resources":["{resource}"],"reason":"Synthetic rule","priority":0}}"#
        ))
        .unwrap(),
    )
    .unwrap()
}

fn settings() -> Settings {
    Settings {
        workdir: "/workspace/project".into(),
        custom: Arc::new(|| {
            vec![CustomLayer {
                rules: vec![rule("test.other", "ask", "touch /other/*")],
                invalid_files: vec![],
            }]
        }),
        enabled: true,
        limits: Limits::default(),
    }
}

fn input(session: &SessionId, command: &str) -> Input {
    Input {
        session_id: session.clone(),
        action: "shell".into(),
        resources: vec![command.into()],
        metadata: None,
        skip_review: false,
        holder: None,
        source: None,
    }
}

fn approved_events(fixture: &Fixture, session: &SessionId) -> Vec<JsonValue> {
    let prefix = ycoding_store::tuple_key(&[
        ycoding_store::KeyPart::String(session.as_lossless()),
        ycoding_store::KeyPart::String(&"session.guardrail.approved.2".into()),
    ]);
    fixture
        .store
        .snapshot()
        .unwrap()
        .index_range::<ycoding_store::session::EventTable>(
            "event_aggregate_type_seq_idx",
            ycoding_store::IndexQuery {
                lower: std::ops::Bound::Unbounded,
                upper: std::ops::Bound::Unbounded,
                prefix: Some(&prefix),
                order: ycoding_store::IndexOrder::Ascending,
                after: None,
                limit: 128,
            },
        )
        .unwrap()
        .into_iter()
        .map(|row| row.record.data)
        .collect()
}

#[test]
fn default_limits_wait_sixty_seconds_for_a_shell_slot() {
    let limits = Limits::default();
    assert_eq!(
        (
            limits.shells,
            limits.subagents,
            limits.reviews,
            limits.shell_wait
        ),
        (8, 8, 16, std::time::Duration::from_secs(60))
    );
}

#[test]
fn only_configured_rules_review_or_block_actions() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let bare = Guardrails::new(
        fixture.authority(),
        Settings {
            custom: Arc::new(Vec::new),
            ..settings()
        },
        fixture.publisher(),
    );
    for command in [
        "git reset --hard",
        "git push --force origin main",
        "psql -c 'DROP TABLE users'",
        "rm -rf /",
        "rm -rf ~",
        "touch /outside/file",
    ] {
        let result = bare.evaluate(&input(&root, command)).unwrap();
        assert_eq!(result.effect, Effect::Allow, "{command}");
        assert!(result.rule_ids.is_empty(), "{command}");
    }
    let file = Input {
        action: "file_mutation".into(),
        ..input(&root, "/outside/file")
    };
    assert_eq!(bare.evaluate(&file).unwrap().effect, Effect::Allow);

    let configured = Guardrails::new(
        fixture.authority(),
        Settings {
            custom: Arc::new(|| {
                vec![CustomLayer {
                    rules: vec![rule("test.deny", "deny", "rm -rf / *")],
                    invalid_files: vec![],
                }]
            }),
            ..settings()
        },
        fixture.publisher(),
    );
    let denied = configured.evaluate(&input(&root, "rm -rf /")).unwrap();
    assert_eq!(
        (denied.effect, denied.rule_ids),
        (Effect::Deny, vec![LosslessString::from("test.deny")])
    );
    assert!(matches!(
        configured.assert(input(&root, "rm -rf /")),
        Err(Error::Blocked(_))
    ));
    assert_eq!(
        configured
            .evaluate(&input(&root, "rm -rf /tmp/build"))
            .unwrap()
            .effect,
        Effect::Allow
    );
}

#[test]
fn disabled_guardrails_skip_rules_and_invalid_files_but_keep_capacity_caps() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let mut config = settings();
    config.enabled = false;
    config.limits.subagents = 1;
    config.custom = Arc::new(|| {
        vec![CustomLayer {
            rules: vec![rule("test.deny", "deny", "*")],
            invalid_files: vec!["/synthetic/invalid.md".into()],
        }]
    });
    let service = Guardrails::new(fixture.authority(), config, fixture.publisher());
    assert!(!service.enabled());
    let admission = service.assert(input(&root, "rm -rf /")).unwrap();
    assert_eq!(admission.effect, Effect::Allow);
    admission.reservation.unwrap().release();
    let subagent = |holder: &str| Input {
        action: "subagent".into(),
        holder: Some(holder.into()),
        ..input(&root, "build")
    };
    let running = service.assert(subagent("call-running")).unwrap();
    assert!(matches!(
        service.assert(subagent("call-next")),
        Err(Error::CapExceeded { .. })
    ));
    running.reservation.unwrap().release();
}

#[compio::test]
async fn pending_guardrail_recovery_preserves_retry_and_closes_without_a_rejection() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let child = fixture.session("ses_child", Some("ses_root"), 0, false, None);
    let other = fixture.session("ses_other", None, 0, false, None);
    let service = Guardrails::new(fixture.authority(), settings(), fixture.publisher());
    let admission = service.assert(input(&child, "touch /other/notes")).unwrap();
    let request = admission.request.unwrap();
    let before = fixture.events.lock().unwrap().len();
    assert!(matches!(
        service.retry_request(&other, &request.id),
        Err(Error::NotFound)
    ));
    assert_eq!(
        service.retry_request(&root, &request.id).unwrap().encode(),
        request.encode()
    );
    assert_eq!(fixture.events.lock().unwrap().len(), before + 1);
    assert_eq!(
        fixture.events.lock().unwrap().last().unwrap().type_,
        "guardrail.asked"
    );
    assert_eq!(service.for_session(&root).unwrap().len(), 1);
    assert!(matches!(
        service.cancel_request(&other, &request.id),
        Err(Error::NotFound)
    ));
    service.cancel_request(&root, &request.id).unwrap();
    assert!(matches!(
        admission.wait.unwrap().await.unwrap(),
        Err(Error::Corrected(_))
    ));
    assert!(matches!(
        service.cancel_request(&root, &request.id),
        Err(Error::NotFound)
    ));
    let status = service.status(&root).unwrap();
    assert_eq!(status.blocked.get(), 0);
    assert_eq!(
        status.decisions.as_ref().unwrap().last().unwrap().reason,
        Some(guardrail::ClosedReason::Cancelled)
    );
    assert_eq!(
        fixture.events.lock().unwrap().last().unwrap().type_,
        "guardrail.cancelled"
    );
    assert_eq!(
        service
            .assert(input(&child, "touch /other/notes"))
            .unwrap()
            .effect,
        Effect::Ask
    );
}

#[compio::test]
async fn always_approves_the_reviewed_rule_ids_for_the_root_family_across_restarts() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let child = fixture.session("ses_child", Some("ses_root"), 0, false, None);
    let other = fixture.session("ses_other", None, 0, false, None);
    let decision = Arc::new(Mutex::new("ask"));
    let selected = decision.clone();
    let config = Settings {
        custom: Arc::new(move || {
            vec![CustomLayer {
                rules: vec![
                    rule("test.other", *selected.lock().unwrap(), "touch /other/*"),
                    rule("test.second", "ask", "touch /second/*"),
                ],
                invalid_files: vec![],
            }]
        }),
        ..settings()
    };
    let service = Guardrails::new(fixture.authority(), config.clone(), fixture.publisher());
    let admission = service.assert(input(&child, "touch /other/a")).unwrap();
    let request = admission.request.unwrap();
    assert_eq!(request.rule_ids, vec![LosslessString::from("test.other")]);
    service
        .reply(&child, &request.id, guardrail::Reply::Always)
        .unwrap();
    admission.wait.unwrap().await.unwrap().unwrap().release();
    let approved = approved_events(&fixture, &root);
    assert_eq!(approved.len(), 1);
    assert_eq!(
        ycoding_schema::stringify_json(&approved[0]),
        r#"{"sessionID":"ses_root","ruleIDs":["test.other"],"execution":"sandboxed","commandScope":"99cab55e1d91a9b4f883bc5d1d129fafc9ed08b9db34c72f3b27373e8ac8d165"}"#
    );
    assert!(approved_events(&fixture, &child).is_empty());

    service.shutdown();
    let restarted = Guardrails::new(fixture.authority(), config, fixture.publisher());
    for session in [&root, &child] {
        let result = restarted
            .evaluate(&input(session, "touch /other/b"))
            .unwrap();
        assert_eq!(result.effect, Effect::Allow);
        assert_eq!(result.rule_ids, vec![LosslessString::from("test.other")]);
    }
    let admitted = restarted.assert(input(&child, "touch /other/c")).unwrap();
    assert_eq!(admitted.effect, Effect::Allow);
    assert!(admitted.request.is_none());
    admitted.reservation.unwrap().release();
    assert_eq!(
        restarted
            .evaluate(&input(&root, "touch /second/a"))
            .unwrap()
            .effect,
        Effect::Ask
    );
    assert_eq!(
        restarted
            .evaluate(&input(&other, "touch /other/a"))
            .unwrap()
            .effect,
        Effect::Ask
    );

    *decision.lock().unwrap() = "deny";
    assert!(matches!(
        restarted.assert(input(&child, "touch /other/d")),
        Err(Error::Blocked(_))
    ));
}

#[compio::test]
async fn shell_always_settles_pending_flag_variants_only_in_the_approved_family_and_rule() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_all", None, 0, false, None);
    let child = fixture.session("ses_child", Some("ses_all"), 0, false, None);
    let other = fixture.session("ses_other", None, 0, false, None);
    let config = Settings {
        custom: Arc::new(|| {
            vec![CustomLayer {
                rules: vec![
                    rule("protected", "deny", "rg --blocked *"),
                    rule("different", "ask", "rg --upload *"),
                    rule("common", "ask", "*"),
                ],
                invalid_files: vec![],
            }]
        }),
        limits: Limits {
            shells: 1,
            ..Limits::default()
        },
        ..settings()
    };
    let service = Guardrails::new(fixture.authority(), config.clone(), fixture.publisher());
    let first = service.assert(input(&child, "rg pattern one")).unwrap();
    let second = service
        .assert(input(&root, "rg --hidden another two"))
        .unwrap();
    let independent = service.assert(input(&other, "rg --files")).unwrap();
    let extra = service.assert(input(&child, "rg --upload data")).unwrap();
    let changed = service.assert(input(&root, "cat two")).unwrap();
    assert_eq!(service.for_session(&root).unwrap().len(), 4);
    service
        .reply(&child, &first.request.unwrap().id, guardrail::Reply::Always)
        .unwrap();
    let slot = first.wait.unwrap().await.unwrap().unwrap();
    assert_eq!(service.for_session(&root).unwrap().len(), 2);
    assert_eq!(service.for_session(&other).unwrap().len(), 1);
    let mut waiting = second.wait.unwrap();
    assert!(pending(&mut waiting).await);
    slot.release();
    waiting.await.unwrap().unwrap().release();
    for item in [independent, extra, changed] {
        let request = item.request.unwrap();
        service
            .reply(&request.session_id, &request.id, guardrail::Reply::Reject)
            .unwrap();
        assert!(matches!(
            item.wait.unwrap().await.unwrap(),
            Err(Error::Declined)
        ));
    }
    assert_eq!(approved_events(&fixture, &root).len(), 1);
    service.shutdown();
    let restarted = Guardrails::new(fixture.authority(), config, fixture.publisher());
    for (command, expected) in [
        ("rg -ni next dir", Effect::Allow),
        ("env LANG=C rg --files", Effect::Allow),
        ("rg --blocked here", Effect::Deny),
        ("rg --upload file", Effect::Ask),
        ("cat two", Effect::Ask),
        ("rg a && cat b", Effect::Ask),
        ("rg --pre other two", Effect::Ask),
    ] {
        assert_eq!(
            restarted.evaluate(&input(&child, command)).unwrap().effect,
            expected,
            "{command}"
        );
    }
}

#[compio::test]
async fn shell_scope_rechecks_each_wrapped_and_quoted_command_before_reuse() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_recheck", None, 0, false, None);
    let service = Guardrails::new(
        fixture.authority(),
        Settings {
            custom: Arc::new(|| {
                vec![CustomLayer {
                    rules: vec![
                        rule("blocked", "deny", "rg --blocked *"),
                        rule("restricted", "ask", "rg --upload *"),
                        rule("common", "ask", "*"),
                    ],
                    invalid_files: vec![],
                }]
            }),
            ..settings()
        },
        fixture.publisher(),
    );
    let first = service.assert(input(&root, "rg --files")).unwrap();
    service
        .reply(&root, &first.request.unwrap().id, guardrail::Reply::Always)
        .unwrap();
    first.wait.unwrap().await.unwrap().unwrap().release();
    let decisions = [
        "env LANG=C rg --files",
        "'rg' --upload here",
        "env LANG=C rg --blocked here",
        "rg foo && rg --blocked here",
        "timeout 3 'rg' --upload here",
        "rg foo | rg --files",
    ]
    .map(|command| service.evaluate(&input(&root, command)).unwrap().effect);
    assert_eq!(
        decisions,
        [
            Effect::Allow,
            Effect::Ask,
            Effect::Deny,
            Effect::Deny,
            Effect::Ask,
            Effect::Allow,
        ]
    );
}

#[compio::test]
async fn always_does_not_cover_pending_commands_reclassified_under_a_new_rule() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_changed", None, 0, false, None);
    let rules = Arc::new(Mutex::new(vec![rule("common", "ask", "rg *")]));
    let current = rules.clone();
    let service = Guardrails::new(
        fixture.authority(),
        Settings {
            custom: Arc::new(move || {
                vec![CustomLayer {
                    rules: current.lock().unwrap().clone(),
                    invalid_files: vec![],
                }]
            }),
            ..settings()
        },
        fixture.publisher(),
    );
    let first = service.assert(input(&root, "rg pattern one")).unwrap();
    let changed = service.assert(input(&root, "rg --hidden two")).unwrap();
    let denied = service.assert(input(&root, "rg --blocked three")).unwrap();
    let covered = service.assert(input(&root, "rg --files")).unwrap();
    *rules.lock().unwrap() = vec![
        rule("private", "ask", "rg --hidden *"),
        rule("refused", "deny", "rg --blocked *"),
        rule("common", "ask", "rg *"),
    ];
    service
        .reply(&root, &first.request.unwrap().id, guardrail::Reply::Always)
        .unwrap();
    first.wait.unwrap().await.unwrap().unwrap().release();
    assert_eq!(service.for_session(&root).unwrap().len(), 2);
    covered.wait.unwrap().await.unwrap().unwrap().release();
    assert_eq!(service.for_session(&root).unwrap().len(), 2);
    assert_eq!(
        service
            .evaluate(&input(&root, "rg --hidden other"))
            .unwrap()
            .effect,
        Effect::Ask
    );
    assert_eq!(
        service
            .evaluate(&input(&root, "rg --blocked other"))
            .unwrap()
            .effect,
        Effect::Deny
    );
    assert!(matches!(
        service.reply(&root, &changed.request.unwrap().id, guardrail::Reply::Once),
        Err(Error::Declined)
    ));
    assert!(matches!(
        changed.wait.unwrap().await.unwrap(),
        Err(Error::Declined)
    ));
    assert!(matches!(
        service.reply(&root, &denied.request.unwrap().id, guardrail::Reply::Always),
        Err(Error::Blocked(_))
    ));
    assert!(matches!(
        denied.wait.unwrap().await.unwrap(),
        Err(Error::Blocked(_))
    ));
    assert_eq!(approved_events(&fixture, &root).len(), 1);
}

#[compio::test]
async fn a_deny_added_while_waiting_beats_an_always_reply() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_changed", None, 0, false, None);
    let decision = Arc::new(Mutex::new("ask"));
    let selected = decision.clone();
    let service = Guardrails::new(
        fixture.authority(),
        Settings {
            custom: Arc::new(move || {
                vec![CustomLayer {
                    rules: vec![rule("common", *selected.lock().unwrap(), "rg *")],
                    invalid_files: vec![],
                }]
            }),
            ..settings()
        },
        fixture.publisher(),
    );
    let admission = service.assert(input(&root, "rg -n file")).unwrap();
    *decision.lock().unwrap() = "deny";
    let reply = service.reply(
        &root,
        &admission.request.unwrap().id,
        guardrail::Reply::Always,
    );
    assert!(matches!(reply, Err(Error::Blocked(_))));
    assert!(matches!(
        admission.wait.unwrap().await.unwrap(),
        Err(Error::Blocked(_))
    ));
    assert!(approved_events(&fixture, &root).is_empty());
    assert!(service.for_session(&root).unwrap().is_empty());
}

#[compio::test]
async fn once_and_reject_store_no_reusable_approval() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let service = Guardrails::new(fixture.authority(), settings(), fixture.publisher());
    let admission = service.assert(input(&root, "touch /other/a")).unwrap();
    service
        .reply(
            &root,
            &admission.request.unwrap().id,
            guardrail::Reply::Once,
        )
        .unwrap();
    admission.wait.unwrap().await.unwrap().unwrap().release();
    let admission = service.assert(input(&root, "touch /other/a")).unwrap();
    assert_eq!(admission.effect, Effect::Ask);
    service
        .reply(
            &root,
            &admission.request.unwrap().id,
            guardrail::Reply::Reject,
        )
        .unwrap();
    assert!(matches!(
        admission.wait.unwrap().await.unwrap(),
        Err(Error::Declined)
    ));
    assert!(approved_events(&fixture, &root).is_empty());
    assert_eq!(
        service
            .evaluate(&input(&root, "touch /other/a"))
            .unwrap()
            .effect,
        Effect::Ask
    );
}

#[compio::test]
async fn review_and_shell_reservations_are_family_scoped_and_release_once() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let child = fixture.session("ses_child", Some("ses_root"), 0, false, None);
    let mut config = settings();
    config.limits.shells = 1;
    config.limits.reviews = 1;
    let service = Guardrails::new(fixture.authority(), config, fixture.publisher());
    let admission = service.assert(input(&child, "echo build")).unwrap();
    let reservation = admission.reservation.unwrap();
    let queued = service.assert(input(&root, "echo ready")).unwrap();
    assert!(queued.reservation.is_none() && queued.wait.is_some());
    drop(queued);
    assert_eq!(shells(&service, &root), 1);
    reservation.release();
    reservation.release();
    let before = service.snapshot(&root).unwrap();
    let review = service.assert(input(&root, "touch /other/file")).unwrap();
    let during = service.snapshot(&root).unwrap();
    assert!(during.sequence > before.sequence);
    assert_ne!(during.digest, before.digest);
    assert_eq!(service.for_session(&child).unwrap().len(), 1);
    assert!(service.assert(input(&child, "touch /other/file")).is_err());
    drop(review);
    assert!(service.for_session(&root).unwrap().is_empty());
    let after = service.snapshot(&root).unwrap();
    assert!(after.sequence > before.sequence);
    assert_eq!(after.digest, before.digest);
    assert_eq!(
        service.status(&root).unwrap().encode(),
        service.status(&child).unwrap().encode()
    );
}

fn shells(service: &Guardrails, session: &ycoding_schema::session_id::SessionId) -> i64 {
    service
        .status(session)
        .unwrap()
        .counters
        .iter()
        .find(|counter| counter.id.as_str() == Some("shells"))
        .unwrap()
        .current
        .get()
}
fn held(session: &ycoding_schema::session_id::SessionId, command: &str, holder: &str) -> Input {
    Input {
        holder: Some(holder.into()),
        ..input(session, command)
    }
}
fn limited(fixture: &Fixture, shells: u64, wait: std::time::Duration) -> Guardrails {
    let mut config = settings();
    config.limits.shells = shells;
    config.limits.subagents = 1;
    config.limits.shell_wait = wait;
    Guardrails::new(fixture.authority(), config, fixture.publisher())
}
async fn pending<F: std::future::Future + Unpin>(future: &mut F) -> bool {
    ycoding_core::exec::timeout(std::time::Duration::from_millis(100), future)
        .await
        .is_err()
}

#[compio::test]
async fn a_shell_over_the_family_limit_waits_for_a_running_shell_and_then_runs() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let child = fixture.session("ses_child", Some("ses_root"), 0, false, None);
    let service = limited(&fixture, 1, std::time::Duration::from_secs(5));
    let running = service
        .assert(held(&root, "task-runner build", "call-running"))
        .unwrap()
        .reservation
        .unwrap();
    let waiting = service
        .assert(held(&child, "task-runner build", "call-waiting"))
        .unwrap();
    assert_eq!(waiting.effect, Effect::Allow);
    assert!(waiting.request.is_none() && waiting.reservation.is_none());
    let mut wait = waiting.wait.unwrap();
    assert!(pending(&mut wait).await);
    assert_eq!(shells(&service, &root), 1);
    running.release();
    let granted = wait.await.unwrap().unwrap();
    assert_eq!(shells(&service, &root), 1);
    granted.release();
    assert_eq!(shells(&service, &root), 0);
    assert!(service.for_session(&root).unwrap().is_empty());
}

#[compio::test]
async fn a_waiting_shell_fails_after_the_configured_wait_with_the_limit_holders_and_setting() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let service = limited(&fixture, 2, std::time::Duration::from_secs(1));
    let first = service
        .assert(held(&root, "task-runner build", "call-a"))
        .unwrap()
        .reservation
        .unwrap();
    let second = service
        .assert(held(&root, "task-runner build", "call-b"))
        .unwrap()
        .reservation
        .unwrap();
    let mut wait = service
        .assert(held(&root, "task-runner build", "call-c"))
        .unwrap()
        .wait
        .unwrap();
    assert!(pending(&mut wait).await);
    let error = wait.await.unwrap().err().unwrap();
    let ycoding_core::process::guardrails::Error::CapExceeded {
        counter,
        current,
        limit,
        holders,
        waited_ms,
        ..
    } = &error
    else {
        panic!("expected the shell limit, got {error:?}")
    };
    assert_eq!(
        (*counter, *current, *limit, *waited_ms),
        ("shells", 2, 2, 1000)
    );
    assert_eq!(
        holders,
        &vec![
            LosslessString::from("call-a"),
            LosslessString::from("call-b")
        ]
    );
    assert_eq!(
        error.capacity_message().unwrap(),
        "Shell limit reached: 2/2 shells running in this session family (call-a, call-b); waited 1s. Wait for or stop a running shell, or raise guardrails.max_concurrent_shells."
    );
    assert_eq!(shells(&service, &root), 2);
    first.release();
    second.release();
    assert_eq!(shells(&service, &root), 0);
}

#[compio::test]
async fn dropping_a_waiting_shell_leaves_the_running_count_unchanged_and_the_slot_reusable() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let service = limited(&fixture, 1, std::time::Duration::from_secs(5));
    let running = service
        .assert(held(&root, "task-runner build", "call-running"))
        .unwrap()
        .reservation
        .unwrap();
    let mut wait = service
        .assert(held(&root, "task-runner build", "call-waiting"))
        .unwrap()
        .wait
        .unwrap();
    assert!(pending(&mut wait).await);
    drop(wait);
    assert_eq!(shells(&service, &root), 1);
    running.release();
    assert_eq!(shells(&service, &root), 0);
    let next = service
        .assert(held(&root, "task-runner build", "call-next"))
        .unwrap();
    next.reservation.unwrap().release();
    assert_eq!(shells(&service, &root), 0);
}

#[compio::test]
async fn a_slot_granted_before_the_wait_is_polled_is_handed_over_and_never_leaked() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let service = limited(&fixture, 1, std::time::Duration::from_secs(5));
    let running = service
        .assert(held(&root, "task-runner build", "call-running"))
        .unwrap()
        .reservation
        .unwrap();
    let wait = service
        .assert(held(&root, "task-runner build", "call-waiting"))
        .unwrap()
        .wait
        .unwrap();
    running.release();
    assert_eq!(shells(&service, &root), 1);
    let granted = wait.await.unwrap().unwrap();
    assert_eq!(shells(&service, &root), 1);
    granted.release();
    assert_eq!(shells(&service, &root), 0);

    let running = service
        .assert(held(&root, "task-runner build", "call-running"))
        .unwrap()
        .reservation
        .unwrap();
    let unpolled = service
        .assert(held(&root, "task-runner build", "call-dropped"))
        .unwrap()
        .wait
        .unwrap();
    running.release();
    assert_eq!(shells(&service, &root), 1);
    drop(unpolled);
    assert_eq!(shells(&service, &root), 0);
}

#[compio::test]
async fn released_shell_slots_go_to_waiting_shells_in_arrival_order() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let service = limited(&fixture, 1, std::time::Duration::from_secs(5));
    let running = service
        .assert(held(&root, "task-runner build", "call-running"))
        .unwrap()
        .reservation
        .unwrap();
    let mut first = service
        .assert(held(&root, "task-runner build", "call-first"))
        .unwrap()
        .wait
        .unwrap();
    let mut second = service
        .assert(held(&root, "task-runner build", "call-second"))
        .unwrap()
        .wait
        .unwrap();
    assert!(pending(&mut first).await && pending(&mut second).await);
    running.release();
    let first = first.await.unwrap().unwrap();
    assert!(pending(&mut second).await);
    first.release();
    let second = second.await.unwrap().unwrap();
    assert_eq!(shells(&service, &root), 1);
    second.release();
    assert_eq!(shells(&service, &root), 0);
}

#[test]
fn an_immediate_subagent_limit_names_the_limit_and_its_setting() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let service = limited(&fixture, 1, std::time::Duration::from_secs(5));
    let subagent = |holder: &str| Input {
        action: "subagent".into(),
        ..held(&root, "build", holder)
    };
    let running = service.assert(subagent("call-running")).unwrap();
    let error = service.assert(subagent("call-next")).err().unwrap();
    assert_eq!(
        error.capacity_message().unwrap(),
        "Subagent limit reached: 1/1 subagents running in this session family (call-running). Wait for or stop a running subagent, or raise guardrails.max_concurrent_subagents."
    );
    running.reservation.unwrap().release();
}

#[compio::test]
async fn an_approved_shell_review_waits_for_a_slot_and_cancelling_it_leaves_no_waiter() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let service = limited(&fixture, 1, std::time::Duration::from_secs(5));
    let running = service
        .assert(held(&root, "task-runner build", "call-running"))
        .unwrap()
        .reservation
        .unwrap();
    for _ in 0..2 {
        let reviewed = service
            .assert(held(&root, "touch /other/file", "call-reviewed"))
            .unwrap();
        let request = reviewed.request.unwrap();
        service
            .reply(&root, &request.id, guardrail::Reply::Once)
            .unwrap();
        let mut wait = reviewed.wait.unwrap();
        assert!(pending(&mut wait).await);
        drop(wait);
    }
    running.release();
    assert_eq!(shells(&service, &root), 0);
    let running = service
        .assert(held(&root, "task-runner build", "call-running"))
        .unwrap()
        .reservation
        .unwrap();
    let reviewed = service
        .assert(held(&root, "touch /other/file", "call-reviewed"))
        .unwrap();
    service
        .reply(&root, &reviewed.request.unwrap().id, guardrail::Reply::Once)
        .unwrap();
    let mut wait = reviewed.wait.unwrap();
    assert!(pending(&mut wait).await);
    running.release();
    let granted = wait.await.unwrap().unwrap();
    assert_eq!(shells(&service, &root), 1);
    granted.release();
    assert_eq!(shells(&service, &root), 0);
}

#[compio::test]
async fn ordinary_manual_replies_are_listed_as_manual_decisions_without_model_attribution() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let service = Guardrails::new(fixture.authority(), settings(), fixture.publisher());
    let admission = service.assert(input(&root, "touch /other/file")).unwrap();
    let request = admission.request.clone().unwrap();
    assert_eq!(request.escalation, None);
    service
        .reply(&root, &request.id, guardrail::Reply::Once)
        .unwrap();
    admission.wait.unwrap().await.unwrap().unwrap().release();

    let events = fixture.events.lock().unwrap().clone();
    let asked = events
        .iter()
        .find(|event| event.type_ == "guardrail.asked")
        .unwrap();
    assert_eq!(
        guardrail::Request::decode(&asked.data).unwrap().escalation,
        None
    );
    let replied = guardrail::RepliedData::decode(
        &events
            .iter()
            .find(|event| event.type_ == "guardrail.replied")
            .unwrap()
            .data,
    )
    .unwrap();
    assert_eq!(replied.reply, guardrail::Reply::Once);
    assert_eq!(
        (
            replied.decided_by,
            replied.choice,
            replied.confidence,
            replied.grades
        ),
        (Some(guardrail::DecidedBy::Manual), None, None, None)
    );
    let status = service.status(&root).unwrap();
    assert_eq!(status.dismissals, None);
    assert_eq!(
        status
            .decisions
            .unwrap()
            .iter()
            .map(|decision| (decision.reply, decision.decided_by, decision.choice))
            .collect::<Vec<_>>(),
        vec![(
            guardrail::Reply::Once,
            Some(guardrail::DecidedBy::Manual),
            None
        )]
    );
}

#[compio::test]
async fn fresh_and_disabled_status_report_empty_decisions_cold_and_cached() {
    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let enabled = Guardrails::new(fixture.authority(), settings(), fixture.publisher());
    let cold = enabled.status(&root).unwrap();
    assert_eq!((cold.dismissals, cold.decisions), (None, Some(vec![])));
    let cached = enabled.status(&root).unwrap();
    assert_eq!((cached.dismissals, cached.decisions), (None, Some(vec![])));

    let disabled = Guardrails::new(
        fixture.authority(),
        Settings {
            enabled: false,
            ..settings()
        },
        fixture.publisher(),
    );
    let disabled_cold = disabled.status(&root).unwrap();
    assert_eq!(
        (disabled_cold.dismissals, disabled_cold.decisions),
        (None, Some(vec![]))
    );
    let disabled_cached = disabled.status(&root).unwrap();
    assert_eq!(
        (disabled_cached.dismissals, disabled_cached.decisions),
        (None, Some(vec![]))
    );

    let admission = enabled.assert(input(&root, "touch /other/file")).unwrap();
    let request = admission.request.clone().unwrap();
    enabled.cancel_request(&root, &request.id).unwrap();
    assert!(matches!(
        admission.wait.unwrap().await.unwrap(),
        Err(Error::Corrected(_))
    ));
    let populated_cold = Guardrails::new(fixture.authority(), settings(), fixture.publisher())
        .status(&root)
        .unwrap();
    assert_eq!(populated_cold.decisions.as_ref().unwrap().len(), 1);
    assert_eq!(
        populated_cold.decisions.as_ref().unwrap()[0].reason,
        Some(guardrail::ClosedReason::Cancelled)
    );
    let populated_cached = enabled.status(&root).unwrap();
    assert_eq!(populated_cached.decisions, populated_cold.decisions);
}

fn set_execution(
    fixture: &Fixture,
    session: &SessionId,
    mode: ycoding_core::session::autonomy::ExecutionMode,
) {
    let key = ycoding_store::tuple_key(&[ycoding_store::KeyPart::String(session.as_lossless())]);
    fixture
        .store
        .submit(move |tx| {
            let mut row = tx
                .get::<ycoding_store::session::SessionTable>(&key)?
                .unwrap();
            let state = ycoding_core::session::autonomy::State::read(row.autonomy.as_ref());
            if let Some(updated) = state.set_execution(mode) {
                row.autonomy = Some(updated.encode());
                row.autonomy_revision += 1;
                tx.put::<ycoding_store::session::SessionTable>(&row)?;
            }
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn guardrail_always_tags_execution_mode_and_enforces_sandbox_to_full_access_carry_rule() {
    use ycoding_core::session::autonomy::ExecutionMode;

    let fixture = Fixture::default();
    let root = fixture.session("ses_root", None, 0, false, None);
    let child = fixture.session("ses_child", Some("ses_root"), 0, false, None);
    let service = Guardrails::new(fixture.authority(), settings(), fixture.publisher());

    let admission = service.assert(input(&child, "touch /other/a")).unwrap();
    let request = admission.request.unwrap();
    service
        .reply(&root, &request.id, guardrail::Reply::Always)
        .unwrap();
    admission.wait.unwrap().await.unwrap().unwrap().release();

    let events = approved_events(&fixture, &root);
    assert_eq!(events.len(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&ycoding_schema::stringify_json(&events[0]))
            .unwrap()["execution"],
        "sandboxed"
    );

    let in_sandbox = service.assert(input(&root, "touch /other/b")).unwrap();
    assert_eq!(in_sandbox.effect, Effect::Allow);
    in_sandbox.reservation.unwrap().release();

    set_execution(&fixture, &root, ExecutionMode::FullAccess);
    let in_full = service.assert(input(&root, "touch /other/c")).unwrap();
    assert_eq!(in_full.effect, Effect::Ask);
    let full_req = in_full.request.unwrap();
    service
        .reply(&root, &full_req.id, guardrail::Reply::Always)
        .unwrap();
    in_full.wait.unwrap().await.unwrap().unwrap().release();

    let events = approved_events(&fixture, &root);
    assert_eq!(events.len(), 2);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&ycoding_schema::stringify_json(&events[1]))
            .unwrap()["execution"],
        "full_access"
    );

    let full_again = service.assert(input(&child, "touch /other/d")).unwrap();
    assert_eq!(full_again.effect, Effect::Allow);
    full_again.reservation.unwrap().release();

    set_execution(&fixture, &root, ExecutionMode::Sandboxed);
    let back_in_sandbox = service.assert(input(&child, "touch /other/e")).unwrap();
    assert_eq!(back_in_sandbox.effect, Effect::Allow);
    back_in_sandbox.reservation.unwrap().release();
}

#[test]
fn legacy_guardrail_approved_without_execution_defaults_to_sandboxed() {
    use ycoding_core::session::autonomy::ExecutionMode;

    let fixture = Fixture::default();
    let root = fixture.session("ses_legacy_gr", None, 0, false, None);
    let event = ycoding_store::session::NewEvent {
        id: "evt_legacy_gr".into(),
        aggregate_id: root.as_lossless().clone(),
        created: 10,
        type_: "session.guardrail.approved.1".into(),
        data: parse_json(r#"{"sessionID":"ses_legacy_gr","ruleIDs":["test.other"]}"#).unwrap(),
    };
    fixture
        .store
        .submit(move |tx| ycoding_store::session::append(tx, &event, None).map(|_| ()))
        .unwrap()
        .wait()
        .unwrap();

    let service = Guardrails::new(fixture.authority(), settings(), fixture.publisher());
    assert_eq!(
        service
            .evaluate(&input(&root, "touch /other/x"))
            .unwrap()
            .effect,
        Effect::Allow
    );
    set_execution(&fixture, &root, ExecutionMode::FullAccess);
    assert_eq!(
        service
            .evaluate(&input(&root, "touch /other/x"))
            .unwrap()
            .effect,
        Effect::Ask
    );
}

#[compio::test]
async fn guardrails_auto_approves_ask_reviews_regardless_of_defer_while_deny_always_blocks() {
    let fixture = Fixture::default();
    let root = fixture.session_with(
        "ses_auto_defer",
        None,
        ["manual", "auto", "manual"],
        false,
        None,
    );
    let autonomy = ycoding_core::session::autonomy::Service::new(fixture.store.client());
    autonomy.set_defer(&root, true).await.unwrap();

    let service = Guardrails::new(
        fixture.authority(),
        Settings {
            workdir: "/workspace/project".into(),
            custom: Arc::new(|| {
                vec![CustomLayer {
                    rules: vec![
                        rule("test.ask", "ask", "touch /other/*"),
                        rule("test.deny", "deny", "rm -rf /"),
                    ],
                    invalid_files: vec![],
                }]
            }),
            enabled: true,
            limits: Limits::default(),
        },
        fixture.publisher(),
    );
    let admitted = service
        .assert(input(&root, "touch /other/deferred"))
        .unwrap();
    assert_eq!(admitted.effect, Effect::Allow);
    assert!(admitted.request.is_none());
    admitted.reservation.unwrap().release();

    assert!(matches!(
        service.assert(input(&root, "rm -rf /")),
        Err(Error::Blocked(_))
    ));
}
