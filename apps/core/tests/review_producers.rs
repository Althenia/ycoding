include!("policy_fixture.rs");
#[path = "decision_support/mod.rs"]
mod modes;

use std::sync::{Arc, Mutex};
use ycoding_core::{
    process::guardrails::{self, CustomLayer, Guardrails, Input, Limits, Settings},
    session::{
        autonomy,
        review::{
            ChildAnswer, DecideInput, Delivery, DeliveryError, DeliveryFuture, FingerprintInput,
            RecoveryResolution, Service as ReviewService, fingerprint, prompt_id,
        },
        store,
    },
    tools::policy::{
        Effect, Reviews,
        forms::Forms,
        permissions::{self, Permissions},
        questions::{self, Admission, Questions},
    },
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, form, guardrail, parse_json, permission, question,
    session,
    session_id::SessionId,
    session_review::{Decision, Item, Kind, Payload, Reason},
};
use ycoding_store::{KeyPart, session::PendingTable, tuple_key};

const WORKDIR: &str = "/workspace/project";

#[derive(Default)]
struct Woken(Mutex<Vec<session::Id>>);

impl Delivery for Woken {
    fn wake(&self, session_id: &session::Id) {
        self.0.lock().unwrap().push(session_id.clone());
    }
    fn answer_child<'a>(&'a self, _: ChildAnswer) -> DeliveryFuture<'a> {
        Box::pin(async { Err(DeliveryError::Conflict("no child in this fixture".into())) })
    }
    fn resolve_recovery<'a>(&'a self, _: RecoveryResolution) -> DeliveryFuture<'a> {
        Box::pin(async {
            Err(DeliveryError::Conflict(
                "no recovery in this fixture".into(),
            ))
        })
    }
}

struct Harness {
    fixture: Fixture,
    reviews: ReviewService,
    autonomy: autonomy::Service,
}

fn harness() -> Harness {
    let fixture = Fixture::default();
    let client = fixture.store.client();
    Harness {
        reviews: ReviewService::new(
            store::Service::new(client.clone()),
            Arc::new(Woken::default()),
        ),
        autonomy: autonomy::Service::new(client),
        fixture,
    }
}

impl Harness {
    fn reviews(&self, limit: usize) -> Reviews {
        Reviews {
            service: self.reviews.clone(),
            limit,
        }
    }
    fn questions(&self, limit: usize) -> Questions {
        Questions::new(self.fixture.authority(), self.fixture.publisher())
            .with_reviews(self.reviews(limit))
    }
    fn forms(&self, limit: usize) -> Forms {
        Forms::new(self.fixture.authority(), self.fixture.publisher())
            .with_reviews(self.reviews(limit))
    }
    fn permissions(&self, limit: usize) -> Permissions {
        self.fixture
            .permissions()
            .with_reviews(self.reviews(limit), WORKDIR.into())
    }
    fn guardrails(&self, limit: usize) -> Guardrails {
        Guardrails::new(
            self.fixture.authority(),
            settings(),
            self.fixture.publisher(),
        )
        .with_reviews(self.reviews(limit))
    }
    fn events(&self, kind: &str) -> Vec<JsonValue> {
        self.fixture
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event.type_ == kind)
            .map(|event| event.data.clone())
            .collect()
    }
    fn items(&self, session: &SessionId) -> Vec<Item> {
        self.reviews.list(session).unwrap()
    }
    async fn decide(&self, session: &SessionId, item: &Item, decision: &str) {
        self.reviews
            .decide(DecideInput {
                session_id: session.clone(),
                item_id: item.deferral.item_id.clone(),
                decision: Decision::decode(&parse_json(decision).unwrap()).unwrap(),
                now: 20,
            })
            .await
            .unwrap();
    }
}

fn settings() -> Settings {
    let ask_git = guardrail::Rule::decode(
        &parse_json(
            r#"{"id":"custom.git","source":"custom","decision":"ask","actions":["shell"],"resources":["*git reset --hard*","*git clean*","*touch /outside/*"],"reason":"Synthetic review","priority":0}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let deny_root = guardrail::Rule::decode(
        &parse_json(
            r#"{"id":"custom.root_delete","source":"custom","decision":"deny","actions":["shell"],"resources":["rm -rf /"],"reason":"Root deletion denied","priority":10}"#,
        )
        .unwrap(),
    )
    .unwrap();
    Settings {
        workdir: WORKDIR.into(),
        custom: Arc::new(move || {
            vec![CustomLayer {
                rules: vec![ask_git.clone(), deny_root.clone()],
                invalid_files: vec![],
            }]
        }),
        enabled: true,
        limits: Limits::default(),
    }
}

fn question(session: &SessionId, id: &str, options: &str) -> question::Request {
    question::Request::decode(
        &parse_json(&format!(
            r#"{{"id":"{id}","sessionID":"{}","questions":[{{"header":"Plan","question":"Which plan?","options":{options}}}]}}"#,
            text(session.as_lossless())
        ))
        .unwrap(),
    )
    .unwrap()
}

fn form(session: &SessionId, id: &str) -> form::Info {
    form::Info::decode(
        &parse_json(&format!(
            r#"{{"id":"{id}","sessionID":"{}","title":"Evidence","fields":[{{"key":"text","type":"string","required":true,"default":"Suggested"}}]}}"#,
            text(session.as_lossless())
        ))
        .unwrap(),
    )
    .unwrap()
}

fn request(session: &SessionId, id: &str, resource: &str) -> permission::Request {
    permission::Request {
        id: permission::Id::new(id).unwrap(),
        session_id: session.clone(),
        action: "edit".into(),
        resources: vec![resource.into()],
        save: Some(vec![resource.into()]),
        metadata: None,
        source: None,
        escalation: None,
        coordination_escalation: None,
        root_session_id: None,
        created: None,
    }
}

fn shell(session: &SessionId, command: &str) -> Input {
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

fn text(value: &LosslessString) -> String {
    value.to_utf8().unwrap()
}

fn field(value: &JsonValue, key: &str) -> Option<JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(&key.into()).cloned(),
        _ => None,
    }
}

fn admitted(harness: &Harness, item: &Item) -> bool {
    harness
        .fixture
        .store
        .snapshot()
        .unwrap()
        .get::<PendingTable>(&tuple_key(&[KeyPart::String(
            prompt_id(&item.deferral.item_id).as_lossless(),
        )]))
        .unwrap()
        .is_some()
}

async fn asleep(harness: &Harness, session: &SessionId) {
    harness.autonomy.set_defer(session, true).await.unwrap();
}

#[compio::test]
async fn a_sleeping_question_without_auto_answer_defers_disabled_and_a_human_answer_is_admitted() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 2, false, None);
    let child = harness
        .fixture
        .session("ses_child", Some("ses_root"), 0, false, None);
    asleep(&harness, &root).await;
    let questions = harness.questions(16);
    let Admission::Pending(wait) = questions
        .ask(question(
            &child,
            "que_disabled",
            r#"[{"label":"A","description":"First"}]"#,
        ))
        .unwrap()
    else {
        panic!("a sleeping family must not answer without auto-answer");
    };
    let deferred = wait.await.unwrap().unwrap_err();
    let questions::Error::Deferred { item_id } = deferred else {
        panic!("expected a deferred question, got {deferred:?}");
    };
    assert!(questions.list().is_empty());
    let items = harness.items(&root);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].deferral.item_id, item_id);
    assert_eq!(
        (items[0].deferral.kind, items[0].deferral.reason),
        (Kind::Question, Reason::Disabled)
    );
    assert_eq!(text(items[0].session_id.as_lossless()), "ses_child");
    assert!(matches!(items[0].deferral.payload, Payload::Question(_)));
    let event = harness.events("question.deferred");
    assert_eq!(event.len(), 1);
    assert_eq!(
        field(&event[0], "itemID"),
        Some(JsonValue::String(item_id.as_lossless().clone()))
    );
    harness
        .decide(&root, &items[0], r#"{"kind":"question","answers":[["A"]]}"#)
        .await;
    assert!(admitted(&harness, &items[0]));
    assert!(harness.autonomy.get(&root).unwrap().is_deferred());
}

#[compio::test]
async fn a_sleeping_question_distinguishes_an_unavailable_helper_from_invalid_choices() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    modes::answers(&harness.autonomy, &root, modes::auto(true)).await;
    asleep(&harness, &root).await;
    let Admission::Pending(wait) = harness
        .questions(16)
        .ask(question(&root, "que_free", "[]"))
        .unwrap()
    else {
        panic!("an unavailable helper must not invent a free-text answer");
    };
    assert!(matches!(
        wait.await.unwrap(),
        Err(questions::Error::Deferred { .. })
    ));
    assert_eq!(harness.items(&root)[0].deferral.reason, Reason::Unavailable);

    let unsatisfiable = question::Request::decode(
        &parse_json(&format!(
            r#"{{"id":"que_invalid","sessionID":"{}","questions":[{{"header":"Plan","question":"Which plan?","options":[],"custom":false}}]}}"#,
            text(root.as_lossless())
        ))
        .unwrap(),
    )
    .unwrap();
    let Admission::Pending(wait) = harness.questions(16).ask(unsatisfiable).unwrap() else {
        panic!("unsatisfiable constraints must defer");
    };
    assert!(matches!(
        wait.await.unwrap(),
        Err(questions::Error::Deferred { .. })
    ));
    assert!(
        harness
            .items(&root)
            .iter()
            .any(|item| item.deferral.reason == Reason::InvalidRequest)
    );
}

#[compio::test]
async fn an_awake_question_waits_for_the_human_without_a_review_item() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    let questions = harness.questions(16);
    let Admission::Pending(_wait) = questions.ask(question(&root, "que_awake", "[]")).unwrap()
    else {
        panic!("an awake question without auto-answer waits");
    };
    assert_eq!(questions.list().len(), 1);
    assert!(harness.items(&root).is_empty());
    assert!(harness.events("question.deferred").is_empty());
}

#[compio::test]
async fn a_full_review_box_reports_the_limit_without_recording_a_question() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    asleep(&harness, &root).await;
    let questions = harness.questions(1);
    let Admission::Pending(first) = questions.ask(question(&root, "que_first", "[]")).unwrap()
    else {
        panic!("expected deferral")
    };
    assert!(matches!(
        first.await.unwrap(),
        Err(questions::Error::Deferred { .. })
    ));
    let Admission::Pending(second) = questions.ask(question(&root, "que_second", "[]")).unwrap()
    else {
        panic!("expected deferral attempt")
    };
    assert!(matches!(
        second.await.unwrap(),
        Err(questions::Error::ReviewFull { limit: 1 })
    ));
    assert_eq!(harness.items(&root).len(), 1);
    assert_eq!(harness.events("question.deferred").len(), 1);
}

#[compio::test]
async fn a_sleeping_required_free_text_form_answers_its_explicit_default_with_auto_answer_on() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    modes::answers(&harness.autonomy, &root, modes::auto(true)).await;
    asleep(&harness, &root).await;
    let forms = harness.forms(16);
    let info = form(&root, "frm_default");
    let state = forms.ask(info.clone()).unwrap().await.unwrap();
    let form::State::Answered(answer) = state else {
        panic!("expected the explicit default, got {state:?}");
    };
    assert_eq!(
        answer.0.get(&"text".into()),
        Some(&JsonValue::String("Suggested".into()))
    );
    assert!(forms.answered_automatically(&info.id).unwrap());
    assert!(harness.items(&root).is_empty());
    assert!(harness.events("form.deferred").is_empty());
}

#[compio::test]
async fn a_sleeping_required_free_text_form_without_a_helper_defers_under_auto() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    modes::answers(&harness.autonomy, &root, modes::auto(true)).await;
    asleep(&harness, &root).await;
    let forms = harness.forms(16);
    let info = form::Info::decode(
        &parse_json(&format!(
            r#"{{"id":"frm_free","sessionID":"{}","title":"Evidence","fields":[{{"key":"text","type":"string","required":true}}]}}"#,
            text(root.as_lossless())
        ))
        .unwrap(),
    )
    .unwrap();
    let state = forms.ask(info.clone()).unwrap().await.unwrap();
    assert!(matches!(state, form::State::Deferred { .. }));
    assert!(!forms.answered_automatically(&info.id).unwrap());
    assert_eq!(harness.items(&root)[0].deferral.reason, Reason::Unavailable);
    assert_eq!(harness.events("form.deferred").len(), 1);
}

#[compio::test]
async fn a_sleeping_permission_ask_defers_and_a_once_grant_admits_one_identical_reissue() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    asleep(&harness, &root).await;
    let permissions = harness.permissions(16);
    let error = permissions
        .assert(request(&root, "per_first", "outside.txt"), None)
        .await
        .unwrap_err();
    let permissions::Error::Deferred { item_id } = error else {
        panic!("expected deferral, got {error:?}");
    };
    assert!(permissions.list().is_empty());
    let item = harness.items(&root).remove(0);
    assert_eq!(item.deferral.item_id, item_id);
    let Payload::Permission(payload) = &item.deferral.payload else {
        panic!("expected a permission payload");
    };
    assert_eq!(
        payload.fingerprint,
        fingerprint(&FingerprintInput {
            action: "edit".into(),
            resources: vec!["outside.txt".into()],
            workdir: WORKDIR.into(),
            rule_ids: vec![],
            metadata: None,
        })
    );
    assert_eq!(harness.events("permission.deferred").len(), 1);
    harness
        .decide(&root, &item, r#"{"kind":"permission","reply":"once"}"#)
        .await;
    assert!(matches!(
        permissions
            .assert(request(&root, "per_changed", "other.txt"), None)
            .await,
        Err(permissions::Error::Deferred { .. })
    ));
    permissions
        .assert(request(&root, "per_again", "outside.txt"), None)
        .await
        .unwrap();
    assert!(matches!(
        permissions
            .assert(request(&root, "per_third", "outside.txt"), None)
            .await,
        Err(permissions::Error::Deferred { .. })
    ));
}

#[compio::test]
async fn permission_auto_approval_and_awake_asks_do_not_defer() {
    let harness = harness();
    let automatic = harness.fixture.session("ses_auto", None, 1, false, None);
    let awake = harness.fixture.session("ses_awake", None, 0, false, None);
    asleep(&harness, &automatic).await;
    let permissions = harness.permissions(16);
    permissions
        .assert(request(&automatic, "per_auto", "outside.txt"), None)
        .await
        .unwrap();
    let admission = permissions
        .ask(request(&awake, "per_awake", "outside.txt"), None)
        .unwrap();
    assert_eq!(admission.effect, Effect::Ask);
    assert_eq!(permissions.list().len(), 1);
    assert!(harness.items(&automatic).is_empty() && harness.items(&awake).is_empty());
}

#[cfg(unix)]
#[compio::test]
async fn deferred_always_reuses_only_the_selected_command_after_service_recreation() {
    let h = harness();
    let root = h.fixture.session("ses_root", None, 0, false, None);
    let other = h.fixture.session("ses_outside", None, 0, false, None);
    asleep(&h, &root).await;
    h.fixture.rules.lock().unwrap().push(permission::Rule {
        action: "shell".into(),
        resource: "*".into(),
        effect: permission::Effect("ask".into()),
    });
    let command = |id, line| {
        let (resources, save) =
            ycoding_core::tools::policy::shell_targets_for_platform(line, false);
        permission::Request {
            action: "shell".into(),
            resources,
            save: Some(save),
            ..request(&root, id, line)
        }
    };
    let original = "touch /outside/one";
    let variant = "touch /outside/two -c";
    assert!(matches!(
        h.permissions(16)
            .assert(command("per_a", original), None)
            .await,
        Err(permissions::Error::Deferred { .. })
    ));
    let item = h.items(&root).remove(0);
    h.decide(&root, &item, r#"{"kind":"permission","reply":"always"}"#)
        .await;
    h.permissions(16)
        .assert(command("per_b", variant), None)
        .await
        .unwrap();
    let g = h.guardrails(16);
    let pending = g.assert(shell(&root, original)).unwrap();
    assert!(matches!(
        pending.wait.unwrap().await.unwrap(),
        Err(guardrails::Error::Deferred { .. })
    ));
    let item = h.items(&root).remove(0);
    h.decide(&root, &item, r#"{"kind":"guardrail","reply":"always"}"#)
        .await;
    let next = h.guardrails(16);
    assert_eq!(
        next.evaluate(&shell(&root, variant)).unwrap().effect,
        Effect::Allow
    );
    assert_eq!(
        next.evaluate(&shell(&other, variant)).unwrap().effect,
        Effect::Ask
    );
    assert_eq!(
        next.evaluate(&shell(&root, "git clean -n")).unwrap().effect,
        Effect::Ask
    );
    assert_eq!(
        next.evaluate(&shell(&root, "touch /outside/one && cat two"))
            .unwrap()
            .effect,
        Effect::Ask
    );
    assert_eq!(
        next.evaluate(&shell(&root, "rm -rf /")).unwrap().effect,
        Effect::Deny
    );
    assert!(h.items(&root).is_empty());
    assert_eq!(h.events("guardrail.deferred").len(), 1);
    assert_eq!(h.events("permission.deferred").len(), 1);
}

#[compio::test]
async fn a_sleeping_guardrail_review_defers_redacted_and_grants_one_identical_reissue() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    asleep(&harness, &root).await;
    let guardrails = harness.guardrails(16);
    let command = "TOKEN=synthetic-secret git reset --hard";
    let admission = guardrails.assert(shell(&root, command)).unwrap();
    assert!(admission.request.is_some());
    let error = admission
        .wait
        .unwrap()
        .await
        .unwrap()
        .err()
        .expect("a sleeping review must defer");
    let guardrails::Error::Deferred { item_id, .. } = error else {
        panic!("expected deferral, got {error:?}");
    };
    let item = harness.items(&root).remove(0);
    assert_eq!(item.deferral.item_id, item_id);
    assert_eq!(
        (item.deferral.kind, item.deferral.reason),
        (Kind::Guardrail, Reason::Disabled)
    );
    let Payload::Guardrail(payload) = &item.deferral.payload else {
        panic!("expected a guardrail payload");
    };
    assert!(!payload.hard_review);
    assert_eq!(
        payload.resources,
        vec![LosslessString::from("TOKEN=[redacted] git reset --hard")]
    );
    assert!(!format!("{:?}", harness.items(&root)).contains("synthetic-secret"));
    assert_eq!(
        payload.fingerprint,
        fingerprint(&FingerprintInput {
            action: "shell".into(),
            resources: vec![command.into()],
            workdir: WORKDIR.into(),
            rule_ids: payload.rule_ids.clone(),
            metadata: None,
        })
    );
    assert!(guardrails.for_session(&root).unwrap().is_empty());
    assert_eq!(harness.events("guardrail.deferred").len(), 1);
    harness
        .decide(&root, &item, r#"{"kind":"guardrail","reply":"once"}"#)
        .await;
    let granted = guardrails.assert(shell(&root, command)).unwrap();
    assert_eq!(granted.effect, Effect::Allow);
    granted.reservation.unwrap().release();
    let again = guardrails.assert(shell(&root, command)).unwrap();
    assert!(matches!(
        again.wait.unwrap().await.unwrap(),
        Err(guardrails::Error::Deferred { .. })
    ));
    assert!(guardrails.assert(shell(&root, "rm -rf /")).is_err());
    assert_eq!(harness.items(&root).len(), 1);
}

#[compio::test]
async fn manual_guardrail_reviews_reach_the_human_and_auto_approves_awake_or_asleep() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    let automatic = harness
        .fixture
        .session("ses_automatic", None, 2, false, None);
    let guardrails = harness.guardrails(16);
    let admission = guardrails.assert(shell(&root, "git reset --hard")).unwrap();
    assert_eq!(admission.effect, Effect::Ask);
    assert_eq!(guardrails.for_session(&root).unwrap().len(), 1);
    let ordinary = "touch /outside/review-note";
    let approved = guardrails.assert(shell(&automatic, ordinary)).unwrap();
    assert_eq!(approved.effect, Effect::Allow);
    approved.reservation.unwrap().release();
    asleep(&harness, &automatic).await;
    let sleeping = guardrails.assert(shell(&automatic, ordinary)).unwrap();
    assert_eq!(sleeping.effect, Effect::Allow);
    sleeping.reservation.unwrap().release();
    assert!(harness.items(&root).is_empty());
    assert!(harness.items(&automatic).is_empty());
}

#[compio::test]
async fn a_full_review_box_declines_a_sleeping_guardrail_review_without_recording_it() {
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    asleep(&harness, &root).await;
    let guardrails = harness.guardrails(1);
    let first = guardrails.assert(shell(&root, "git reset --hard")).unwrap();
    assert!(matches!(
        first.wait.unwrap().await.unwrap(),
        Err(guardrails::Error::Deferred { .. })
    ));
    let second = guardrails.assert(shell(&root, "git clean -fdx")).unwrap();
    assert!(matches!(
        second.wait.unwrap().await.unwrap(),
        Err(guardrails::Error::ReviewFull { limit: 1 })
    ));
    assert_eq!(harness.items(&root).len(), 1);
    assert!(guardrails.for_session(&root).unwrap().is_empty());
}

#[compio::test]
async fn sleep_entry_converts_every_pending_request_beyond_the_cap_and_settles_waiters_as_deferred()
{
    let harness = harness();
    let root = harness.fixture.session("ses_root", None, 0, false, None);
    let child = harness
        .fixture
        .session("ses_child", Some("ses_root"), 0, false, None);
    let questions = harness.questions(1);
    let forms = harness.forms(1);
    let permissions = harness.permissions(1);
    let guardrails = harness.guardrails(1);
    let Admission::Pending(question_wait) =
        questions.ask(question(&root, "que_pending", "[]")).unwrap()
    else {
        panic!("awake question waits")
    };
    let form_wait = forms.ask(form(&child, "frm_pending")).unwrap();
    let created = forms.create(form(&root, "frm_created")).unwrap();
    let permission_wait = permissions
        .ask(request(&child, "per_pending", "outside.txt"), None)
        .unwrap()
        .wait
        .unwrap();
    let guardrail_wait = guardrails
        .assert(shell(&root, "git reset --hard"))
        .unwrap()
        .wait
        .unwrap();
    asleep(&harness, &root).await;
    assert_eq!(questions.defer_pending(&root).await.unwrap(), 1);
    assert_eq!(forms.defer_pending(&child).await.unwrap(), 1);
    assert_eq!(forms.defer_pending(&root).await.unwrap(), 0);
    assert_eq!(permissions.defer_pending(&child).await.unwrap(), 1);
    assert_eq!(guardrails.defer_pending(&root).await.unwrap(), 1);
    assert!(matches!(
        question_wait.await.unwrap(),
        Err(questions::Error::Deferred { .. })
    ));
    assert!(matches!(
        form_wait.await.unwrap(),
        form::State::Deferred { .. }
    ));
    assert!(matches!(
        permission_wait.await.unwrap(),
        Err(permissions::Error::Deferred { .. })
    ));
    assert!(matches!(
        guardrail_wait.await.unwrap(),
        Err(guardrails::Error::Deferred { .. })
    ));
    let items = harness.items(&root);
    assert_eq!(items.len(), 4);
    assert!(
        items
            .iter()
            .all(|item| item.deferral.reason == Reason::DeferEntry)
    );
    assert_eq!(
        items
            .iter()
            .map(|item| item.deferral.kind)
            .collect::<Vec<_>>(),
        [
            Kind::Question,
            Kind::Question,
            Kind::Permission,
            Kind::Guardrail
        ]
    );
    assert!(questions.list().is_empty() && permissions.list().is_empty());
    assert_eq!(
        forms
            .list(None)
            .iter()
            .map(|info| info.id.clone())
            .collect::<Vec<_>>(),
        [created.id]
    );
    assert!(guardrails.for_session(&root).unwrap().is_empty());
    assert_eq!(questions.defer_pending(&root).await.unwrap(), 0);
    for enabled in [false, true] {
        harness.autonomy.set_defer(&root, enabled).await.unwrap();
        assert_eq!(harness.items(&root), items);
        assert!(items.iter().all(|item| !admitted(&harness, item)));
        assert!(questions.list().is_empty() && permissions.list().is_empty());
        assert!(guardrails.for_session(&root).unwrap().is_empty());
    }
    harness
        .decide(
            &root,
            &items[0],
            r#"{"kind":"question","answers":[["Use plan A"]]}"#,
        )
        .await;
    assert!(admitted(&harness, &items[0]));
    assert_eq!(harness.items(&root), items[1..]);
}

#[test]
fn guardrails_enabled_reflects_configuration() {
    let harness = harness();
    assert!(harness.guardrails(16).enabled());
}

fn boolean_form(session: &SessionId, id: &str) -> form::Info {
    form::Info::decode(
        &parse_json(&format!(
            r#"{{"id":"{id}","sessionID":"{}","title":"Choose","fields":[{{"key":"proceed","type":"boolean","required":true}}]}}"#,
            text(session.as_lossless())
        )).unwrap(),
    ).unwrap()
}

#[compio::test]
async fn sleeping_auto_answers_questions_and_forms_with_original_values_without_a_review() {
    let harness = harness();
    let root = harness
        .fixture
        .session("ses_auto_answers", None, 0, false, None);
    modes::answers(&harness.autonomy, &root, modes::auto(true)).await;
    asleep(&harness, &root).await;
    let questions = harness.questions(16);
    let Admission::Answered(answers) = questions
        .ask(question(
            &root,
            "que_auto",
            r#"[{"label":"TOKEN=alpha-secret (Recommended)","description":"First"},{"label":"Safe","description":"Second"}]"#,
        ))
        .unwrap()
    else {
        panic!("Auto answers at ask time")
    };
    assert_eq!(
        answers,
        vec![vec![LosslessString::from(
            "TOKEN=alpha-secret (Recommended)"
        )]]
    );
    let forms = harness.forms(16);
    let info = form::Info::decode(&parse_json(&format!(
        r#"{{"id":"frm_auto","sessionID":"{}","title":"Choose","fields":[{{"key":"proceed","type":"boolean","required":true,"default":true}}]}}"#,
        text(root.as_lossless()),
    )).unwrap()).unwrap();
    assert_eq!(
        forms.ask(info.clone()).unwrap().await.unwrap(),
        form::State::Answered(
            form::Answer::decode(&parse_json(r#"{"proceed":true}"#).unwrap()).unwrap()
        )
    );
    assert!(harness.items(&root).is_empty());
    assert_eq!(harness.events("form.replied").len(), 1);
}

#[compio::test]
async fn sleeping_manual_forms_defer_without_answering() {
    let harness = harness();
    let root = harness.fixture.session("ses_manual", None, 0, false, None);
    asleep(&harness, &root).await;
    let forms = harness.forms(16);
    let wait = forms.ask(boolean_form(&root, "frm_manual")).unwrap();
    assert!(matches!(wait.await.unwrap(), form::State::Deferred { .. }));
    assert_eq!(harness.items(&root)[0].deferral.reason, Reason::Disabled);
    assert!(harness.events("form.replied").is_empty());
}
