include!("tool_fixture.rs");
#[path = "decision_support/mod.rs"]
mod modes;

use std::{collections::BTreeSet, sync::Arc, time::Duration};
use ycoding_ai::llm;
use ycoding_core::{
    coordination::decisions::{Gate, Reconsider, Source},
    session::{
        autonomy::{self, DecisionMode},
        review, store,
    },
    tools::{
        builtin::question::Question,
        materialization::Settlement,
        policy::{Reviews, forms::Forms},
        registry::{Options, Registration, Registry},
    },
};
use ycoding_schema::{DomainDecode, JsonValue, form, parse_json, stringify_json};

const BOUND: Duration = Duration::from_secs(10);
const INPUT: &str = r#"{"questions":[{"header":"Plan","question":"Which plan?","options":[{"label":"Fast","description":"Ship now"},{"label":"Careful","description":"Roll out slowly"}]}]}"#;

struct Delivery;

impl review::Delivery for Delivery {
    fn wake(&self, _: &ycoding_schema::session::Id) {}

    fn answer_child<'a>(&'a self, _: review::ChildAnswer) -> review::DeliveryFuture<'a> {
        Box::pin(async {
            Err(review::DeliveryError::Conflict(
                "no child delivery in this fixture".into(),
            ))
        })
    }

    fn resolve_recovery<'a>(&'a self, _: review::RecoveryResolution) -> review::DeliveryFuture<'a> {
        Box::pin(async {
            Err(review::DeliveryError::Conflict(
                "no recovery in this fixture".into(),
            ))
        })
    }
}

struct Rig {
    fixture: ToolFixture,
    forms: Forms,
    registry: Arc<Registry>,
    registration: Registration,
}

impl Rig {
    async fn new(mode: DecisionMode, asleep: bool) -> Self {
        let fixture = ToolFixture::new();
        let reviews = Reviews {
            service: review::Service::new(
                store::Service::new(fixture.authority.store.client()),
                Arc::new(Delivery),
            ),
            limit: 16,
        };
        let forms = Forms::new(fixture.authority.authority(), fixture.authority.publisher())
            .with_reviews(reviews);
        let autonomy = autonomy::Service::new(fixture.authority.store.client());
        let session = fixture.context().session_id;
        modes::answers(&autonomy, &session, mode).await;
        if asleep {
            autonomy.set_defer(&session, true).await.unwrap();
        }
        let registry = Arc::new(fixture.registry());
        let registration = registry
            .register(
                vec![(
                    "question".into(),
                    Arc::new(Question {
                        forms: forms.clone(),
                        policy: fixture.policy.clone(),
                    }),
                )],
                Options::direct(),
            )
            .unwrap();
        Self {
            fixture,
            forms,
            registry,
            registration,
        }
    }

    fn spawn(&self) -> ycoding_core::exec::TaskHandle<Settlement> {
        let registry = self.registry.clone();
        let context = self.fixture.context();
        ycoding_core::exec::spawn(async move {
            registry
                .materialize(&[])
                .invoke("question", parse_json(INPUT).unwrap(), context)
                .await
                .unwrap()
        })
    }

    async fn pending(&self) -> form::Info {
        ycoding_core::exec::timeout(BOUND, async {
            loop {
                if let Some(pending) = self.forms.list(None).into_iter().next() {
                    return pending;
                }
                ycoding_core::exec::yield_now().await;
            }
        })
        .await
        .expect("question form was not created")
    }

    fn close(self) {
        drop(self.registration);
        self.fixture.cleanup();
    }
}

fn output(result: &Settlement) -> &JsonValue {
    &result
        .output
        .as_ref()
        .expect("tool did not succeed")
        .structured
}

fn find<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    let JsonValue::Object(value) = value else {
        panic!("not an object")
    };
    value.get(&key.into())
}

fn get<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    find(value, key).unwrap_or_else(|| panic!("missing {key}"))
}

fn first_field(value: &JsonValue) -> &JsonValue {
    let JsonValue::Array(fields) = get(get(value, "assessment"), "fields") else {
        panic!("fields is an array")
    };
    &fields[0]
}

fn string(text: &str) -> JsonValue {
    JsonValue::String(text.into())
}

fn message(result: &Settlement) -> String {
    match &result.result {
        llm::ToolResultValue::Text(JsonValue::String(text)) => text.to_utf8().unwrap(),
        other => panic!("unexpected tool result {other:?}"),
    }
}

#[compio::test]
async fn an_auto_answer_returns_its_via_and_unassessed_fields_without_confidence() {
    for asleep in [false, true] {
        let rig = Rig::new(modes::auto(true), asleep).await;
        let result = ycoding_core::exec::timeout(BOUND, rig.spawn())
            .await
            .unwrap()
            .unwrap();
        let out = output(&result);
        assert_contract(out);
        assert_eq!(get(out, "answers"), &parse_json(r#"[["Fast"]]"#).unwrap());
        assert_eq!(get(out, "automatic"), &JsonValue::Bool(true));
        assert_eq!(get(out, "via"), &string("auto-answer"));
        assert!(find(out, "confidence").is_none());
        assert_eq!(get(get(out, "assessment"), "mode"), &string("auto"));
        assert_eq!(get(first_field(out), "status"), &string("not_assessed"));
        assert!(find(out, "source").is_none() && find(out, "deferredItemID").is_none());
        assert_eq!(
            message(&result),
            r#"Questions answered: "Which plan?"="Fast". Continue with the recorded answers."#
        );
        assert!(rig.forms.list(None).is_empty());
        rig.close();
    }
}

#[compio::test]
async fn a_human_answer_returns_the_unassessed_field_without_automatic_markers() {
    let rig = Rig::new(modes::auto(false), false).await;
    let task = rig.spawn();
    let pending = rig.pending().await;
    rig.forms
        .reply(
            &pending.id,
            form::Answer::decode(&parse_json(r#"{"q0":"Careful"}"#).unwrap()).unwrap(),
        )
        .unwrap();
    let result = ycoding_core::exec::timeout(BOUND, task)
        .await
        .unwrap()
        .unwrap();
    let out = output(&result);
    assert_contract(out);
    assert_eq!(
        get(out, "answers"),
        &parse_json(r#"[["Careful"]]"#).unwrap()
    );
    for key in ["automatic", "via", "confidence", "source"] {
        assert!(find(out, key).is_none(), "{key}");
    }
    assert_eq!(get(first_field(out), "status"), &string("not_assessed"));
    assert!(message(&result).contains("Questions answered"));
    rig.close();
}

#[compio::test]
async fn a_coordinator_answer_under_manual_returns_its_source() {
    let rig = Rig::new(modes::auto(false), false).await;
    let task = rig.spawn();
    let pending = rig.pending().await;
    let fingerprint = rig.forms.snapshot(&pending.id).unwrap().fingerprint;
    let settled = rig
        .forms
        .reconsider(
            &pending.id,
            Reconsider {
                fingerprint,
                source: Source {
                    coordinator_session_id: ycoding_schema::session_id::SessionId::new(
                        "ses_native_coordinator",
                    )
                    .unwrap(),
                    group_id: Some("cgrp_native".into()),
                    rationale: "Careful fits the assigned scope.".into(),
                },
                decision: None,
                answer: Some(
                    form::Answer::decode(&parse_json(r#"{"q0":"Careful"}"#).unwrap()).unwrap(),
                ),
                confidence: Some(0.9),
                gate: Gate {
                    validate: Arc::new(|_| Box::pin(async { true })),
                    current: Arc::new(|| true),
                },
            },
        )
        .await
        .unwrap();
    assert!(settled.settled);
    let result = ycoding_core::exec::timeout(BOUND, task)
        .await
        .unwrap()
        .unwrap();
    let out = output(&result);
    assert_contract(out);
    assert_eq!(
        get(out, "answers"),
        &parse_json(r#"[["Careful"]]"#).unwrap()
    );
    assert_eq!(get(get(out, "source"), "kind"), &string("coordinator"));
    assert_eq!(get(get(out, "source"), "via"), &string("coordination"));
    assert_eq!(
        get(get(out, "source"), "confidence"),
        &JsonValue::Number(0.9)
    );
    assert!(find(out, "automatic").is_none());
    assert!(find(out, "assessment").is_some());
    assert_eq!(
        message(&result),
        r#"Questions answered: "Which plan?"="Careful". Continue with the recorded answers."#
    );
    rig.close();
}

fn contract() -> serde_json::Value {
    serde_json::from_str(include_str!("../src/tools/builtin/question.tool.json")).unwrap()
}

fn assert_contract(out: &JsonValue) {
    let validator = jsonschema::validator_for(&contract()["outputSchema"]).unwrap();
    let instance: serde_json::Value = serde_json::from_str(&stringify_json(out)).unwrap();
    assert!(validator.is_valid(&instance), "{instance}");
}

#[test]
fn the_advertised_contract_carries_every_canonical_field_and_rejects_unknown_ones() {
    let definition = contract();
    let properties = definition["outputSchema"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    assert_eq!(
        properties,
        BTreeSet::from([
            "answers",
            "automatic",
            "via",
            "confidence",
            "assessment",
            "source",
            "timedOutAfterSeconds",
            "deferredItemID",
            "reviewFull",
        ])
    );
    let output = jsonschema::validator_for(&definition["outputSchema"]).unwrap();
    let coordinated = serde_json::json!({"answers":[["Careful"]],"source":{"kind":"coordinator","coordinatorSessionID":"ses_coordinator","via":"coordination","confidence":0.9,"rationale":"Fits the scope."}});
    assert!(output.is_valid(&coordinated), "{coordinated}");
    assert!(!output.is_valid(&serde_json::json!({"answers":[[]],"unexpected":true})));
    assert!(!output.is_valid(&serde_json::json!({"answers":[[]],"via":"coordination"})));
    assert!(!output.is_valid(&serde_json::json!({"answers":[[]],"confidence":1.5})));
    assert!(!output.is_valid(&serde_json::json!({"answers":[[]],"automatic":true,"via":"yolo"})));
    let input = jsonschema::validator_for(&definition["inputSchema"]).unwrap();
    let prompt = |extra: serde_json::Value| {
        let mut prompt = serde_json::json!({"question":"Which plan?","header":"Plan","options":[]});
        prompt
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::json!({"questions":[prompt]})
    };
    assert!(input.is_valid(&prompt(serde_json::json!({"custom":false}))));
    assert!(!input.is_valid(&prompt(serde_json::json!({"custom":"no"}))));
    assert!(!input.is_valid(&prompt(serde_json::json!({"unexpected":true}))));
}

#[compio::test]
async fn a_prompt_with_custom_disabled_creates_a_field_that_forbids_typed_answers() {
    let rig = Rig::new(modes::auto(false), false).await;
    let registry = rig.registry.clone();
    let context = rig.fixture.context();
    let task = ycoding_core::exec::spawn(async move {
        registry
            .materialize(&[])
            .invoke(
                "question",
                parse_json(r#"{"questions":[{"header":"Plan","question":"Which plan?","custom":false,"options":[{"label":"Fast","description":"Ship now"}]}]}"#).unwrap(),
                context,
            )
            .await
            .unwrap()
    });
    let pending = rig.pending().await;
    let rejected = rig.forms.reply(
        &pending.id,
        form::Answer::decode(&parse_json(r#"{"q0":"Something else"}"#).unwrap()).unwrap(),
    );
    assert!(rejected.is_err());
    rig.forms
        .reply(
            &pending.id,
            form::Answer::decode(&parse_json(r#"{"q0":"Fast"}"#).unwrap()).unwrap(),
        )
        .unwrap();
    let result = ycoding_core::exec::timeout(BOUND, task)
        .await
        .unwrap()
        .unwrap();
    assert_contract(output(&result));
    rig.close();
}
