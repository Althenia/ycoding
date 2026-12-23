include!("policy_fixture.rs");

#[path = "autonomy_support/mod.rs"]
mod support;

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    coordination::{
        self, Service,
        decisions::{CoordinationDecisions, Options as DecisionOptions, Services, id_text},
        runtime::{
            Decision, DecisionActor, DecisionEscalateInput, DecisionEscalateResult,
            DecisionOutcome, DecisionResult, Decisions, Delegation, EscalateOutcome,
            EscalationTarget, EvaluateInput, Future, Options, Pending, PendingInput, RequestDetail,
            Runtime, SendInput,
        },
    },
    event_feed::Feed,
    job,
    process::guardrails::{CustomLayer, Guardrails, Input as GuardrailInput, Limits, Settings},
    session::{
        execution::{Execution as SessionExecution, Locations, Runner},
        orchestration::{Execution as OrchestrationExecution, Service as Orchestration},
        run_coordinator::{DrainRequest, Outcome, RunFuture},
        store::Service as SessionStore,
    },
    tools::{
        builtin::project::Project,
        context::Context,
        policy::{forms::Forms, permissions::Error as PermissionError},
        registry::Tool,
    },
};
use ycoding_schema::{
    DomainDecode, DomainEncode, JsonValue, LosslessString, ObjectEncoder, coordination as c, form,
    guardrail, parse_json, permission, session, session_delivery::Delivery, session_id::SessionId,
    session_message, stringify_json,
};
use ycoding_store::{
    KeyPart,
    session::{Document, NewEvent, Notification, NotificationTable, SessionTable, Task, TaskTable},
    tuple_key,
};

const BOUND: Duration = Duration::from_secs(10);
const OUTSIDE: &str = "touch /outside/private-target";
const HARD: &str = "git reset --hard";
const CUSTOM: &str = "touch custom-target";

async fn until(condition: impl Fn() -> bool) {
    ycoding_core::exec::timeout(BOUND, async {
        while !condition() {
            ycoding_core::exec::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition holds");
}

fn sid(value: &str) -> session::Id {
    session::Id::new(value).unwrap()
}

fn rule(action: &str, resource: &str, effect: &str) -> permission::Rule {
    permission::Rule {
        action: action.into(),
        resource: resource.into(),
        effect: permission::Effect(effect.into()),
    }
}

fn reason(result: &DecisionResult) -> Option<String> {
    result
        .reason
        .as_ref()
        .and_then(|reason| reason.to_utf8().ok())
}

fn via(result: &DecisionResult) -> Option<String> {
    result.via.as_ref().and_then(|via| via.to_utf8().ok())
}

fn guardrail_settings() -> Settings {
    let custom_rule = guardrail::Rule::decode(
        &ObjectEncoder::new()
            .field("id", "custom.owner-chain")
            .field("source", "custom")
            .field("decision", &guardrail::RuleDecision::Ask)
            .field("actions", &vec![LosslessString::from("shell")])
            .field("resources", &vec![LosslessString::from(CUSTOM)])
            .field("reason", "Synthetic custom review")
            .field("priority", &0.0)
            .finish(),
    )
    .unwrap();
    let destructive_rule = guardrail::Rule::decode(
        &ObjectEncoder::new()
            .field("id", "destructive-git")
            .field("source", "custom")
            .field("decision", &guardrail::RuleDecision::Ask)
            .field("actions", &vec![LosslessString::from("shell")])
            .field("resources", &vec![LosslessString::from(HARD)])
            .field("reason", "Destructive git review")
            .field("priority", &0.0)
            .finish(),
    )
    .unwrap();
    let outside_rule = guardrail::Rule::decode(
        &ObjectEncoder::new()
            .field("id", "outside-repository")
            .field("source", "custom")
            .field("decision", &guardrail::RuleDecision::Ask)
            .field("actions", &vec![LosslessString::from("shell")])
            .field("resources", &vec![LosslessString::from(OUTSIDE)])
            .field("reason", "Outside repository review")
            .field("priority", &0.0)
            .finish(),
    )
    .unwrap();
    Settings {
        workdir: "/workspace/project".into(),
        custom: Arc::new(move || {
            vec![CustomLayer {
                rules: vec![
                    custom_rule.clone(),
                    destructive_rule.clone(),
                    outside_rule.clone(),
                ],
                invalid_files: vec![],
            }]
        }),
        enabled: true,
        limits: Limits::default(),
    }
}

struct Chain {
    fixture: Fixture,
    permissions: ycoding_core::tools::policy::permissions::Permissions,
    guardrails: Guardrails,
    forms: Forms,
    decisions: CoordinationDecisions,
    group: c::GroupId,
    master: SessionId,
    member: SessionId,
}

async fn chain(modes: [&str; 3]) -> Chain {
    let fixture = Fixture::default();
    fixture
        .rules
        .lock()
        .unwrap()
        .extend([rule("shell", "*", "ask"), rule("edit", "*", "ask")]);
    let master = fixture.session_with("ses_master", None, ["manual"; 3], false, None);
    let member = fixture.session_with("ses_member", None, modes, false, None);
    let client = fixture.store.client();
    let coordination = Service::new(client.clone(), Feed::attach(&client));
    let group = coordination
        .create(c::CreateInput {
            name: "Owner chain".into(),
            master_session_id: master.clone(),
            member_session_ids: vec![member.clone()],
            outcome: None,
        })
        .await
        .unwrap();
    coordination.activate(&group.id).unwrap();
    let permissions = fixture.permissions();
    let guardrails = Guardrails::new(
        fixture.authority(),
        guardrail_settings(),
        fixture.publisher(),
    );
    let forms = Forms::new(fixture.authority(), fixture.publisher());
    let services = Services {
        permissions: permissions.clone(),
        forms: forms.clone(),
        guardrails: guardrails.clone(),
        lease: Arc::new(()),
        is_current: Arc::new(|| true),
    };
    let decisions = CoordinationDecisions::new(DecisionOptions {
        coordination,
        settings: Arc::new(|| {
            Box::pin(async {
                Ok(c::Settings {
                    enabled: true,
                    categories: vec![
                        c::RequestKind::Permission,
                        c::RequestKind::Review,
                        c::RequestKind::Question,
                    ],
                    actions: None,
                    resources: None,
                    expires_at: None,
                })
            })
        }),
        services: Arc::new(move |_| {
            let services = services.clone();
            Box::pin(async move { Ok(Some(services)) })
        }),
        now: None,
    });
    Chain {
        fixture,
        permissions,
        guardrails,
        forms,
        decisions,
        group: group.id,
        master,
        member,
    }
}

impl Chain {
    fn input(
        &self,
        kind: c::RequestKind,
        request_id: LosslessString,
        fingerprint: LosslessString,
    ) -> EvaluateInput {
        EvaluateInput {
            group_id: self.group.clone(),
            coordinator_session_id: self.master.clone(),
            target_session_id: self.member.clone(),
            descendant_session_ids: vec![],
            request_id,
            kind,
            fingerprint,
            rationale: "Assigned routine work.".into(),
            confidence: None,
            answer: None,
            decision: None,
        }
    }

    async fn ask(
        &self,
        id: &str,
        action: &str,
        resource: &str,
        metadata: Option<&str>,
    ) -> (
        permission::Id,
        LosslessString,
        ycoding_core::exec::TaskHandle<Result<(), PermissionError>>,
    ) {
        let request = permission::Request {
            id: permission::Id::new(id).unwrap(),
            session_id: self.member.clone(),
            action: action.into(),
            resources: vec![resource.into()],
            save: None,
            metadata: metadata.map(|text| match parse_json(text).unwrap() {
                JsonValue::Object(object) => object,
                _ => unreachable!(),
            }),
            source: None,
            escalation: None,
            coordination_escalation: None,
            root_session_id: None,
            created: None,
        };
        let id = request.id.clone();
        let waiting = ycoding_core::exec::spawn({
            let permissions = self.permissions.clone();
            async move { permissions.assert(request, None).await }
        });
        until(|| self.permissions.snapshot(&id).is_some()).await;
        let fingerprint = self.permissions.snapshot(&id).unwrap().fingerprint;
        (id, fingerprint, waiting)
    }

    async fn permission(
        &self,
        id: &permission::Id,
        fingerprint: LosslessString,
        decision: Option<Decision>,
    ) -> DecisionResult {
        let mut input = self.input(c::RequestKind::Permission, id_text(id), fingerprint);
        input.decision = decision;
        self.decisions.evaluate(input).await.unwrap()
    }
}

async fn joined(
    waiting: ycoding_core::exec::TaskHandle<Result<(), PermissionError>>,
) -> Result<(), PermissionError> {
    ycoding_core::exec::timeout(BOUND, waiting)
        .await
        .unwrap()
        .unwrap()
}

#[compio::test]
async fn owner_approval_settles_any_member_permission_once_under_manual_permissions() {
    let chain = chain(["manual", "manual", "manual"]).await;
    for (id, resource) in [
        ("per_python", "python script.py"),
        ("per_push", "git push origin main"),
        ("per_curl", "curl -X POST https://example.invalid/hook"),
    ] {
        let (id, fingerprint, waiting) = chain.ask(id, "shell", resource, None).await;
        let result = chain.permission(&id, fingerprint, None).await;
        assert_eq!(
            result.outcome,
            DecisionOutcome::Allowed,
            "{resource}: {result:?}"
        );
        assert!(result.settled, "{resource}");
        assert_eq!(via(&result).as_deref(), Some("coordination"), "{resource}");
        assert!(joined(waiting).await.is_ok(), "{resource}");
        assert!(chain.permissions.snapshot(&id).is_none(), "{resource}");
    }
}

#[compio::test]
async fn owner_decline_settles_an_explicit_decision_request_under_manual_permissions() {
    let chain = chain(["manual", "manual", "manual"]).await;
    let (id, fingerprint, waiting) = chain
        .ask(
            "per_explicit",
            "edit",
            "src/a.rs",
            Some(r#"{"requireExplicitDecision":true}"#),
        )
        .await;
    let result = chain
        .permission(&id, fingerprint, Some(Decision::Decline))
        .await;
    assert_eq!(result.outcome, DecisionOutcome::Denied, "{result:?}");
    assert!(result.settled);
    assert_eq!(via(&result).as_deref(), Some("coordination"));
    let Err(PermissionError::Corrected(feedback)) = joined(waiting).await else {
        panic!("a coordinator decline is delivered as corrective feedback")
    };
    assert!(
        feedback
            .to_utf8()
            .unwrap()
            .contains("Assigned routine work.")
    );
}

#[compio::test]
async fn owner_decline_is_respected_when_a_pending_request_switches_to_yolo() {
    let chain = chain(["manual", "manual", "manual"]).await;
    let (id, fingerprint, waiting) = chain
        .ask("per_yolo_decline", "edit", "src/a.rs", None)
        .await;
    chain.fixture.session_with(
        "ses_member",
        None,
        ["auto", "manual", "manual"],
        false,
        None,
    );
    let result = chain
        .permission(&id, fingerprint, Some(Decision::Decline))
        .await;
    assert_eq!(result.outcome, DecisionOutcome::Denied, "{result:?}");
    assert!(joined(waiting).await.is_err());
}

#[compio::test]
async fn owner_approval_never_overrides_a_deny_rule_current_at_settlement() {
    let chain = chain(["manual", "manual", "manual"]).await;
    let (id, fingerprint, waiting) = chain.ask("per_denied", "shell", "bun test", None).await;
    chain
        .fixture
        .rules
        .lock()
        .unwrap()
        .push(rule("shell", "*", "deny"));
    let result = chain.permission(&id, fingerprint, None).await;
    assert_eq!(result.outcome, DecisionOutcome::Denied, "{result:?}");
    assert!(result.settled);
    assert_eq!(via(&result).as_deref(), Some("permission-rules"));
    assert!(joined(waiting).await.is_err());
}

async fn review(
    chain: &Chain,
    command: &str,
) -> (
    LosslessString,
    LosslessString,
    ycoding_core::tools::policy::Wait<
        Result<
            ycoding_core::process::guardrails::Reservation,
            ycoding_core::process::guardrails::Error,
        >,
    >,
) {
    let admission = chain
        .guardrails
        .assert(GuardrailInput {
            session_id: chain.member.clone(),
            action: "shell".into(),
            resources: vec![command.into()],
            metadata: None,
            skip_review: false,
            holder: None,
            source: None,
        })
        .unwrap();
    let request = admission.request.expect("the command is reviewed");
    let fingerprint = chain
        .guardrails
        .request_snapshot(&chain.member, &request.id)
        .unwrap()
        .unwrap()
        .fingerprint;
    (id_text(&request.id), fingerprint, admission.wait.unwrap())
}

#[compio::test]
async fn owner_settles_an_outside_repository_review_under_manual_guardrails() {
    let chain = chain(["manual", "manual", "manual"]).await;
    let (id, fingerprint, wait) = review(&chain, OUTSIDE).await;
    let pending = chain
        .decisions
        .pending(PendingInput {
            group_id: chain.group.clone(),
            coordinator_session_id: chain.master.clone(),
            target_session_id: chain.member.clone(),
            descendant_session_ids: vec![],
            limit: None,
        })
        .await
        .unwrap();
    let RequestDetail::Review { delegation, .. } = &pending[0].detail else {
        panic!("the pending item is the review")
    };
    assert_eq!(delegation, &Delegation::Routine);
    let result = chain
        .decisions
        .evaluate(chain.input(c::RequestKind::Review, id, fingerprint))
        .await
        .unwrap();
    assert_eq!(result.outcome, DecisionOutcome::Allowed, "{result:?}");
    assert!(result.settled);
    assert_eq!(via(&result).as_deref(), Some("coordination"));
    ycoding_core::exec::timeout(BOUND, wait)
        .await
        .unwrap()
        .unwrap()
        .expect("the approved review grants the action")
        .release();
}

#[compio::test]
async fn owner_decline_settles_a_review_under_manual_guardrails() {
    let chain = chain(["manual", "manual", "manual"]).await;
    let (id, fingerprint, wait) = review(&chain, OUTSIDE).await;
    let mut input = chain.input(c::RequestKind::Review, id, fingerprint);
    input.decision = Some(Decision::Decline);
    let result = chain.decisions.evaluate(input).await.unwrap();
    assert_eq!(result.outcome, DecisionOutcome::Denied, "{result:?}");
    assert!(result.settled);
    assert!(
        ycoding_core::exec::timeout(BOUND, wait)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
}

#[compio::test]
async fn explicit_owner_answer_settles_a_member_question_under_manual_answers_without_an_evaluator()
{
    let chain = chain(["manual", "manual", "manual"]).await;
    let info = form::Info::decode(
        &parse_json(
            r#"{"id":"frm_owner","sessionID":"ses_member","title":"Choose output format","fields":[{"key":"note","type":"string","required":true}]}"#,
        )
        .unwrap(),
    )
    .unwrap();
    let wait = chain.forms.ask(info.clone()).unwrap();
    let fingerprint = chain.forms.snapshot(&info.id).unwrap().fingerprint;
    let request_id = id_text(&info.id);
    let unanswered = chain
        .decisions
        .evaluate(chain.input(
            c::RequestKind::Question,
            request_id.clone(),
            fingerprint.clone(),
        ))
        .await
        .unwrap();
    assert_eq!(unanswered.outcome, DecisionOutcome::Escalated);
    assert_eq!(reason(&unanswered).as_deref(), Some("answer-required"));
    let mut input = chain.input(c::RequestKind::Question, request_id, fingerprint);
    input.answer =
        Some(form::Answer::decode(&parse_json(r#"{"note":"coordinator text"}"#).unwrap()).unwrap());
    let result = chain.decisions.evaluate(input).await.unwrap();
    assert_eq!(result.outcome, DecisionOutcome::Allowed, "{result:?}");
    assert!(result.settled);
    assert_eq!(via(&result).as_deref(), Some("coordination"));
    let state = ycoding_core::exec::timeout(BOUND, wait)
        .await
        .unwrap()
        .unwrap();
    assert!(
        stringify_json(&state.encode()).contains("coordinator text"),
        "{}",
        stringify_json(&state.encode())
    );
}

#[compio::test]
async fn owner_approval_settles_hard_and_custom_rule_reviews_under_manual_guardrails() {
    let chain = chain(["manual", "manual", "manual"]).await;
    for (command, expected_rule) in [(HARD, "destructive-git"), (CUSTOM, "custom.owner-chain")] {
        let (id, fingerprint, wait) = review(&chain, command).await;
        let pending = chain
            .decisions
            .pending(PendingInput {
                group_id: chain.group.clone(),
                coordinator_session_id: chain.master.clone(),
                target_session_id: chain.member.clone(),
                descendant_session_ids: vec![],
                limit: None,
            })
            .await
            .unwrap();
        let RequestDetail::Review {
            rule_ids,
            delegation,
            ..
        } = &pending[0].detail
        else {
            panic!("the pending item is the review")
        };
        assert_eq!(
            rule_ids,
            &vec![LosslessString::from(expected_rule)],
            "{command}"
        );
        assert_eq!(delegation, &Delegation::Routine, "{command}");
        let result = chain
            .decisions
            .evaluate(chain.input(c::RequestKind::Review, id, fingerprint))
            .await
            .unwrap();
        assert_eq!(
            result.outcome,
            DecisionOutcome::Allowed,
            "{command}: {result:?}"
        );
        assert!(result.settled, "{command}");
        assert_eq!(via(&result).as_deref(), Some("coordination"), "{command}");
        ycoding_core::exec::timeout(BOUND, wait)
            .await
            .unwrap()
            .unwrap()
            .expect("the approved review grants the action")
            .release();
    }
}

#[test]
fn coordinator_delegation_classes_encode_as_labels() {
    assert_eq!(
        Delegation::Routine.encode(),
        JsonValue::String("routine".into())
    );
    assert_eq!(
        Delegation::DeclineOnly.encode(),
        JsonValue::String("decline-only".into())
    );
}

#[compio::test]
async fn coordinators_cannot_edit_or_run_mutating_shell_commands() {
    let chain = chain(["manual", "manual", "manual"]).await;
    chain.fixture.rules.lock().unwrap().clear();
    chain
        .fixture
        .rules
        .lock()
        .unwrap()
        .push(rule("*", "*", "allow"));
    let assert = |action: &str, resource: &str| {
        let permissions = chain.permissions.clone();
        let request = permission::Request {
            id: permission::Id::new(format!("per_{}", resource.len()).as_str()).unwrap(),
            session_id: chain.master.clone(),
            action: action.into(),
            resources: vec![resource.into()],
            save: None,
            metadata: None,
            source: None,
            escalation: None,
            coordination_escalation: None,
            root_session_id: None,
            created: None,
        };
        async move { permissions.assert(request, None).await }
    };
    for (action, resource) in [("edit", "src/a.rs"), ("shell", "rm -f build/out.txt")] {
        let Err(PermissionError::Blocked { coordinator, .. }) = assert(action, resource).await
        else {
            panic!("{action} {resource} is denied to a coordinator")
        };
        assert!(coordinator, "{action} {resource}");
    }
    for command in [
        "git status",
        "ycoding api GET /api/session/ses_member",
        "gh run view 42",
        "! grep -q TODO notes.md",
    ] {
        assert!(assert("shell", command).await.is_ok(), "{command}");
    }
    assert!(
        chain
            .permissions
            .assert(
                permission::Request {
                    id: permission::Id::new("per_member_edit").unwrap(),
                    session_id: chain.member.clone(),
                    action: "edit".into(),
                    resources: vec!["src/a.rs".into()],
                    save: None,
                    metadata: None,
                    source: None,
                    escalation: None,
                    coordination_escalation: None,
                    root_session_id: None,
                    created: None,
                },
                None,
            )
            .await
            .is_ok(),
        "member Sessions keep their edit permissions"
    );
}

#[compio::test]
async fn a_restart_keeps_projects_active_and_a_user_pause_persists() {
    let fixture = Fixture::default();
    let master = fixture.session_with("ses_master", None, ["manual"; 3], false, None);
    let member = fixture.session_with("ses_member", None, ["manual"; 3], false, None);
    let client = fixture.store.client();
    let service = Service::new(client.clone(), Feed::attach(&client));
    let active = service
        .create(c::CreateInput {
            name: "Active".into(),
            master_session_id: master,
            member_session_ids: vec![member],
            outcome: None,
        })
        .await
        .unwrap();
    let restarted = Service::new(client.clone(), Feed::attach(&client));
    let group = restarted.get(&active.id).unwrap();
    assert!(group.active);
    assert_eq!(group.paused_reason, None);
    restarted.pause(&active.id).unwrap();
    let again = Service::new(client.clone(), Feed::attach(&client));
    let group = again.get(&active.id).unwrap();
    assert!(!group.active);
    assert_eq!(group.paused_reason, Some(c::PausedReason::Interrupted));
    again.activate(&active.id).unwrap();
    assert!(
        Service::new(client.clone(), Feed::attach(&client))
            .get(&active.id)
            .unwrap()
            .active
    );
}

#[derive(Default)]
struct Waits {
    pending: Mutex<BTreeMap<String, Vec<Pending>>>,
}

impl Waits {
    fn set(&self, target: &str, items: Vec<Pending>) {
        self.pending
            .lock()
            .unwrap()
            .insert(target.to_owned(), items);
    }
}

fn waiting(kind: c::RequestKind, id: &str) -> Pending {
    Pending {
        summary: c::PendingRequest {
            kind,
            request_id: id.into(),
            fingerprint: "fp_wait".into(),
            summary: "Synthetic pending request".into(),
            request_session_id: None,
        },
        detail: RequestDetail::Permission {
            request_id: id.into(),
            fingerprint: "fp_wait".into(),
            action: "shell".into(),
            resources: vec!["bun test".into()],
            delegation: Delegation::Routine,
            coordination_escalation: None,
            request_session_id: None,
        },
    }
}

struct Fake(Arc<Waits>);
impl Decisions for Fake {
    fn settings(&self) -> Future<'_, c::Settings> {
        Box::pin(async { Err(coordination::Error::refused("outside this fixture")) })
    }
    fn pending(&self, input: PendingInput) -> Future<'_, Vec<Pending>> {
        let items = self
            .0
            .pending
            .lock()
            .unwrap()
            .get(input.target_session_id.as_lossless().as_str().unwrap())
            .cloned()
            .unwrap_or_default();
        Box::pin(async move { Ok(items) })
    }
    fn evaluate(&self, _input: EvaluateInput) -> Future<'_, DecisionResult> {
        Box::pin(async { Err(coordination::Error::refused("outside this fixture")) })
    }
    fn escalate(&self, input: DecisionEscalateInput) -> Future<'_, DecisionEscalateResult> {
        Box::pin(async move {
            Ok(DecisionEscalateResult {
                outcome: EscalateOutcome::Escalated,
                kind: input.kind,
                request_id: input.request_id,
                fingerprint: input.fingerprint,
                actor: DecisionActor::Coordinator,
                settled: false,
                to: Some(EscalationTarget::Client),
                coordination_escalation: None,
                reason: None,
                review_item_id: None,
                request_session_id: None,
            })
        })
    }
}

struct Park;
impl Runner for Park {
    fn drain(&self, _request: DrainRequest) -> RunFuture {
        Box::pin(async {
            std::future::pending::<()>().await;
            Ok(())
        })
    }
}

struct Counted(Arc<AtomicUsize>);
impl Locations for Counted {
    fn get(
        &self,
        _session: &ycoding_schema::session::Info,
    ) -> Result<Arc<dyn Runner>, ycoding_core::session::run_coordinator::Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(Park))
    }
}

fn task(session_id: &str, parent_id: &str, state: &str) -> Task {
    Task {
        session_id: session_id.into(),
        parent_id: parent_id.into(),
        parent_assistant_message_id: Some("msg_parent".into()),
        tool_call_id: Some(format!("call_{session_id}").as_str().into()),
        source: Some(
            ycoding_store::session::Document::from_domain(
                &ycoding_schema::tool_invocation::Source::Assistant(
                    ycoding_schema::tool_invocation::AssistantSource {
                        message_id: ycoding_schema::session_message::Id::new("msg_parent").unwrap(),
                        call_id: format!("call_{session_id}").as_str().into(),
                    },
                ),
            )
            .unwrap(),
        ),
        invocation_id: Some(format!("call_{session_id}").as_str().into()),
        input_id: format!("msg_input_{session_id}").as_str().into(),
        description: "Work".into(),
        agent: "test".into(),
        model: Document::new(parse_json(r#"{"providerID":"local","id":"test"}"#).unwrap()).unwrap(),
        prompt_digest: "0".repeat(64).as_str().into(),
        background: 1,
        delivery: "steer".into(),
        state: state.into(),
        progress: None,
        progress_time: None,
        question_id: None,
        question: None,
        question_data: None,
        question_time: None,
        usage_anchor: None,
        attempt_started: 0,
        owner_pid: None,
        owner_started: None,
        revision: 1,
        time_created: 1,
        time_updated: 1,
    }
}

fn put(store: &ycoding_store::Store, row: Task) {
    store
        .submit(move |tx| TaskTable::put(tx, &row))
        .unwrap()
        .wait()
        .unwrap();
}

fn send(id: &str, text: &str, delivery: Delivery, message: Option<&str>) -> SendInput {
    SendInput {
        session_id: sid(id),
        text: text.into(),
        delivery: Some(delivery),
        message_id: message.map(|id| session_message::Id::new(id).unwrap()),
        model: None,
    }
}

struct StatusWorld {
    fixture: Fixture,
    master: SessionId,
    owner: SessionId,
    alpha: SessionId,
    sessions: SessionStore,
    runtime: Runtime,
    waits: Arc<Waits>,
    wakes: Arc<AtomicUsize>,
}

async fn status_world() -> StatusWorld {
    let fixture = Fixture::default();
    let master = fixture.session_with("ses_master", None, ["manual"; 3], false, None);
    let alpha = fixture.session_with("ses_alpha", None, ["manual"; 3], false, None);
    let owner = fixture.session_with("ses_owner", Some("ses_master"), ["manual"; 3], false, None);
    put(&fixture.store, task("ses_owner", "ses_master", "running"));
    let client = fixture.store.client();
    let coordination = Service::new(client.clone(), Feed::attach(&client));
    let group = coordination
        .create(c::CreateInput {
            name: "Waiting".into(),
            master_session_id: master.clone(),
            member_session_ids: vec![alpha.clone()],
            outcome: None,
        })
        .await
        .unwrap();
    coordination.activate(&group.id).unwrap();
    let sessions = SessionStore::new(client.clone());
    let jobs = job::Jobs::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let execution = SessionExecution::install(
        sessions.clone(),
        Arc::new(Counted(wakes.clone())),
        jobs.clone(),
        None,
    )
    .unwrap();
    let waits = Arc::new(Waits::default());
    let runtime = Runtime::new(Options {
        coordination,
        sessions: sessions.clone(),
        execution,
        decisions: Arc::new(Fake(waits.clone())),
        jobs,
        validate_model: Arc::new(|_, _| Box::pin(async { Ok(()) })),
        model_services: Arc::new(|_| {
            Box::pin(async {
                Err(coordination::Error::refused(
                    "model switching is outside this owner chain fixture",
                ))
            })
        }),
        creator: None,
    });
    runtime
        .assign(
            &master,
            coordination::runtime::AssignInput {
                session_id: alpha.clone(),
                owner_session_id: owner.clone(),
            },
        )
        .await
        .unwrap();
    StatusWorld {
        fixture,
        master,
        owner,
        alpha,
        sessions,
        runtime,
        waits,
        wakes,
    }
}

fn isolated_owner_test() -> bool {
    const CHILD: &str = "YCODING_TEST_ISOLATED_OWNER_STATUS";
    if std::env::var_os(CHILD).is_some() {
        return false;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

impl StatusWorld {
    fn continuity(&self, caller: &SessionId, since: Option<&str>) -> Option<c::Continuity> {
        self.runtime
            .coordination()
            .continuity_for(&self.sessions, caller, since)
            .unwrap()
    }

    async fn record_task(&self, id: &str, dependencies: &[&str]) {
        let group = self
            .runtime
            .coordination()
            .scope_of(&self.master)
            .unwrap()
            .unwrap();
        let task = c::BoardTask {
            task_id: session_message::Id::new(id).unwrap(),
            session_id: self.alpha.clone(),
            owner_session_id: self.owner.clone(),
            title: "Prepare".into(),
            depends_on_task_ids: dependencies
                .iter()
                .map(|id| session_message::Id::new(*id).unwrap())
                .collect(),
            state: c::TaskState::Queued,
            result: None,
        };
        let event = NewEvent {
            id: format!("evt_{id}").into(),
            aggregate_id: group.group_id.as_lossless().clone(),
            created: 2,
            type_: "coordination.task.recorded.1".into(),
            data: ObjectEncoder::new()
                .field("task", &task)
                .field("text", "Prepare")
                .finish(),
        };
        self.fixture
            .store
            .submit(move |tx| ycoding_store::session::append(tx, &event, None))
            .unwrap()
            .await
            .unwrap();
    }
}

#[compio::test]
async fn continuity_keeps_identical_work_and_decision_keys_local_to_each_project() {
    if isolated_owner_test() {
        return;
    }
    let world = status_world().await;
    let other = world.fixture.session("ses_other", None, 0, false, None);
    let detached = world
        .fixture
        .session("ses_standalone", None, 0, false, None);
    let service = world.runtime.coordination();
    let second = service
        .create(c::CreateInput {
            name: "Separate".into(),
            master_session_id: other.clone(),
            member_session_ids: vec![],
            outcome: None,
        })
        .await
        .unwrap();
    service.activate(&second.id).unwrap();
    for (master, value) in [(&world.master, "first-only"), (&other, "second-only")] {
        for input in [
            serde_json::json!({"action":"track","workID":"same","kind":"assignment","objective":value,"acceptance":"Compare"}),
            serde_json::json!({"action":"decide","key":"target","workID":"same","value":value,"revision":0}),
        ] {
            world
                .runtime
                .work(master, &parse_json(&input.to_string()).unwrap())
                .await
                .unwrap();
        }
    }
    let first = world.continuity(&world.master, None).unwrap();
    let second = world.continuity(&other, first.revision.as_str()).unwrap();
    assert!(second.changed);
    assert_ne!(first.group_id, second.group_id);
    for (view, value) in [(&first, "first-only"), (&second, "second-only")] {
        assert_eq!(view.outcomes.len(), 1);
        assert_eq!(view.outcomes[0].objective.as_str(), Some(value));
        assert_eq!(view.decisions.len(), 1);
        assert_eq!(view.decisions[0].value.as_str(), Some(value));
    }
    assert!(
        world
            .continuity(&detached, first.revision.as_str())
            .is_none()
    );
    let foreign = Fixture::default();
    assert!(
        service
            .continuity_for(
                &SessionStore::new(foreign.store.client()),
                &world.master,
                None
            )
            .unwrap()
            .is_none()
    );
    assert_eq!(world.wakes.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn restart_review_revokes_the_held_supervisor_view_without_reassigning_members() {
    if isolated_owner_test() {
        return;
    }
    let world = status_world().await;
    let group = world.continuity(&world.master, None).unwrap().group_id;
    let sibling = world
        .fixture
        .session("ses_sibling", Some("ses_master"), 0, false, None);
    let beta = world.fixture.session("ses_beta", None, 0, false, None);
    put(
        &world.fixture.store,
        task("ses_sibling", "ses_master", "running"),
    );
    world
        .runtime
        .coordination()
        .add_member(&group, beta.clone(), Some(sibling.clone()), true)
        .await
        .unwrap();
    put(
        &world.fixture.store,
        task("ses_owner", "ses_master", "waiting"),
    );
    let before = world.continuity(&world.owner, None).unwrap();
    let other = world.continuity(&sibling, None).unwrap();
    assert_eq!(other.workers.len(), 1);
    assert_eq!(other.workers[0].session_id, beta);
    world.sessions.publish(NewEvent {
        id: "evt_owner_restart".into(),
        aggregate_id: world.owner.as_lossless().clone(),
        created: 20,
        type_: "session.review.deferred.1".into(),
        data: parse_json(&serde_json::json!({
            "sessionID": "ses_owner", "itemID": "rvw_owner_restart", "kind": "recovery", "reason": "restart",
            "origin": {"questionID": "qst_one"},
            "payload": {"type": "recovery", "tools": [{"messageID": "msg_unknown", "callID": "call_write", "name": "write"}]}
        }).to_string()).unwrap(),
    }).await.unwrap();
    let reviews = world
        .sessions
        .index_snapshot()
        .unwrap()
        .open_reviews_for_root(world.master.as_lossless());
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].session_id, world.owner);
    assert!(
        world
            .continuity(&world.owner, before.revision.as_str())
            .is_none()
    );
    assert!(world.continuity(&world.owner, None).is_none());
    assert_eq!(world.continuity(&sibling, None).unwrap(), other);
    let client = world
        .runtime
        .continuity(&before.group_id, None)
        .await
        .unwrap();
    assert_eq!(
        client
            .workers
            .iter()
            .find(|w| w.session_id == world.alpha)
            .unwrap()
            .owner_session_id
            .as_ref(),
        Some(&world.owner)
    );
    assert_eq!(
        world
            .sessions
            .index_snapshot()
            .unwrap()
            .open_reviews_for_root(world.master.as_lossless()),
        reviews
    );
    assert_eq!(world.wakes.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn legacy_review_batch_reconciles_the_original_master_receipt_after_handoff() {
    if isolated_owner_test() {
        return;
    }
    review_batch_after_handoff(true).await;
}

#[compio::test]
async fn pending_review_batch_stays_with_the_original_master_after_handoff() {
    if isolated_owner_test() {
        return;
    }
    review_batch_after_handoff(false).await;
}

async fn review_batch_after_handoff(legacy_promoted: bool) {
    let world = status_world().await;
    let next = world.fixture.session("ses_next", None, 0, false, None);
    let service = world.runtime.coordination();
    let group = world.continuity(&world.master, None).unwrap();
    world.runtime.work(&world.master, &parse_json(r#"{"action":"track","workID":"archive","kind":"assignment","objective":"Check archive","acceptance":"Reopen archive"}"#).unwrap()).await.unwrap();
    world.runtime.review_work(100).await.unwrap();
    until(|| world.wakes.load(Ordering::SeqCst) == 1).await;
    assert_eq!(world.sessions.pending_list(&world.master).unwrap().len(), 1);
    if legacy_promoted {
        assert!(
            world
                .sessions
                .promote_next_queued(&world.master, 101)
                .await
                .unwrap()
        );
    }
    let pending = world.sessions.pending_list(&world.master).unwrap();
    assert_eq!(pending.is_empty(), legacy_promoted);
    service
        .update(
            &group.group_id,
            c::UpdateInput {
                revision: group.group_revision,
                master_session_id: Some(next.clone()),
                member_session_ids: None,
                name: None,
                settings: None,
            },
        )
        .await
        .unwrap();
    if legacy_promoted {
        let name = ycoding_store::coordination::work_name(group.group_id.as_lossless());
        world
            .fixture
            .store
            .submit(move |tx| {
                use ycoding_store::resources::KvTable;
                let mut row = tx
                    .get::<KvTable>(&tuple_key(&[KeyPart::String(&name)]))?
                    .unwrap();
                let mut old: serde_json::Value =
                    serde_json::from_str(&stringify_json(row.value.value())).unwrap();
                assert_eq!(old["batch"], serde_json::json!([["archive", 1]]));
                old.as_object_mut()
                    .unwrap()
                    .retain(|k, _| matches!(k.as_str(), "open" | "items" | "batch"));
                row.value = Document::new(parse_json(&old.to_string()).unwrap())?;
                KvTable::put(tx, &row)
            })
            .unwrap()
            .await
            .unwrap();
    }
    for now in [200, 300] {
        world.runtime.review_work(now).await.unwrap();
        assert!(
            world.sessions.pending_list(&next).unwrap().is_empty(),
            "existing admission belongs to this batch"
        );
        assert_eq!(world.sessions.pending_list(&world.master).unwrap(), pending);
        assert_eq!(world.wakes.load(Ordering::SeqCst), 1);
    }
    assert_eq!(
        world.continuity(&next, None).unwrap().outcomes[0]
            .state
            .as_str(),
        Some("ready")
    );
}

#[compio::test]
async fn continuity_hides_unlinked_board_task_ids_from_supervisor_and_worker() {
    if isolated_owner_test() {
        return;
    }
    let world = status_world().await;
    world.record_task("msg_unlinked", &[]).await;
    let master = world.continuity(&world.master, None).unwrap();
    assert_eq!(
        master.workers[0].task_id,
        Some(session_message::Id::new("msg_unlinked").unwrap())
    );
    for caller in [&world.owner, &world.alpha] {
        let view = world.continuity(caller, None).unwrap();
        assert_eq!(view.workers.len(), 1);
        let worker = &view.workers[0];
        assert_eq!(worker.session_id, world.alpha);
        assert_eq!(worker.owner_session_id.as_ref(), Some(&world.owner));
        assert!(worker.pending);
        assert!(worker.note.is_none());
        assert!(view.outcomes.is_empty() && view.decisions.is_empty());
        assert_eq!(worker.task_id, None, "{caller:?}");
    }
    assert_eq!(world.wakes.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn continuity_limits_dependencies_and_checkpoints_to_live_links_after_handoff() {
    if isolated_owner_test() {
        return;
    }
    let world = status_world().await;
    let sibling = world
        .fixture
        .session("ses_sibling", Some("ses_master"), 0, false, None);
    put(
        &world.fixture.store,
        task("ses_sibling", "ses_master", "running"),
    );
    for input in [
        r#"{"action":"track","workID":"prepare","kind":"assignment","objective":"Prepare","acceptance":"Open artifact"}"#,
        r#"{"action":"track","workID":"review","kind":"assignment","objective":"Review","acceptance":"Check artifact"}"#,
    ] {
        world
            .runtime
            .work(&world.master, &parse_json(input).unwrap())
            .await
            .unwrap();
    }
    world.record_task("msg_prepare", &[]).await;
    world.record_task("msg_private", &[]).await;
    world
        .record_task("msg_review", &["msg_private", "msg_prepare"])
        .await;
    for input in [
        r#"{"action":"link","workID":"prepare","revision":1,"taskID":"msg_prepare"}"#,
        r#"{"action":"link","workID":"review","revision":1,"taskID":"msg_review"}"#,
        r#"{"action":"checkpoint","workID":"prepare","revision":2,"taskID":"msg_prepare","note":"Waiting for artifact"}"#,
    ] {
        world
            .runtime
            .work(&world.master, &parse_json(input).unwrap())
            .await
            .unwrap();
    }
    let before = world.continuity(&world.owner, None).unwrap();
    assert!(
        world
            .continuity(&sibling, before.revision.as_str())
            .is_none()
    );
    world
        .runtime
        .assign(
            &world.master,
            coordination::runtime::AssignInput {
                session_id: world.alpha.clone(),
                owner_session_id: sibling.clone(),
            },
        )
        .await
        .unwrap();
    assert!(
        world
            .continuity(&world.owner, before.revision.as_str())
            .is_none()
    );
    let master = world.continuity(&world.master, None).unwrap();
    let dependencies = |view: &c::Continuity| {
        view.outcomes
            .iter()
            .find(|item| item.work_id.as_str() == Some("review"))
            .unwrap()
            .depends_on_task_ids
            .clone()
    };
    let prepare = session_message::Id::new("msg_prepare").unwrap();
    assert_eq!(
        dependencies(&master),
        [
            session_message::Id::new("msg_private").unwrap(),
            prepare.clone()
        ]
    );
    for caller in [&sibling, &world.alpha] {
        let view = world.continuity(caller, before.revision.as_str()).unwrap();
        assert!(view.changed);
        assert_eq!(view.group_revision, before.group_revision);
        assert_eq!(view.workers[0].owner_session_id.as_ref(), Some(&sibling));
        assert_eq!(view.workers[0].task_id.as_ref(), Some(&prepare));
        assert_eq!(
            view.workers[0].note.as_ref().unwrap().as_str(),
            Some("Waiting for artifact")
        );
        assert_eq!(
            dependencies(&view),
            std::slice::from_ref(&prepare),
            "{caller:?}"
        );
    }
    world
        .runtime
        .coordination()
        .pause(&master.group_id)
        .unwrap();
    for caller in [&sibling, &world.alpha, &world.master] {
        assert!(world.continuity(caller, None).is_none());
    }
    assert_eq!(world.wakes.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn member_status_rejects_a_stale_recorded_owner_and_unrelated_callers() {
    if isolated_owner_test() {
        return;
    }
    let StatusWorld {
        fixture,
        runtime,
        wakes,
        sessions,
        ..
    } = status_world().await;
    fixture.session("ses_other", None, 0, false, None);
    fixture.session("ses_descendant", Some("ses_alpha"), 0, false, None);
    let client = fixture.store.client();
    let restarted = Service::new(client.clone(), Feed::attach(&client));
    let projection = |caller: &str| {
        restarted
            .continuity_for(&sessions, &sid(caller), None)
            .unwrap()
    };
    assert!(projection("ses_other").is_none());
    assert!(projection("ses_descendant").is_none());
    let supervised = projection("ses_owner").unwrap();
    assert_eq!(supervised.workers.len(), 1);
    assert_eq!(supervised.workers[0].session_id, sid("ses_alpha"));
    assert_eq!(
        supervised.workers[0].owner_session_id,
        Some(sid("ses_owner"))
    );
    let before = projection("ses_master").unwrap();
    put(&fixture.store, task("ses_owner", "ses_master", "lost"));
    assert!(projection("ses_owner").is_none());
    let after = projection("ses_master").unwrap();
    assert_eq!(before.group_revision, after.group_revision);
    assert_ne!(before.revision, after.revision);
    assert!(after.workers[0].owner_session_id.is_none());
    let project = Project {
        runtime: Arc::new(OnceLock::from(runtime)),
    };
    for caller in ["ses_other", "ses_owner", "ses_master"] {
        let result = project
            .settle(
                parse_json(r#"{"action":"status","sessionID":"ses_alpha"}"#).unwrap(),
                Context::new(caller, "test", "msg_master", "call_access").unwrap(),
            )
            .await;
        assert_eq!(result.is_ok(), caller == "ses_master", "{caller}");
    }
    fixture.store.submit(|tx| {
        let key = tuple_key(&[KeyPart::String(&"ses_alpha".into())]);
        let mut row = tx.get::<SessionTable>(&key)?.unwrap();
        row.time_archived = Some(47);
        row.autonomy = Some(parse_json(r#"{"mode":"normal","permissions":"approve_for_me","guardrails":"manual","answers":"auto","execution":"full_access","defer":{}}"#).unwrap());
        SessionTable::put(tx,&row)
    }).unwrap().await.unwrap();
    let status = project
        .settle(
            parse_json(r#"{"action":"status","sessionID":"ses_alpha"}"#).unwrap(),
            Context::new("ses_master", "test", "msg_master", "call_archive").unwrap(),
        )
        .await
        .unwrap();
    let value: serde_json::Value =
        serde_json::from_str(&stringify_json(&status.structured)).unwrap();
    assert_eq!(value["archived"], true);
    assert_eq!(value["archivedAt"].as_f64(), Some(47.0));
    assert_eq!(value["permissions"], "approve_for_me");
    assert_eq!(value["guardrails"], "manual");
    assert_eq!(value["answers"], "auto");
    assert_eq!(value["execution"], "full_access");
    assert_eq!(value["defer"], true);
    assert!(projection("ses_alpha").is_none());
    assert!(projection("ses_master").unwrap().workers[0].stopped);
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn a_member_waiting_on_a_pending_request_refuses_project_input_and_the_master_learns_where_the_user_answers()
 {
    let StatusWorld {
        fixture,
        master,
        owner,
        alpha,
        sessions,
        runtime,
        waits,
        wakes,
    } = status_world().await;
    let client = fixture.store.client();
    let admitted = || sessions.pending_list(&alpha).unwrap().len();

    let first = runtime
        .send(
            &master,
            send("ses_alpha", "Once", Delivery::Queue, Some("msg_once")),
        )
        .await
        .unwrap();
    assert!(!first.reconciled);
    assert_eq!(admitted(), 1);
    until(|| wakes.load(Ordering::SeqCst) > 0).await;
    let woken = wakes.load(Ordering::SeqCst);

    for (kind, id, label) in [
        (c::RequestKind::Question, "frm_wait", "question frm_wait"),
        (
            c::RequestKind::Permission,
            "per_wait",
            "permission per_wait",
        ),
        (c::RequestKind::Review, "grq_wait", "review grq_wait"),
    ] {
        waits.set("ses_alpha", vec![waiting(kind, id)]);
        for caller in [&master, &owner] {
            for delivery in [Delivery::Steer, Delivery::Queue] {
                let refused = runtime
                    .send(caller, send("ses_alpha", "Status?", delivery, None))
                    .await
                    .unwrap_err()
                    .to_string();
                for text in [label, "answer", "escalate", "interrupt"] {
                    assert!(refused.contains(text), "{refused}");
                }
            }
        }
    }
    let reconciled = runtime
        .send(
            &master,
            send("ses_alpha", "Once", Delivery::Queue, Some("msg_once")),
        )
        .await
        .unwrap();
    assert!(reconciled.reconciled);
    assert_eq!(admitted(), 1, "refused sends admit nothing");
    ycoding_core::exec::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        woken,
        "refused sends wake nothing"
    );

    let project = Project {
        runtime: Arc::new(OnceLock::from(runtime.clone())),
    };
    for caller in ["ses_master", "ses_owner", "ses_alpha"] {
        let status = project
            .settle(
                parse_json(r#"{"action":"status","sessionID":"ses_alpha"}"#).unwrap(),
                Context::new(caller, "test", "msg_master", "call_status").unwrap(),
            )
            .await;
        if caller == "ses_alpha" {
            assert!(status.is_err());
            continue;
        }
        let value: serde_json::Value = serde_json::from_str(&stringify_json(
            &status
                .expect("owner can inspect member readiness")
                .structured,
        ))
        .unwrap();
        assert_eq!(value["sessionID"], "ses_alpha");
        assert_eq!(value["title"], "authority");
        assert_eq!(value["goalStatus"], "completed");
        assert_eq!(value["pendingInput"], true);
        assert_eq!(value["backgroundWork"], false);
        assert_eq!(value["openReviews"], 0);
        assert!(!value.to_string().contains("Synthetic goal"));
    }
    assert_eq!(wakes.load(Ordering::SeqCst), woken);
    assert_eq!(admitted(), 1);
    for (suspended, revert) in [(true, false), (false, true), (false, false)] {
        client
            .submit(move |tx| {
                let key = tuple_key(&[KeyPart::String(&"ses_alpha".into())]);
                let mut row = tx.get::<SessionTable>(&key)?.unwrap();
                row.time_suspended = suspended.then_some(5);
                row.revert = if revert {
                    Some(Document::new(
                        parse_json(r#"{"messageID":"msg_old"}"#).unwrap(),
                    )?)
                } else {
                    None
                };
                SessionTable::put(tx, &row)
            })
            .unwrap()
            .await
            .unwrap();
        let status = project
            .settle(
                parse_json(r#"{"action":"status","sessionID":"ses_alpha"}"#).unwrap(),
                Context::new("ses_owner", "test", "msg_master", "call_blocked").unwrap(),
            )
            .await
            .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&stringify_json(&status.structured)).unwrap();
        assert_eq!(value["suspended"], suspended);
        assert_eq!(value["revert"], revert);
        assert_eq!(value["projectActive"], true);
        for name in ["permissions", "guardrails", "answers"] {
            assert_eq!(value[name], "manual");
        }
        assert_eq!(value["execution"], "sandboxed");
        assert_eq!(value["defer"], false);
        assert!(value.get("archivedAt").is_none());
        assert!(!value.to_string().contains("msg_old"));
    }
    assert_eq!(wakes.load(Ordering::SeqCst), woken);
    assert_eq!(admitted(), 1);
    let escalated = project
        .settle(
            parse_json(
                r#"{"action":"escalate","sessionID":"ses_alpha","requestID":"frm_wait","kind":"question","fingerprint":"fp_wait","reason":"Needs the user"}"#,
            )
            .unwrap(),
            Context::new("ses_master", "test", "msg_master", "call_escalate").unwrap(),
        )
        .await
        .unwrap();
    let text = stringify_json(&escalated.structured);
    assert!(text.contains("stays open as the member's prompt"), "{text}");
    assert!(text.contains("Session ses_alpha (authority)"), "{text}");
    assert!(
        text.contains("Follow the applicable native control"),
        "{text}"
    );
    assert!(
        text.contains("messages relayed through the Master cannot settle it"),
        "{text}"
    );
    waits.set("ses_alpha", vec![]);
    let later = runtime
        .send(&owner, send("ses_alpha", "Twice", Delivery::Queue, None))
        .await
        .unwrap();
    assert!(!later.reconciled);
    assert_eq!(admitted(), 2);
    runtime
        .release(
            &master,
            coordination::runtime::ReleaseInput {
                session_id: alpha.clone(),
                reason: c::ReleaseReason::Released,
            },
        )
        .await
        .unwrap();
    assert!(
        project
            .settle(
                parse_json(r#"{"action":"status","sessionID":"ses_alpha"}"#).unwrap(),
                Context::new("ses_owner", "test", "msg_master", "call_revoked").unwrap()
            )
            .await
            .is_err()
    );
}

#[derive(Default)]
struct Wakes(Mutex<Vec<String>>);
impl OrchestrationExecution for Wakes {
    fn wake(&self, id: &session::Id) -> Outcome {
        self.0
            .lock()
            .unwrap()
            .push(id.as_lossless().to_utf8().unwrap());
        Ok(())
    }
    fn resume(&self, _: &session::Id) -> RunFuture {
        panic!("unexpected explicit resumption")
    }
    fn interrupt(&self, _: &session::Id) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
}

fn notifier(kind: &str) -> (ycoding_store::Store, Orchestration, Arc<Wakes>) {
    let store = support::store();
    let kind = kind.to_owned();
    store
        .submit(move |tx| {
            for (id, parent) in [("ses_child", "ses_one"), ("ses_grand", "ses_child")] {
                let mut row = support::record(id);
                row.parent_id = Some(parent.into());
                SessionTable::insert(tx, &row)?;
            }
            TaskTable::put(tx, &task("ses_child", "ses_one", "completed"))?;
            TaskTable::put(tx, &task("ses_grand", "ses_child", "completed"))?;
            NotificationTable::insert(
                tx,
                &Notification {
                    id: "ntf_grand".into(),
                    task_session_id: "ses_grand".into(),
                    parent_id: "ses_child".into(),
                    type_: kind.as_str().into(),
                    revision: 1,
                    excerpt: Some("Grandchild result".into()),
                    delivered: 0,
                    time_created: 1,
                    time_delivered: None,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
    let wakes = Arc::new(Wakes::default());
    let service = Orchestration::new(SessionStore::new(store.client()), wakes.clone());
    (store, service, wakes)
}

fn task_state(store: &ycoding_store::Store, id: &str) -> String {
    store
        .snapshot()
        .unwrap()
        .get::<TaskTable>(&tuple_key(&[KeyPart::String(&id.into())]))
        .unwrap()
        .unwrap()
        .state
        .to_utf8()
        .unwrap()
}

#[compio::test]
async fn a_completed_coordinator_wakes_and_revives_for_its_subagent_notification() {
    let (store, service, wakes) = notifier("completed");
    assert_eq!(service.dispatch_notifications().await.unwrap(), 1);
    assert_eq!(task_state(&store, "ses_child"), "running");
    assert!(wakes.0.lock().unwrap().contains(&"ses_child".to_owned()));
}

#[compio::test]
async fn handback_text_wakes_and_revives_the_parent() {
    let (store, service, wakes) = notifier("handback");
    assert_eq!(service.dispatch_notifications().await.unwrap(), 1);
    assert_eq!(task_state(&store, "ses_child"), "running");
    assert!(wakes.0.lock().unwrap().contains(&"ses_child".to_owned()));
    assert_eq!(
        SessionStore::new(store.client())
            .pending_list(&sid("ses_child"))
            .unwrap()
            .len(),
        1
    );
}

#[compio::test]
async fn concurrent_revival_of_a_settled_parent_still_wakes_without_failing_delivery() {
    let (store, _, wakes) = notifier("completed");
    let client = store.client();
    client
        .submit(|tx| {
            let mut row = tx
                .get::<TaskTable>(&tuple_key(&[KeyPart::String(&"ses_child".into())]))?
                .unwrap();
            row.state = "supervising".into();
            TaskTable::put(tx, &row)
        })
        .unwrap()
        .await
        .unwrap();
    client
        .submit(|tx| {
            let mut row = support::record("ses_grand_2");
            row.parent_id = Some("ses_child".into());
            SessionTable::insert(tx, &row)?;
            TaskTable::put(tx, &task("ses_grand_2", "ses_child", "completed"))?;
            NotificationTable::insert(
                tx,
                &Notification {
                    id: "ntf_grand_2".into(),
                    task_session_id: "ses_grand_2".into(),
                    parent_id: "ses_child".into(),
                    type_: "completed".into(),
                    revision: 1,
                    excerpt: Some("Second grandchild".into()),
                    delivered: 0,
                    time_created: 2,
                    time_delivered: None,
                },
            )
        })
        .unwrap()
        .await
        .unwrap();
    let first = Orchestration::new(SessionStore::new(client.clone()), wakes.clone());
    let second = Orchestration::new(SessionStore::new(client.clone()), wakes.clone());
    let (a, b) = futures_util::join!(
        first.dispatch_notifications(),
        second.dispatch_notifications(),
    );
    assert!(a.is_ok(), "first dispatch failed: {a:?}");
    assert!(b.is_ok(), "second dispatch failed: {b:?}");
    assert_eq!(task_state(&store, "ses_child"), "running");
    assert_eq!(
        SessionStore::new(client)
            .pending_list(&sid("ses_child"))
            .unwrap()
            .len(),
        2
    );
    assert!(wakes.0.lock().unwrap().contains(&"ses_child".to_owned()));
}
