#[path = "../src/ui.rs"]
#[allow(dead_code)]
mod ui;
#[path = "../src/view.rs"]
#[allow(dead_code)]
mod view;

use std::collections::BTreeMap;
use ui::{
    Allow, Answer, AnswerValue, AtRevision, ConnectionPhase, Decision, DisplayValue, DraftIds,
    FieldKind, FormField, Intent, Mode, PendingRequest, Read, RequestKind, Selection, SendOutcome,
    SendResult, State,
};
use view::{ComposerAction, ConnectionEditor, DraftEditor, RequestKey, decide, display, visible};

fn connected(revision: u64) -> State {
    let mut state = State::default();
    state.connection.phase = ConnectionPhase::Ready {
        revision,
        version: "test".into(),
        pid: 1,
    };
    state
}

#[test]
fn switching_mode_keeps_the_endpoint_local_and_retry_is_deliberate() {
    let mut editor = ConnectionEditor::default();
    editor.endpoint = " https://example.test:8443/ ".into();
    assert_eq!(
        editor.connect(false),
        Ok(Intent::Connect(Selection::Shared {
            endpoint: Some("https://example.test:8443/".into())
        }))
    );
    editor.mode = Mode::Own;
    assert_eq!(editor.connect(false), Ok(Intent::Connect(Selection::Own)));
    editor.mode = Mode::Shared;
    assert_eq!(editor.connect(true), Ok(Intent::RetryConnection));
    editor.endpoint = "https://user:placeholder@example.test/".into();
    assert!(editor.connect(false).is_err());
    editor.endpoint.clear();
    assert_eq!(
        editor.connect(false),
        Ok(Intent::Connect(Selection::Shared { endpoint: None }))
    );
}

#[test]
fn unconfirmed_draft_reuses_its_ids_and_only_a_matching_confirmation_clears_it() {
    let mut state = connected(1);
    let mut editor = DraftEditor::default();
    editor.edit("  exact draft\nwith Unicode ✨  ".into());
    let ids = || DraftIds {
        session_id: "ses_example".into(),
        message_id: "msg_example".into(),
    };
    let Intent::Send(first) = editor.send(&state, ids).unwrap() else {
        panic!("expected send")
    };
    assert_eq!(first.text, "  exact draft\nwith Unicode ✨  ");
    assert_eq!(editor.action(&state), ComposerAction::Sending);
    editor.edit("replacement".into());
    state.send = Some(SendResult {
        revision: 1,
        attempt: 1,
        ids: first.ids.clone(),
        outcome: SendOutcome::Unconfirmed("Try again".into()),
    });
    editor.sync(&state);
    assert_eq!(editor.action(&state), ComposerAction::Retry);
    let retry = editor
        .send(&state, || panic!("retry must not issue IDs"))
        .unwrap();
    assert_eq!(
        retry,
        Intent::Send(ui::Draft {
            attempt: 2,
            ..first.clone()
        })
    );

    state.send = Some(SendResult {
        revision: 1,
        attempt: 2,
        ids: DraftIds {
            session_id: "ses_example".into(),
            message_id: "msg_other".into(),
        },
        outcome: SendOutcome::Confirmed,
    });
    editor.sync(&state);
    assert_eq!(editor.text(), first.text);
    state.send = Some(SendResult {
        revision: 1,
        attempt: 2,
        ids: first.ids,
        outcome: SendOutcome::Confirmed,
    });
    editor.sync(&state);
    assert_eq!(editor.text(), "");
    assert!(!editor.locked());
}

#[test]
fn connection_replacement_does_not_replay_or_clear_the_previous_draft() {
    let old = connected(1);
    let mut editor = DraftEditor::default();
    editor.edit("keep me".into());
    let Intent::Send(first) = editor
        .send(&old, || DraftIds {
            session_id: "ses_a".into(),
            message_id: "msg_a".into(),
        })
        .unwrap()
    else {
        panic!("expected send")
    };
    let mut replacement = connected(2);
    replacement.send = Some(SendResult {
        revision: 1,
        attempt: 1,
        ids: first.ids,
        outcome: SendOutcome::Confirmed,
    });
    editor.sync(&replacement);
    assert!(editor.locked());
    assert_eq!(editor.text(), "keep me");
    assert!(
        editor
            .send(&replacement, || panic!("stale draft cannot issue IDs"))
            .is_none()
    );
}

#[test]
fn an_answer_uses_the_exact_pending_revision_owner_and_form_keys() {
    let mut state = connected(7);
    let key = RequestKey {
        revision: 7,
        owner_session_id: "ses_child".into(),
        id: "frm_test".into(),
    };
    let mut request = PendingRequest {
        id: key.id.clone(),
        owner_session_id: key.owner_session_id.clone(),
        title: "Required input".into(),
        details: DisplayValue::Empty,
        kind: RequestKind::Form(vec![FormField {
            key: "__proto__".into(),
            title: "Field".into(),
            description: None,
            required: true,
            when: vec![],
            kind: FieldKind::Text,
        }]),
    };
    state.chat.requests = Read::Ready(AtRevision {
        revision: 7,
        value: vec![request.clone()],
    });
    let decision = Decision::Form(BTreeMap::from([(
        "__proto__".into(),
        AnswerValue::Text("value".into()),
    )]));
    assert_eq!(
        decide(&state, &key, decision.clone()),
        Some(Intent::Answer(Answer {
            revision: 7,
            owner_session_id: "ses_child".into(),
            request_id: "frm_test".into(),
            decision
        }))
    );
    assert!(decide(&state, &key, Decision::Guardrail(Allow::Once)).is_none());
    assert!(
        decide(
            &state,
            &RequestKey {
                owner_session_id: "ses_parent".into(),
                ..key.clone()
            },
            Decision::CancelForm
        )
        .is_none()
    );
    request.kind = RequestKind::Guardrail {
        allow_always: false,
    };
    state.chat.requests = Read::Ready(AtRevision {
        revision: 7,
        value: vec![request],
    });
    assert!(decide(&state, &key, Decision::Guardrail(Allow::Always)).is_none());
    state.connection = connected(8).connection;
    assert!(visible(&state.chat.requests, state.connection.revision()).is_none());
    assert!(decide(&state, &key, Decision::Guardrail(Allow::Once)).is_none());
}

#[test]
fn display_redacts_nested_sensitive_fields_but_keeps_real_siblings() {
    let details = DisplayValue::Fields(BTreeMap::from([
        ("CONFIG".into(), DisplayValue::Text("drop config".into())),
        (
            "details".into(),
            DisplayValue::List(vec![DisplayValue::Fields(BTreeMap::from([
                (
                    "Authorization".into(),
                    DisplayValue::Text("drop auth".into()),
                ),
                ("status".into(), DisplayValue::Text("Still pending".into())),
            ]))]),
        ),
    ]));
    let rendered = display(&details);
    assert!(rendered.contains("status: Still pending"));
    assert!(!rendered.contains("CONFIG"));
    assert!(!rendered.contains("Authorization"));
    assert!(!rendered.contains("drop"));
    assert_eq!(
        view::safe_text("Authorization: Bearer test-value\nTry again."),
        "Authorization: [REDACTED]\nTry again."
    );
}

#[test]
fn guardrail_recovery_is_distinct_from_a_decision_and_fenced_to_the_live_request() {
    let mut state = connected(5);
    let mut request = PendingRequest {
        id: "grd_example".into(),
        owner_session_id: "ses_example".into(),
        title: "Review access".into(),
        details: DisplayValue::Empty,
        kind: RequestKind::Guardrail {
            allow_always: false,
        },
    };
    let key = RequestKey::new(5, &request);
    state.chat.requests = Read::Ready(AtRevision {
        revision: 5,
        value: vec![request.clone()],
    });
    for action in [ui::GuardrailRecovery::Cancel, ui::GuardrailRecovery::Retry] {
        assert_eq!(
            view::recover_guardrail(&state, &key, action),
            Some(Intent::RecoverGuardrail {
                revision: 5,
                owner_session_id: "ses_example".into(),
                request_id: "grd_example".into(),
                action,
            })
        );
    }
    assert!(
        view::recover_guardrail(
            &state,
            &RequestKey {
                revision: 4,
                ..key.clone()
            },
            ui::GuardrailRecovery::Retry
        )
        .is_none()
    );
    request.kind = RequestKind::Review(ui::ReviewKind::Guardrail {
        allow_always: false,
    });
    state.chat.requests = Read::Ready(AtRevision {
        revision: 5,
        value: vec![request],
    });
    assert!(view::recover_guardrail(&state, &key, ui::GuardrailRecovery::Cancel).is_none());
}

#[test]
fn model_switch_keeps_the_exact_listed_profile_and_variant_without_a_running_turn() {
    let mut state = connected(6);
    state.chat.session = Some(ui::SessionRow {
        id: "ses_example".into(),
        title: "Example".into(),
        directory: None,
        pinned: false,
        running: false,
        waiting: false,
    });
    let identity = ui::ModelIdentity {
        id: "model-x".into(),
        provider_id: "provider-x".into(),
    };
    let mut catalog = ui::ModelCatalog {
        source: ui::ModelSource::Session("ses_example".into()),
        items: vec![ui::ModelItem {
            identity: identity.clone(),
            name: "Model X".into(),
            enabled: false,
            variants: vec!["low".into()],
            profiles: vec![ui::ModelProfile {
                name: "Work".into(),
                variants: vec!["high".into()],
            }],
        }],
        current: None,
        default: None,
        running: false,
    };
    state.models = Read::Ready(AtRevision {
        revision: 6,
        value: catalog.clone(),
    });
    let choice = ui::ModelChoice {
        identity,
        profile: Some("Work".into()),
        variant: Some("high".into()),
    };
    assert_eq!(
        view::switch_model(&state, 6, "ses_example", choice.clone()),
        Some(Intent::SwitchModel {
            revision: 6,
            session_id: "ses_example".into(),
            choice: choice.clone()
        })
    );
    assert!(
        view::switch_model(
            &state,
            6,
            "ses_example",
            ui::ModelChoice {
                profile: None,
                ..choice.clone()
            }
        )
        .is_none()
    );
    assert!(
        view::switch_model(
            &state,
            6,
            "ses_example",
            ui::ModelChoice {
                variant: Some("unlisted".into()),
                ..choice.clone()
            }
        )
        .is_none()
    );
    assert!(view::switch_model(&state, 6, "ses_other", choice.clone()).is_none());
    assert!(view::switch_model(&state, 5, "ses_example", choice.clone()).is_none());
    catalog.running = true;
    state.models = Read::Ready(AtRevision {
        revision: 6,
        value: catalog,
    });
    assert!(view::switch_model(&state, 6, "ses_example", choice).is_none());
}
