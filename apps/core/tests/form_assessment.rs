#[path = "guardrail_service_decisions_support/autonomy.rs"]
mod autonomy_support;
#[path = "guardrail_service_decisions_support/mod.rs"]
mod support;

pub use support::Fixture;

#[path = "decision_support/mod.rs"]
mod modes;

use std::{sync::Arc, time::Duration};
use support::Harness;
use ycoding_core::{
    coordination::{
        decisions::{Gate, Reconsider, Source},
        runtime::DecisionOutcome,
    },
    session::autonomy::DecisionMode,
    tools::policy::{
        Wait,
        forms::{Automatic, Error as FormsError, Forms},
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, form, parse_json, session_id::SessionId,
    session_review, stringify_json,
};

const BOUND: Duration = Duration::from_secs(5);
const OPTIONS: &str = r#"[{"value":"SQLite","label":"SQLite","description":"Local"},{"value":"Postgres","label":"Postgres"},{"value":"Backups","label":"Backups"}]"#;
const AUTO_REASON: &str = "Auto uses explicit defaults or a unique Recommended option. Without an available helper, other answers stay open.";
const MANUAL_REASON: &str = "Manual answers require your decision; no model assessment.";

fn single(key: &str) -> String {
    format!(r#"{{"key":"{key}","type":"string","options":{OPTIONS},"custom":false}}"#)
}

fn question_form(session: &SessionId, id: &str, fields: &[String], metadata: &str) -> form::Info {
    form::Info::decode(
        &parse_json(&format!(
            r#"{{"id":"{id}","sessionID":{},"title":"Choose storage","metadata":{{"kind":"question"{metadata}}},"fields":[{}]}}"#,
            stringify_json(&session.encode()),
            fields.join(",")
        ))
        .unwrap(),
    )
    .unwrap()
}

fn plain_form(session: &SessionId, id: &str, fields: &str) -> form::Info {
    form::Info::decode(
        &parse_json(&format!(
            r#"{{"id":"{id}","sessionID":{},"title":"Configure","fields":{fields}}}"#,
            stringify_json(&session.encode())
        ))
        .unwrap(),
    )
    .unwrap()
}

fn answer(text: &str) -> form::Answer {
    form::Answer::decode(&parse_json(text).unwrap()).unwrap()
}

fn service(harness: &Harness) -> Forms {
    Forms::new(harness.fixture.authority(), harness.publish.clone())
        .with_reviews(harness.review_policy())
}

async fn session(mode: DecisionMode) -> (Harness, SessionId) {
    let harness = Harness::new();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    modes::answers(&harness.autonomy(), &root, mode).await;
    (harness, root)
}

fn kinds(harness: &Harness) -> Vec<&'static str> {
    harness
        .fixture
        .events
        .lock()
        .unwrap()
        .iter()
        .map(|event| event.type_)
        .filter(|kind| kind.starts_with("form."))
        .collect()
}

fn data(harness: &Harness, kind: &str) -> Vec<JsonValue> {
    harness
        .fixture
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event.type_ == kind)
        .map(|event| event.data.clone())
        .collect()
}

async fn settle(wait: Wait<form::State>) -> form::State {
    ycoding_core::exec::timeout(BOUND, wait)
        .await
        .expect("form did not settle")
        .expect("form sender dropped")
}

fn created(harness: &Harness) -> form::Info {
    form::CreatedData::decode(&data(harness, "form.created")[0])
        .unwrap()
        .form
}

fn assessment_of(forms: &Forms, id: &form::Id) -> form::Assessment {
    forms.get(id).unwrap().assessment.expect("assessment")
}

fn text(value: &LosslessString) -> String {
    value.to_utf8().unwrap()
}

fn auto_answer() -> Option<Automatic> {
    Some(Automatic {
        via: "auto-answer",
        confidence: None,
    })
}

#[compio::test]
async fn manual_waits_for_a_typed_answer_without_any_assessment() {
    let (harness, root) = session(DecisionMode::Manual).await;
    let forms = service(&harness);
    let info = question_form(&root, "frm_manual", &[single("q0")], "");
    let wait = forms.ask(info.clone()).unwrap();
    let shown = created(&harness).assessment.expect("assessment");
    assert_eq!(shown.mode, form::AssessmentMode::Manual);
    assert_eq!(text(&shown.source_session_id), text(root.as_lossless()));
    assert_eq!(
        shown.fields[0].status,
        form::FieldAssessmentStatus::NotAssessed
    );
    assert_eq!(text(&shown.fields[0].reason), MANUAL_REASON);
    assert_eq!(forms.state(&info.id).unwrap(), form::State::Pending);
    forms
        .reply(&info.id, answer(r#"{"q0":"Postgres"}"#))
        .unwrap();
    assert!(matches!(settle(wait).await, form::State::Answered(_)));
    assert!(!forms.answered_automatically(&info.id).unwrap());
    assert_eq!(assessment_of(&forms, &info.id), shown);
    assert_eq!(kinds(&harness), ["form.created", "form.replied"]);
}

#[compio::test]
async fn auto_answers_only_the_unique_recommended_option_without_a_helper() {
    for recommended in [false, true] {
        let (harness, root) = session(DecisionMode::Auto).await;
        let forms = service(&harness);
        let field = single("q0").replace(
            r#""label":"Postgres""#,
            if recommended {
                r#""label":"Postgres (Recommended)""#
            } else {
                r#""label":"Postgres""#
            },
        );
        let info = question_form(&root, "frm_auto", &[field], "");
        let wait = forms.ask(info.clone()).unwrap();
        if recommended {
            assert_eq!(
                settle(wait).await,
                form::State::Answered(answer(r#"{"q0":"Postgres"}"#))
            );
        } else {
            assert_eq!(forms.state(&info.id).unwrap(), form::State::Pending);
        }
        let settlement = forms.settlement(&info.id).unwrap();
        assert_eq!(
            settlement.automatic,
            recommended.then(auto_answer).flatten()
        );
        assert!(settlement.source.is_none());
        let assessment = assessment_of(&forms, &info.id);
        assert_eq!(assessment.mode, form::AssessmentMode::Auto);
        assert_eq!(
            assessment.fields[0].status,
            form::FieldAssessmentStatus::NotAssessed
        );
        assert_eq!(text(&assessment.fields[0].reason), AUTO_REASON);
        assert_eq!(
            kinds(&harness),
            if recommended {
                vec!["form.replied"]
            } else {
                vec!["form.created"]
            }
        );
    }
}

#[compio::test]
async fn auto_leaves_required_text_numbers_and_booleans_open_without_a_helper() {
    let (harness, root) = session(DecisionMode::Auto).await;
    let forms = service(&harness);
    let info = plain_form(
        &root,
        "frm_fallback",
        r#"[{"key":"name","type":"string","required":true,"minLength":3},{"key":"count","type":"integer","required":true,"minimum":2},{"key":"ok","type":"boolean","required":true}]"#,
    );
    let _wait = forms.ask(info.clone()).unwrap();
    assert_eq!(forms.state(&info.id).unwrap(), form::State::Pending);
    assert!(forms.settlement(&info.id).unwrap().automatic.is_none());
    assert!(forms.get(&info.id).unwrap().assessment.is_none());
}

#[compio::test]
async fn external_forms_stay_open_under_auto_with_or_without_defer() {
    for asleep in [false, true] {
        let (harness, root) = session(DecisionMode::Auto).await;
        if asleep {
            harness.autonomy().set_defer(&root, true).await.unwrap();
        }
        let forms = service(&harness);
        let info = plain_form(
            &root,
            "frm_external",
            r#"[{"key":"setup","type":"external","url":"https://example.test/setup"},{"key":"ok","type":"boolean","required":true}]"#,
        );
        let wait = forms.ask(info.clone()).unwrap();
        forms.reconcile_autonomy(&root).await.unwrap();
        assert!(forms.settlement(&info.id).unwrap().automatic.is_none());
        if asleep {
            let form::State::Deferred { item_id } = settle(wait).await else {
                panic!("external form should move to the review box");
            };
            let items = harness.reviews.list(&root).unwrap();
            let item = items
                .iter()
                .find(|item| item.deferral.item_id == item_id)
                .unwrap();
            assert_eq!(item.session_id, root);
            assert!(forms.list(None).is_empty());
            assert_eq!(kinds(&harness), ["form.deferred"]);
        } else {
            assert_eq!(forms.state(&info.id).unwrap(), form::State::Pending);
        }
    }
}

#[compio::test]
async fn switching_to_auto_answers_a_pending_form_once() {
    let (harness, root) = session(DecisionMode::Manual).await;
    let forms = service(&harness);
    let field = single("q0").replace(r#""label":"SQLite""#, r#""label":"SQLite (Recommended)""#);
    let info = question_form(&root, "frm_switch", &[field], "");
    let wait = forms.ask(info.clone()).unwrap();
    forms.reconcile_autonomy(&root).await.unwrap();
    assert_eq!(forms.state(&info.id).unwrap(), form::State::Pending);
    modes::answers(&harness.autonomy(), &root, DecisionMode::Auto).await;
    forms.reconcile_autonomy(&root).await.unwrap();
    forms.reconcile_autonomy(&root).await.unwrap();
    assert_eq!(
        settle(wait).await,
        form::State::Answered(answer(r#"{"q0":"SQLite"}"#))
    );
    assert_eq!(forms.settlement(&info.id).unwrap().automatic, auto_answer());
    assert_eq!(
        assessment_of(&forms, &info.id).mode,
        form::AssessmentMode::Auto
    );
    assert_eq!(data(&harness, "form.replied").len(), 1);
}

#[compio::test]
async fn manual_defers_while_asleep_without_answering() {
    let (harness, root) = session(DecisionMode::Manual).await;
    harness.autonomy().set_defer(&root, true).await.unwrap();
    let forms = service(&harness);
    let info = question_form(&root, "frm_sleep", &[single("q0")], "");
    assert!(matches!(
        settle(forms.ask(info.clone()).unwrap()).await,
        form::State::Deferred { .. }
    ));
    let items = harness.reviews.list(&root).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].deferral.reason, session_review::Reason::Disabled);
    assert!(data(&harness, "form.replied").is_empty());
}

fn source() -> Source {
    Source {
        coordinator_session_id: SessionId::new("ses_native_coordinator").unwrap(),
        group_id: Some("cgrp_native".into()),
        rationale: "Evaluate the assigned storage choice.".into(),
    }
}

fn reconsider(
    fingerprint: &LosslessString,
    answer: Option<form::Answer>,
    confidence: Option<f64>,
) -> Reconsider<form::Info> {
    Reconsider {
        fingerprint: fingerprint.clone(),
        source: source(),
        decision: None,
        answer,
        confidence,
        gate: Gate {
            validate: Arc::new(|_| Box::pin(async { true })),
            current: Arc::new(|| true),
        },
    }
}

#[compio::test]
async fn native_coordination_settles_an_auto_answer_once_with_coordinator_attribution() {
    let (harness, root) = session(DecisionMode::Manual).await;
    let forms = service(&harness);
    let field = single("q0").replace(r#""label":"SQLite""#, r#""label":"SQLite (Recommended)""#);
    let info = question_form(&root, "frm_reconsider", &[field], "");
    let wait = forms.ask(info.clone()).unwrap();
    let fingerprint = forms.snapshot(&info.id).unwrap().fingerprint;
    let manual = forms
        .reconsider(&info.id, reconsider(&fingerprint, None, None))
        .await
        .unwrap();
    assert_eq!(text(manual.reason.as_ref().unwrap()), "answer-required");
    modes::answers(&harness.autonomy(), &root, DecisionMode::Auto).await;

    let stale = forms
        .reconsider(&info.id, reconsider(&"stale".into(), None, None))
        .await
        .unwrap();
    assert!(matches!(stale.outcome, DecisionOutcome::Stale) && !stale.settled);
    let settled = forms
        .reconsider(&info.id, reconsider(&fingerprint, None, None))
        .await
        .unwrap();
    assert!(matches!(settled.outcome, DecisionOutcome::Allowed) && settled.settled);
    assert_eq!(settled.via, Some("auto-answer"));
    assert_eq!(settled.confidence, None);
    assert_eq!(
        settle(wait).await,
        form::State::Answered(answer(r#"{"q0":"SQLite"}"#))
    );
    let replied = &data(&harness, "form.replied")[0];
    let JsonValue::Object(replied) = replied else {
        panic!("event data is an object")
    };
    let Some(JsonValue::Object(attribution)) = replied.get(&"source".into()) else {
        panic!("replied carries the coordinator source")
    };
    assert_eq!(
        attribution.get(&"kind".into()),
        Some(&JsonValue::String("coordinator".into()))
    );
    assert_eq!(
        attribution.get(&"via".into()),
        Some(&JsonValue::String("auto-answer".into()))
    );
    assert!(attribution.get(&"confidence".into()).is_none());
    let repeated = forms
        .reconsider(&info.id, reconsider(&fingerprint, None, None))
        .await
        .unwrap();
    assert!(matches!(repeated.outcome, DecisionOutcome::Stale));
}

#[compio::test]
async fn a_coordinator_supplied_answer_is_stored_with_its_source() {
    let (harness, root) = session(DecisionMode::Manual).await;
    let forms = service(&harness);
    let info = question_form(&root, "frm_supplied", &[single("q0")], "");
    let wait = forms.ask(info.clone()).unwrap();
    let before = assessment_of(&forms, &info.id);
    let fingerprint = forms.snapshot(&info.id).unwrap().fingerprint;
    let low = forms
        .reconsider(
            &info.id,
            reconsider(
                &fingerprint,
                Some(answer(r#"{"q0":"Postgres"}"#)),
                Some(0.5),
            ),
        )
        .await
        .unwrap();
    assert_eq!(text(low.reason.as_ref().unwrap()), "low-confidence");
    let supplied = forms
        .reconsider(
            &info.id,
            reconsider(
                &fingerprint,
                Some(answer(r#"{"q0":"Postgres"}"#)),
                Some(0.95),
            ),
        )
        .await
        .unwrap();
    assert!(matches!(supplied.outcome, DecisionOutcome::Allowed));
    assert_eq!(supplied.via, Some("coordination"));
    assert_eq!(supplied.confidence, Some(0.95));
    assert_eq!(
        settle(wait).await,
        form::State::Answered(answer(r#"{"q0":"Postgres"}"#))
    );
    assert_eq!(assessment_of(&forms, &info.id), before);
    let settlement = forms.settlement(&info.id).unwrap();
    assert!(settlement.automatic.is_none());
    assert_eq!(settlement.source, supplied.source);
    let missing = form::Id::decode(&JsonValue::String("frm_missing".into())).unwrap();
    assert_eq!(forms.settlement(&missing).err(), Some(FormsError::NotFound));
}

#[compio::test]
async fn a_client_supplied_assessment_is_discarded_at_creation() {
    let (harness, root) = session(DecisionMode::Manual).await;
    let forms = service(&harness);
    let mut info = question_form(&root, "frm_forged", &[single("q0")], "");
    info.assessment = Some(form::Assessment {
        mode: form::AssessmentMode::Yolo,
        source_session_id: "forged".into(),
        fields: vec![],
    });
    let created = forms.create(info.clone()).unwrap();
    assert!(created.assessment.is_none());
    assert!(forms.get(&info.id).unwrap().assessment.is_none());
}
