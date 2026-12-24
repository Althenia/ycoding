mod cut_support;
#[path = "session_support/deferred.rs"]
mod deferred;
include!("policy_fixture.rs");

use maitake_sync::WaitQueue;
use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use ycoding_core::{
    coordination::{
        decision_context,
        decisions::{Gate, Reconsider, Settings, Source},
        runtime::Future as CoordinationFuture,
    },
    event_feed::{Data, Ephemeral, Feed, Payload},
    session::{
        autonomy::{self, DecisionChange, DecisionMode},
        goal_decisions::{
            AuthorityProof, BoxFuture, Execution, GoalDecisions, HANDLED_EVENTS, Located, Options,
            ProofFuture, Synthesize,
        },
        orchestration,
        run_coordinator::{
            self, Coordinator, Drain, DrainRequest, InterruptReason, Outcome, RunFuture,
        },
        store,
    },
    tools::policy::questions::{Admission, Questions},
};
use ycoding_schema::{
    DomainDecode, JsonValue, coordination as c, domain, parse_json, question, session,
};
use ycoding_store::{
    KeyPart, Write,
    session::{Document, SessionTable, TaskTable},
    tuple_key,
};

const FAST: &str = r#"[{"label":"Fast (Recommended)","description":"Use the fast path"},{"label":"Slow","description":"Use the slow path"}]"#;
const PLAIN: &str = r#"[{"label":"Fast","description":"Use the fast path"},{"label":"Slow","description":"Use the slow path"}]"#;

struct Observe {
    coordinator: Arc<OnceLock<Coordinator>>,
    seen: Arc<Mutex<Vec<bool>>>,
    entered: Arc<WaitQueue>,
    release: Arc<WaitQueue>,
    runs: AtomicUsize,
    wake_after_first: bool,
    block_second: bool,
    fail: bool,
    panic: bool,
    block_after: bool,
}

impl Observe {
    fn new() -> Self {
        Self {
            coordinator: Arc::new(OnceLock::new()),
            seen: Arc::default(),
            entered: Arc::new(WaitQueue::new()),
            release: Arc::new(WaitQueue::new()),
            runs: AtomicUsize::new(0),
            wake_after_first: false,
            block_second: false,
            fail: false,
            panic: false,
            block_after: true,
        }
    }
}

impl Drain for Observe {
    fn drain(&self, _request: DrainRequest) -> RunFuture {
        let run = self.runs.fetch_add(1, Ordering::SeqCst);
        let fail = self.fail;
        let block = self.block_second && run > 0;
        let release = self.release.clone();
        Box::pin(async move {
            if block {
                let _ = release.wait().await;
            }
            if fail {
                return Err(run_coordinator::Error::Closed);
            }
            Ok(())
        })
    }

    fn settled(&self, id: session::Id, _outcome: Outcome) -> RunFuture {
        let wake = self.wake_after_first && self.runs.load(Ordering::SeqCst) == 1;
        let coordinator = self.coordinator.clone();
        Box::pin(async move {
            if wake {
                coordinator.get().unwrap().wake(&id)?;
            }
            Ok(())
        })
    }

    fn after_settled(&self, id: session::Id) -> RunFuture {
        let coordinator = self.coordinator.clone();
        let seen = self.seen.clone();
        let entered = self.entered.clone();
        let release = self.release.clone();
        let panic = self.panic;
        let block = self.block_after;
        Box::pin(async move {
            if panic {
                panic!("post-settlement observation failed");
            }
            let active = coordinator.get().unwrap().active().contains(&id);
            seen.lock().unwrap().push(active);
            entered.wake();
            if block {
                let _ = release.wait().await;
            }
            Ok(())
        })
    }
}

fn observed(drain: Observe) -> (Coordinator, Arc<Observe>) {
    let drain = Arc::new(drain);
    let coordinator = Coordinator::new(drain.clone());
    drain.coordinator.set(coordinator.clone()).ok().unwrap();
    (coordinator, drain)
}

fn execution_id() -> session::Id {
    session::Id::new("ses_status").unwrap()
}

#[compio::test]
async fn post_settlement_observation_runs_after_cleanup_without_delaying_the_result() {
    let (coordinator, drain) = observed(Observe::new());
    let id = execution_id();
    ycoding_core::exec::timeout(Duration::from_secs(2), coordinator.run(&id))
        .await
        .expect("the original result is not delayed by the observation")
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(2), drain.entered.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*drain.seen.lock().unwrap(), vec![false]);
    drain.release.wake();
    coordinator.await_idle(&id).await;
    assert!(coordinator.active().is_empty());
}

#[compio::test]
async fn post_settlement_observation_sees_a_late_wake_successor_as_active() {
    let mut observe = Observe::new();
    observe.wake_after_first = true;
    observe.block_second = true;
    let (coordinator, drain) = observed(observe);
    let id = execution_id();
    coordinator.run(&id).await.unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(2), drain.entered.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*drain.seen.lock().unwrap(), vec![true]);
    drain.release.wake();
    drain.release.wake();
    coordinator.await_idle(&id).await;
}

#[compio::test]
async fn post_settlement_observation_runs_once_for_failure_and_interruption() {
    let mut failing = Observe::new();
    failing.fail = true;
    failing.block_after = false;
    let (coordinator, drain) = observed(failing);
    let id = execution_id();
    assert!(coordinator.run(&id).await.is_err());
    coordinator.await_idle(&id).await;
    ycoding_core::exec::timeout(Duration::from_secs(2), drain.entered.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*drain.seen.lock().unwrap(), vec![false]);

    let mut blocked = Observe::new();
    blocked.block_second = true;
    blocked.runs.store(1, Ordering::SeqCst);
    blocked.block_after = false;
    let (coordinator, drain) = observed(blocked);
    let waiting = {
        let coordinator = coordinator.clone();
        let id = id.clone();
        ycoding_core::exec::spawn(async move { coordinator.run(&id).await })
    };
    while coordinator.active().is_empty() {
        ycoding_core::exec::yield_now().await;
    }
    coordinator
        .interrupt(&id, InterruptReason::User)
        .await
        .unwrap();
    assert!(waiting.await.unwrap().is_err());
    coordinator.await_idle(&id).await;
    ycoding_core::exec::timeout(Duration::from_secs(2), drain.entered.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*drain.seen.lock().unwrap(), vec![false]);
}

#[compio::test]
async fn post_settlement_observation_defect_cannot_change_the_execution_result() {
    let mut observe = Observe::new();
    observe.panic = true;
    let (coordinator, _drain) = observed(observe);
    let id = execution_id();
    coordinator.run(&id).await.unwrap();
    coordinator.await_idle(&id).await;
    assert!(coordinator.active().is_empty());
}

#[test]
fn handled_events_are_the_decision_surface_and_exclude_receipts_and_execution_noise() {
    for required in [
        "permission.asked",
        "permission.replied",
        "permission.deferred",
        "guardrail.asked",
        "guardrail.replied",
        "guardrail.deferred",
        "session.guardrail.decided.1",
        "form.created",
        "form.replied",
        "form.cancelled",
        "form.timed_out",
        "form.deferred",
        "question.asked",
        "question.replied",
        "question.rejected",
        "question.timed_out",
        "question.deferred",
        "session.review.deferred.1",
        "session.review.decided.1",
        "session.review.withdrawn.1",
        "session.task.updated.1",
    ] {
        assert!(HANDLED_EVENTS.contains(&required), "{required}");
    }
    for forbidden in [
        "session.input.admitted.1",
        "session.execution.started.1",
        "session.execution.succeeded.1",
        "session.guardrail.dismissed.1",
        "permission.cancelled",
        "session.status",
    ] {
        assert!(!HANDLED_EVENTS.contains(&forbidden), "{forbidden}");
    }
}

struct Wakes {
    active: Mutex<Vec<session::Id>>,
    wakes: Mutex<Vec<session::Id>>,
}

impl Execution for Wakes {
    fn active(&self) -> Vec<session::Id> {
        self.active.lock().unwrap().clone()
    }

    fn wake(&self, id: &session::Id) -> Result<(), String> {
        self.wakes.lock().unwrap().push(id.clone());
        Ok(())
    }
}

struct Idle;

impl orchestration::Execution for Idle {
    fn wake(&self, _id: &session::Id) -> Outcome {
        Ok(())
    }

    fn resume(&self, _id: &session::Id) -> RunFuture {
        Box::pin(async { Ok(()) })
    }

    fn interrupt(&self, _id: &session::Id) -> RunFuture {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Default)]
struct Synth(AtomicUsize);

impl Synthesize for Synth {
    fn synthesize(
        &self,
        _owner: &session::Id,
        _prompt: String,
    ) -> BoxFuture<'_, Result<String, String>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err("refused".to_owned()) })
    }
}

fn spending_action(
    session: &session::Id,
    id: &str,
) -> ycoding_core::tools::policy::questions::spending::SpendingAction {
    ycoding_core::tools::policy::questions::spending::SpendingAction {
        operation: ycoding_schema::permission::Id::new(id).unwrap(),
        session: session.clone(),
        payee: "test-merchant".into(),
        currency: "EUR".into(),
        minor_units: 12345,
    }
}

fn question_name(id: &question::Id) -> String {
    ycoding_core::coordination::decisions::id_text(id)
        .to_utf8()
        .unwrap()
}

struct Proof(bool);

impl AuthorityProof for Proof {
    fn authority_digest(&self, _session: &session::Id) -> ProofFuture<'_> {
        let proved = self.0;
        Box::pin(async move {
            if proved {
                Ok("proof".to_owned())
            } else {
                Err(decision_context::Error::Store(
                    ycoding_store::Error::Rejected("context unavailable"),
                ))
            }
        })
    }
}

struct Harness {
    fixture: Fixture,
    autonomy: autonomy::Service,
    questions: Questions,
    execution: Arc<Wakes>,
    enabled: Arc<AtomicBool>,
    synth: Arc<Synth>,
}

impl Harness {
    fn new() -> Self {
        Self::with_fixture(Fixture::default())
    }
    fn with_fixture(fixture: Fixture) -> Self {
        let autonomy = autonomy::Service::new(fixture.store.client());
        let questions = Questions::for_location(
            fixture.authority(),
            fixture.publisher(),
            fixture.permissions(),
            fixture_location(),
        );
        Self {
            fixture,
            autonomy,
            questions,
            execution: Arc::new(Wakes {
                active: Mutex::default(),
                wakes: Mutex::default(),
            }),
            enabled: Arc::new(AtomicBool::new(true)),
            synth: Arc::default(),
        }
    }

    fn goals(&self, proved: bool) -> GoalDecisions {
        GoalDecisions::new(self.goals_options_with(proved))
    }

    fn goals_options_with(&self, proved: bool) -> Options {
        let enabled = self.enabled.clone();
        let settings: Settings = Arc::new(move || -> CoordinationFuture<'static, c::Settings> {
            let enabled = enabled.load(Ordering::SeqCst);
            Box::pin(async move {
                Ok(c::Settings {
                    enabled,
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
        });
        let locate = locate_with(self.questions.clone(), Arc::new(|| true));
        let client = self.fixture.store.client();
        Options {
            client: client.clone(),
            autonomy: self.autonomy.clone(),
            execution: self.execution.clone(),
            orchestration: orchestration::Service::new(store::Service::new(client), Arc::new(Idle)),
            settings,
            locate,
            proof: Arc::new(Proof(proved)),
            synthesize: self.synth.clone(),
            now: None,
        }
    }

    fn owner(&self, name: &str, goal: bool, answers: &str) -> session::Id {
        self.fixture
            .session_with(name, None, ["manual", "manual", answers], goal, None)
    }

    fn ask(&self, session: &session::Id, id: &str, options: &str) -> impl Future<Output = ()> {
        let admission = self.questions.ask(question(session, id, options)).unwrap();
        let Admission::Pending(wait) = admission else {
            panic!("a manual answers mode must leave the question pending");
        };
        async move {
            let _ = wait.await;
        }
    }

    fn spending(
        &self,
        owner: &session::Id,
        operation: &str,
    ) -> (
        question::Id,
        impl Future<Output = Result<(), ycoding_core::tools::policy::questions::Error>> + use<>,
    ) {
        self.questions
            .request_spending(
                spending_action(owner, operation),
                Default::default(),
                |_| (),
            )
            .unwrap()
    }
    fn approve(&self, owner: &session::Id, id: &question::Id) {
        self.questions
            .settle_for_session(owner, id, Some(vec![vec!["Approve this payment".into()]]))
            .unwrap();
    }
    fn ask_request(&self, request: question::Request) -> impl Future<Output = ()> {
        let Admission::Pending(wait) = self.questions.ask(request).unwrap() else {
            panic!("a manual answers mode must leave the question pending");
        };
        async move {
            let _ = wait.await;
        }
    }

    async fn answers(&self, session: &session::Id, mode: DecisionMode) {
        self.autonomy
            .set_decisions(
                session,
                DecisionChange::new(None, None, Some(mode)).unwrap(),
            )
            .await
            .unwrap();
    }

    fn outcomes(&self, owner: &session::Id) -> Vec<String> {
        store::Service::new(self.fixture.store.client())
            .pending_list(owner)
            .unwrap()
            .into_iter()
            .filter_map(|pending| {
                let receipt = field(field(&pending.data, "metadata")?, "goalDecision")?;
                let outcome = text(field(receipt, "outcome")?);
                Some(match field(receipt, "reason") {
                    Some(reason) => format!("{outcome}:{}", text(reason)),
                    None => outcome,
                })
            })
            .collect()
    }
}

fn closed(session: &session::Id, id: &str, questions: &[&str]) -> question::Request {
    let questions = questions
        .iter()
        .map(|options| {
            format!(
                r#"{{"header":"Plan","question":"Which plan?","options":{options},"custom":false}}"#
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    question::Request::decode(
        &parse_json(&format!(
            r#"{{"id":"{id}","sessionID":"{}","questions":[{questions}]}}"#,
            session.as_lossless().as_str().unwrap()
        ))
        .unwrap(),
    )
    .unwrap()
}

fn field<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(object) => object.get(&name.into()),
        _ => None,
    }
}

fn text(value: &JsonValue) -> String {
    match value {
        JsonValue::String(text) => text.as_str().unwrap().to_owned(),
        other => panic!("expected text, found {other:?}"),
    }
}

fn question(session: &session::Id, id: &str, options: &str) -> question::Request {
    question::Request::decode(
        &parse_json(&format!(
            r#"{{"id":"{id}","sessionID":"{}","questions":[{{"header":"Plan","question":"Which plan?","options":{options}}}]}}"#,
            session.as_lossless().as_str().unwrap()
        ))
        .unwrap(),
    )
    .unwrap()
}

fn que(id: &str) -> question::Id {
    question::Id::decode(&JsonValue::String(id.into())).unwrap()
}

fn replied(session: &session::Id, id: &str, rejected: bool) -> Payload {
    let session_id = session.clone();
    let request_id = que(id);
    Payload::Ephemeral(Ephemeral {
        id: format!("evt_{id}").into(),
        created: 1,
        session: Some(session.clone()),
        location: None,
        metadata: None,
        data: if rejected {
            Data::QuestionRejected(Box::new(question::RejectedData {
                session_id,
                request_id,
            }))
        } else {
            Data::QuestionReplied(Box::new(question::RepliedData {
                session_id,
                request_id,
                answers: vec![vec!["Fast".into()]],
            }))
        },
    })
}

#[compio::test]
async fn authority_proof_failure_fails_closed_and_never_settles() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let _wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let goals = harness.goals(false);
    goals.inspect(&owner).await;
    goals.inspect(&owner).await;
    assert_eq!(harness.questions.list().len(), 1);
    assert_eq!(
        harness.outcomes(&owner),
        vec!["waiting:authority-unavailable"]
    );
    assert!(harness.execution.wakes.lock().unwrap().is_empty());
}

#[compio::test]
async fn auto_answers_settle_a_unique_recommended_question_without_waking_the_owner() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let goals = harness.goals(true);
    goals.inspect(&owner).await;
    ycoding_core::exec::timeout(Duration::from_secs(2), wait)
        .await
        .unwrap();
    assert!(harness.questions.list().is_empty());
    assert_eq!(harness.outcomes(&owner), vec!["settled:allowed"]);
    assert!(harness.execution.wakes.lock().unwrap().is_empty());
}

#[compio::test]
async fn manual_answers_wait_once_for_an_explicit_decision_question() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let (_, _wait) = harness.spending(&owner, "per_plan");
    let goals = harness.goals(true);
    goals.inspect(&owner).await;
    goals.inspect(&owner).await;
    assert_eq!(harness.questions.list().len(), 1);
    assert_eq!(
        harness.outcomes(&owner),
        vec!["waiting:explicit-decision:purchase-spend"]
    );
}

#[compio::test]
async fn auto_answers_settle_recommended_choices_but_not_explicit_spending_decisions() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let Admission::Pending(first) = harness
        .questions
        .ask(question(&owner, "que_recommended", FAST))
        .unwrap()
    else {
        panic!("expected a pending Question under Manual");
    };
    harness.answers(&owner, DecisionMode::Auto).await;
    let goals = harness.goals(true);
    goals.inspect(&owner).await;
    let answers = ycoding_core::exec::timeout(Duration::from_secs(2), first)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        answers,
        vec![vec![ycoding_schema::LosslessString::from(
            "Fast (Recommended)"
        )]]
    );
    assert!(harness.questions.list().is_empty());
    assert_eq!(harness.outcomes(&owner), vec!["settled:allowed"]);
    assert_eq!(harness.synth.0.load(Ordering::SeqCst), 0);

    let other = harness.owner("ses_purchase", true, "manual");
    let (_, _wait) = harness.spending(&other, "per_buy");
    harness.answers(&other, DecisionMode::Auto).await;
    goals.inspect(&other).await;
    assert_eq!(harness.questions.list().len(), 1);
    assert_eq!(
        harness.outcomes(&other),
        vec!["waiting:explicit-decision:purchase-spend"]
    );
}

#[compio::test]
async fn a_revoked_delegation_policy_waits_for_a_human() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let _wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    harness.enabled.store(false, Ordering::SeqCst);
    harness.goals(true).inspect(&owner).await;
    assert_eq!(harness.questions.list().len(), 1);
    assert_eq!(harness.outcomes(&owner), vec!["waiting:delegation-revoked"]);
}

#[compio::test]
async fn sessions_without_an_active_goal_are_never_inspected() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", false, "manual");
    let _wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let goals = harness.goals(true);
    goals.inspect(&owner).await;
    goals.reconcile(&owner).await;
    assert_eq!(harness.questions.list().len(), 1);
    assert!(harness.outcomes(&owner).is_empty());
}

#[compio::test]
async fn a_request_belongs_only_to_its_nearest_goal_owner() {
    let harness = Harness::new();
    let parent = harness.owner("ses_parent", true, "manual");
    let child = harness.fixture.session_with(
        "ses_child",
        Some("ses_parent"),
        ["manual", "manual", "manual"],
        true,
        None,
    );
    let wait = harness.ask(&child, "que_plan", FAST);
    harness.answers(&parent, DecisionMode::Auto).await;
    harness.answers(&child, DecisionMode::Auto).await;
    let goals = harness.goals(true);
    goals.inspect(&parent).await;
    assert_eq!(harness.questions.list().len(), 1);
    assert!(harness.outcomes(&parent).is_empty());
    assert!(harness.outcomes(&child).is_empty());
    goals.inspect(&child).await;
    ycoding_core::exec::timeout(Duration::from_secs(2), wait)
        .await
        .unwrap();
    assert_eq!(harness.outcomes(&child), vec!["settled:allowed"]);
    assert!(harness.outcomes(&parent).is_empty());
}

#[compio::test]
async fn a_waiting_receipt_survives_a_new_loop_instance_without_a_duplicate() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let _wait = harness.ask(&owner, "que_plain", PLAIN);
    harness.goals(true).inspect(&owner).await;
    harness.goals(true).inspect(&owner).await;
    assert_eq!(harness.questions.list().len(), 1);
    assert_eq!(harness.outcomes(&owner), vec!["waiting:refused"]);
    assert_eq!(harness.synth.0.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn a_native_answer_resumes_the_owner_exactly_once() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let (id, wait) = harness.spending(&owner, "per_plan");
    let goals = harness.goals(true);
    goals.inspect(&owner).await;
    assert_eq!(
        harness.outcomes(&owner),
        vec!["waiting:explicit-decision:purchase-spend"]
    );
    deferred::open(&harness.fixture.store, &owner).await;
    harness.approve(&owner, &id);
    wait.await.unwrap();
    let event = replied(&owner, &question_name(&id), false);
    goals.handle(&event).await;
    goals.handle(&event).await;
    deferred::assert_pending(&harness.fixture.store, &owner);
    assert_eq!(
        *harness.execution.wakes.lock().unwrap(),
        vec![owner.clone()]
    );
    assert_eq!(
        harness.outcomes(&owner),
        vec!["waiting:explicit-decision:purchase-spend", "resumed"]
    );
}

#[compio::test]
async fn a_question_rejection_never_resumes_the_owner() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let (id, wait) = harness.spending(&owner, "per_plan");
    let goals = harness.goals(true);
    goals.inspect(&owner).await;
    harness
        .questions
        .settle_for_session(&owner, &id, None)
        .unwrap();
    assert!(matches!(
        wait.await,
        Err(ycoding_core::tools::policy::questions::Error::Rejected)
    ));
    goals
        .handle(&replied(&owner, &question_name(&id), true))
        .await;
    assert!(harness.execution.wakes.lock().unwrap().is_empty());
    assert_eq!(
        harness.outcomes(&owner),
        vec!["waiting:explicit-decision:purchase-spend"]
    );
}

#[compio::test]
async fn a_running_owner_records_the_resume_without_a_second_wake() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let (id, wait) = harness.spending(&owner, "per_plan");
    let goals = harness.goals(true);
    goals.inspect(&owner).await;
    harness.execution.active.lock().unwrap().push(owner.clone());
    harness.approve(&owner, &id);
    wait.await.unwrap();
    let event = replied(&owner, &question_name(&id), false);
    goals.handle(&event).await;
    harness.execution.active.lock().unwrap().clear();
    goals.handle(&event).await;
    assert!(harness.execution.wakes.lock().unwrap().is_empty());
    assert_eq!(harness.outcomes(&owner).len(), 2);
}

#[compio::test]
async fn a_stopped_goal_does_not_resume_the_owner() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let (id, wait) = harness.spending(&owner, "per_plan");
    let goals = harness.goals(true);
    goals.inspect(&owner).await;
    harness.autonomy.stop(&owner).await.unwrap();
    harness.approve(&owner, &id);
    wait.await.unwrap();
    goals
        .handle(&replied(&owner, &question_name(&id), false))
        .await;
    assert!(harness.execution.wakes.lock().unwrap().is_empty());
    assert_eq!(
        harness.outcomes(&owner),
        vec!["waiting:explicit-decision:purchase-spend"]
    );
}

fn gate(
    validate: impl Fn(question::Request) -> Pin<Box<dyn Future<Output = bool> + Send>>
    + Send
    + Sync
    + 'static,
) -> Gate<question::Request> {
    Gate {
        validate: Arc::new(validate),
        current: Arc::new(|| true),
    }
}

fn open_gate() -> Gate<question::Request> {
    gate(|_| Box::pin(async { true }))
}

fn input(
    questions: &Questions,
    session: &session::Id,
    gate: Gate<question::Request>,
) -> Reconsider<question::Request> {
    let snapshot = questions.snapshots(session, 8).remove(0);
    Reconsider {
        fingerprint: snapshot.fingerprint,
        source: Source {
            coordinator_session_id: session.clone(),
            group_id: None,
            rationale: "The goal loop re-applied the current policy.".into(),
        },
        decision: None,
        answer: None,
        confidence: None,
        gate,
    }
}

fn reason(result: &ycoding_core::coordination::decisions::Reconsidered) -> Option<String> {
    result
        .reason
        .as_ref()
        .map(|reason| reason.as_str().unwrap().to_owned())
}

#[compio::test]
async fn question_reconsider_settles_a_unique_recommendation_only_under_auto() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", false, "manual");
    let wait = harness.ask(&owner, "que_plan", FAST);
    let id = que("que_plan");
    let manual = harness
        .questions
        .reconsider(&id, input(&harness.questions, &owner, open_gate()))
        .await
        .unwrap();
    assert!(!manual.settled);
    assert_eq!(
        reason(&manual).as_deref(),
        Some("explicit-decision:manual-answers")
    );
    assert_eq!(harness.questions.list().len(), 1);
    harness.answers(&owner, DecisionMode::Auto).await;
    let auto = harness
        .questions
        .reconsider(&id, input(&harness.questions, &owner, open_gate()))
        .await
        .unwrap();
    assert!(auto.settled);
    assert_eq!(auto.via, Some("auto-answer"));
    wait.await;
    assert!(harness.questions.list().is_empty());
}

#[compio::test]
async fn question_reconsider_preserves_free_text_and_unmarked_options_without_a_helper() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", false, "manual");
    let _free_wait = harness.ask(&owner, "que_free", "[]");
    let other = harness.owner("ses_plain", false, "manual");
    let _plain_wait = harness.ask(&other, "que_plain", PLAIN);
    harness.answers(&owner, DecisionMode::Auto).await;
    harness.answers(&other, DecisionMode::Auto).await;
    for (id, session) in [("que_free", &owner), ("que_plain", &other)] {
        let result = harness
            .questions
            .reconsider(&que(id), input(&harness.questions, session, open_gate()))
            .await
            .unwrap();
        assert!(!result.settled, "{id}");
        assert_eq!(reason(&result).as_deref(), Some("refused"));
    }
    assert_eq!(harness.questions.list().len(), 2);
}

#[compio::test]
async fn question_reconsider_rejects_stale_fingerprints_and_invalid_delegation() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", false, "manual");
    let _wait = harness.ask_pending(&owner, "que_plan");
    harness.answers(&owner, DecisionMode::Auto).await;
    let id = que("que_plan");
    let mut stale = input(&harness.questions, &owner, open_gate());
    stale.fingerprint = "stale".into();
    let result = harness.questions.reconsider(&id, stale).await.unwrap();
    assert!(!result.settled);
    assert!(reason(&result).is_none());
    let denied = harness
        .questions
        .reconsider(
            &id,
            input(
                &harness.questions,
                &owner,
                gate(|_| Box::pin(async { false })),
            ),
        )
        .await
        .unwrap();
    assert_eq!(reason(&denied).as_deref(), Some("delegation-invalid"));
    assert_eq!(harness.questions.list().len(), 1);
}

#[compio::test]
async fn question_reconsider_fences_an_autonomy_change_before_the_commit() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", false, "manual");
    let _wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let calls = Arc::new(AtomicUsize::new(0));
    let autonomy = harness.autonomy.clone();
    let target = owner.clone();
    let counted = calls.clone();
    let flip = gate(move |_| {
        let autonomy = autonomy.clone();
        let target = target.clone();
        let call = counted.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            if call == 1 {
                autonomy
                    .set_decisions(
                        &target,
                        DecisionChange::new(None, None, Some(DecisionMode::Manual)).unwrap(),
                    )
                    .await
                    .unwrap();
            }
            true
        })
    });
    let result = harness
        .questions
        .reconsider(&que("que_plan"), input(&harness.questions, &owner, flip))
        .await
        .unwrap();
    assert!(!result.settled);
    assert_eq!(reason(&result).as_deref(), Some("stale-assessment"));
    assert_eq!(harness.questions.list().len(), 1);
}

#[compio::test]
async fn question_reconsider_serializes_concurrent_attempts() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", false, "manual");
    let _wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let entered = Arc::new(WaitQueue::new());
    let release = Arc::new(WaitQueue::new());
    let blocked = {
        let entered = entered.clone();
        let release = release.clone();
        gate(move |_| {
            let entered = entered.clone();
            let release = release.clone();
            Box::pin(async move {
                entered.wake();
                let _ = release.wait().await;
                true
            })
        })
    };
    let id = que("que_plan");
    let first = {
        let questions = harness.questions.clone();
        let id = id.clone();
        let request = input(&harness.questions, &owner, blocked);
        ycoding_core::exec::spawn(async move { questions.reconsider(&id, request).await.unwrap() })
    };
    let _ = entered.wait().await;
    let second = harness
        .questions
        .reconsider(&id, input(&harness.questions, &owner, open_gate()))
        .await
        .unwrap();
    assert_eq!(
        reason(&second).as_deref(),
        Some("native-assessment-in-progress")
    );
    release.wake();
    release.wake();
    assert!(first.await.unwrap().settled);
}

impl Harness {
    fn ask_pending(&self, session: &session::Id, id: &str) -> impl Future<Output = ()> {
        self.ask(session, id, FAST)
    }
}

#[compio::test]
async fn autonomy_changes_are_published_once_per_committed_write() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let mut changes = harness.autonomy.changes();
    harness.answers(&owner, DecisionMode::Auto).await;
    assert_eq!(changes.next().await, Some(owner.clone()));
    harness.answers(&owner, DecisionMode::Auto).await;
    assert!(
        ycoding_core::exec::timeout(Duration::from_millis(100), changes.next())
            .await
            .is_err(),
        "an unchanged write publishes nothing"
    );
}

fn locate_with(
    questions: Questions,
    current: Arc<dyn Fn() -> bool + Send + Sync>,
) -> ycoding_core::session::goal_decisions::Locate {
    Arc::new(
        move |_id: session::Id| -> BoxFuture<'static, Option<Located>> {
            let questions = questions.clone();
            let current = current.clone();
            Box::pin(async move {
                Some(Located {
                    permissions: None,
                    guardrails: None,
                    forms: None,
                    questions: Some(questions),
                    shell_active: None,
                    lease: Arc::new(()),
                    is_current: current,
                })
            })
        },
    )
}

#[compio::test]
async fn auto_reconsider_reports_no_fabricated_confidence() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", false, "manual");
    let _wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let result = harness
        .questions
        .reconsider(
            &que("que_plan"),
            input(&harness.questions, &owner, open_gate()),
        )
        .await
        .unwrap();
    assert!(result.settled);
    assert_eq!(result.confidence, None);
}

#[compio::test]
async fn a_duplicate_label_question_does_not_skip_the_independent_candidate() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", false, "manual");
    let duplicated = r#"[{"label":"A","description":"x"},{"label":"A","description":"y"}]"#;
    let _wait = harness.ask_request(closed(&owner, "que_plan", &[duplicated, FAST]));
    harness.answers(&owner, DecisionMode::Auto).await;
    let result = harness
        .questions
        .reconsider(
            &que("que_plan"),
            input(&harness.questions, &owner, open_gate()),
        )
        .await
        .unwrap();
    assert!(!result.settled);
    assert_eq!(reason(&result).as_deref(), Some("invalid-request"));
    assert_eq!(harness.questions.list().len(), 1);
}

#[compio::test]
async fn a_blocked_attempt_never_reinvokes_the_goal_agent_after_a_restart() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let _wait = harness.ask_request(closed(&owner, "que_plan", &[PLAIN]));
    harness.goals(true).inspect(&owner).await;
    assert_eq!(harness.synth.0.load(Ordering::SeqCst), 1);
    assert_eq!(harness.outcomes(&owner), vec!["waiting:refused"]);
    harness.goals(true).inspect(&owner).await;
    harness.goals(true).reconcile(&owner).await;
    assert_eq!(harness.synth.0.load(Ordering::SeqCst), 1);
    assert_eq!(harness.outcomes(&owner), vec!["waiting:refused"]);
    assert_eq!(harness.questions.list().len(), 1);
}

fn data(options: &str) -> domain::Json {
    domain::Json::new(parse_json(&format!(r#"{{"options":{options}}}"#)).unwrap()).unwrap()
}

fn running_child(harness: &Harness, child: &session::Id, parent: &session::Id) {
    let child = child.as_lossless().clone();
    let parent = parent.as_lossless().clone();
    harness
        .fixture
        .store
        .submit(move |tx| {
            TaskTable::insert(
                tx,
                &ycoding_store::session::Task {
                    session_id: child,
                    parent_id: parent,
                    parent_assistant_message_id: Some("msg_parent".into()),
                    tool_call_id: Some("call_child".into()),
                    source: Some(
                        ycoding_store::session::Document::from_domain(
                            &ycoding_schema::tool_invocation::Source::Assistant(
                                ycoding_schema::tool_invocation::AssistantSource {
                                    message_id: ycoding_schema::session_message::Id::new(
                                        "msg_parent",
                                    )
                                    .unwrap(),
                                    call_id: "call_child".into(),
                                },
                            ),
                        )
                        .unwrap(),
                    ),
                    invocation_id: Some("call_child".into()),
                    input_id: "msg_input_child".into(),
                    description: "Work".into(),
                    agent: "test".into(),
                    model: Document::<ycoding_schema::model::Ref>::new(
                        parse_json(r#"{"providerID":"local","id":"test"}"#).unwrap(),
                    )?,
                    prompt_digest: "0".repeat(64).as_str().into(),
                    background: 1,
                    delivery: "steer".into(),
                    state: "running".into(),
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
                    revision: 0,
                    time_created: 1,
                    time_updated: 1,
                },
            )
        })
        .unwrap()
        .wait()
        .unwrap();
}

#[compio::test]
async fn child_question_revocation_between_assessment_and_commit_writes_nothing() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let child = harness.fixture.session_with(
        "ses_child",
        Some("ses_owner"),
        ["manual", "manual", "manual"],
        false,
        None,
    );
    running_child(&harness, &child, &owner);
    let client = harness.fixture.store.client();
    let orchestration =
        orchestration::Service::new(store::Service::new(client.clone()), Arc::new(Idle));
    let asked = orchestration
        .question(
            &child,
            "Which plan?",
            Some(data(r#"["Fast (Recommended)","Slow"]"#)),
        )
        .await
        .unwrap();
    assert!(!asked.auto_answered);
    harness.answers(&child, DecisionMode::Auto).await;

    let flips = Arc::new(AtomicUsize::new(0));
    let revoke = {
        let flips = flips.clone();
        let writer = harness.fixture.store.client();
        let target = owner.clone();
        Arc::new(move || {
            flips.fetch_add(1, Ordering::SeqCst);
            let key = tuple_key(&[KeyPart::String(target.as_lossless())]);
            writer
                .submit(move |tx: &mut Write<'_>| {
                    let mut row = tx.get::<SessionTable>(&key)?.expect("owner row");
                    row.autonomy_revision += 1;
                    SessionTable::put(tx, &row)
                })
                .unwrap()
                .wait()
                .unwrap();
            true
        }) as Arc<dyn Fn() -> bool + Send + Sync>
    };
    let mut options = harness.goals_options_with(true);
    options.locate = locate_with(harness.questions.clone(), revoke);
    let goals = GoalDecisions::new(options);
    goals.inspect(&owner).await;

    assert!(flips.load(Ordering::SeqCst) >= 1);
    assert!(
        store::Service::new(client.clone())
            .pending_list(&child)
            .unwrap()
            .is_empty(),
        "a revoked authority commits no answer"
    );
    let snapshots = orchestration.question_snapshots(&owner).unwrap();
    assert_eq!(snapshots.len(), 1, "the child question stays open");
    assert!(
        harness
            .outcomes(&owner)
            .iter()
            .all(|outcome| !outcome.starts_with("settled")),
        "no settled receipt for a revoked commit"
    );
}

struct CountingProof(AtomicUsize);

impl AuthorityProof for CountingProof {
    fn authority_digest(&self, _session: &session::Id) -> ProofFuture<'_> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("proof".to_owned()) })
    }
}

struct Held(Arc<AtomicBool>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct BlockingProof {
    entered: Arc<WaitQueue>,
    dropped: Arc<AtomicBool>,
}

impl AuthorityProof for BlockingProof {
    fn authority_digest(&self, _session: &session::Id) -> ProofFuture<'_> {
        let held = Held(self.dropped.clone());
        let entered = self.entered.clone();
        Box::pin(async move {
            let _held = held;
            entered.wake();
            std::future::pending::<()>().await;
            Ok("proof".to_owned())
        })
    }
}

fn flood(feed: &Feed, count: usize) {
    for index in 0..count {
        feed.emit(
            Data::QuestionRejected(Box::new(question::RejectedData {
                session_id: session::Id::new("ses_noise").unwrap(),
                request_id: que(&format!("que_noise_{index}")),
            })),
            None,
        )
        .unwrap();
    }
}

async fn until(mut done: impl FnMut() -> bool) {
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        while !done() {
            ycoding_core::exec::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the awaited state was not reached");
}

fn small_feed(harness: &Harness) -> Feed {
    Feed::attach_with(&harness.fixture.store.client(), 16, 2)
}

fn asked(session: &session::Id) -> Data {
    Data::QuestionAsked(Box::new(question(session, "que_plan", FAST)))
}

fn emit_asked_after_a_flood(feed: &Feed, session: &session::Id) {
    flood(feed, 50);
    feed.emit(asked(session), None).unwrap();
}

#[compio::test]
async fn a_flood_past_the_subscriber_capacity_still_settles_the_pending_question_once() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let feed = small_feed(&harness);
    let goals = harness.goals(true);
    let _started = goals.start(&feed, harness.autonomy.clone()).unwrap();
    emit_asked_after_a_flood(&feed, &owner);
    ycoding_core::exec::timeout(Duration::from_secs(5), wait)
        .await
        .unwrap();
    until(|| harness.outcomes(&owner) == vec!["settled:allowed"]).await;
    assert!(harness.questions.list().is_empty());
    assert!(harness.execution.wakes.lock().unwrap().is_empty());
}

#[compio::test]
async fn a_flood_before_the_native_answer_still_resumes_the_owner_exactly_once() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let (id, wait) = harness.spending(&owner, "per_plan");
    let feed = small_feed(&harness);
    let goals = harness.goals(true);
    goals.inspect(&owner).await;
    assert_eq!(
        harness.outcomes(&owner),
        vec!["waiting:explicit-decision:purchase-spend"]
    );
    let started = goals.start(&feed, harness.autonomy.clone()).unwrap();
    harness.approve(&owner, &id);
    wait.await.unwrap();
    flood(&feed, 50);
    let Payload::Ephemeral(reply) = replied(&owner, &question_name(&id), false) else {
        unreachable!("the helper builds an ephemeral reply");
    };
    feed.publish(reply);
    // The durable resumed receipt precedes the asynchronous execution wake.
    until(|| !harness.execution.wakes.lock().unwrap().is_empty()).await;
    started.shutdown().await.unwrap();
    assert_eq!(
        *harness.execution.wakes.lock().unwrap(),
        vec![owner.clone()]
    );
    assert_eq!(
        harness.outcomes(&owner),
        vec!["waiting:explicit-decision:purchase-spend", "resumed"]
    );
}

#[compio::test]
async fn starting_the_loop_never_scans_or_assesses_existing_state() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let feed = small_feed(&harness);
    let goals = harness.goals(true);
    let _started = goals.start(&feed, harness.autonomy.clone()).unwrap();
    let mut wait = Box::pin(wait);
    assert!(
        ycoding_core::exec::timeout(Duration::from_millis(200), &mut wait)
            .await
            .is_err()
    );
    assert_eq!(harness.questions.list().len(), 1);
    assert!(harness.outcomes(&owner).is_empty());
}

#[compio::test]
async fn blocked_gates_prevent_settlement_after_a_flood() {
    for (case, expected) in [
        ("proof", "waiting:authority-unavailable"),
        ("revoked", "waiting:delegation-revoked"),
        ("manual", "waiting:explicit-decision:purchase-spend"),
    ] {
        let harness = Harness::new();
        let owner = harness.owner("ses_owner", true, "manual");
        let _waiting = if case == "manual" {
            let (_, wait) = harness.spending(&owner, "per_plan");
            (Some(wait), None)
        } else {
            (
                None,
                Some(harness.ask_request(question(&owner, "que_plan", FAST))),
            )
        };
        if case != "manual" {
            harness.answers(&owner, DecisionMode::Auto).await;
        }
        if case == "revoked" {
            harness.enabled.store(false, Ordering::SeqCst);
        }
        let feed = small_feed(&harness);
        let goals = harness.goals(case != "proof");
        let _started = goals.start(&feed, harness.autonomy.clone()).unwrap();
        emit_asked_after_a_flood(&feed, &owner);
        until(|| harness.outcomes(&owner) == vec![expected.to_owned()]).await;
        assert_eq!(harness.questions.list().len(), 1, "{case}");
        assert!(harness.execution.wakes.lock().unwrap().is_empty(), "{case}");
    }
}

#[compio::test]
async fn repeated_floods_never_reinvoke_a_blocked_attempt() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let _wait = harness.ask_request(closed(&owner, "que_plan", &[PLAIN]));
    let proof = Arc::new(CountingProof(AtomicUsize::new(0)));
    let mut options = harness.goals_options_with(true);
    options.proof = proof.clone();
    let goals = GoalDecisions::new(options);
    let feed = small_feed(&harness);
    let _started = goals.start(&feed, harness.autonomy.clone()).unwrap();
    let request = closed(&owner, "que_plan", &[PLAIN]);
    flood(&feed, 50);
    feed.emit(Data::QuestionAsked(Box::new(request.clone())), None)
        .unwrap();
    until(|| harness.outcomes(&owner) == vec!["waiting:refused"]).await;
    assert_eq!(harness.synth.0.load(Ordering::SeqCst), 1);
    let first = proof.0.load(Ordering::SeqCst);
    flood(&feed, 50);
    feed.emit(Data::QuestionAsked(Box::new(request)), None)
        .unwrap();
    until(|| proof.0.load(Ordering::SeqCst) > first).await;
    assert_eq!(harness.synth.0.load(Ordering::SeqCst), 1);
    assert_eq!(harness.outcomes(&owner), vec!["waiting:refused"]);
    assert_eq!(harness.questions.list().len(), 1);
}

#[compio::test]
async fn shutdown_aborts_the_subscription_and_an_in_flight_handler() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let _wait = harness.ask(&owner, "que_plan", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let entered = Arc::new(WaitQueue::new());
    let dropped = Arc::new(AtomicBool::new(false));
    let mut options = harness.goals_options_with(true);
    options.proof = Arc::new(BlockingProof {
        entered: entered.clone(),
        dropped: dropped.clone(),
    });
    let goals = GoalDecisions::new(options);
    let feed = small_feed(&harness);
    let started = goals.start(&feed, harness.autonomy.clone()).unwrap();
    emit_asked_after_a_flood(&feed, &owner);
    ycoding_core::exec::timeout(Duration::from_secs(5), entered.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(!dropped.load(Ordering::SeqCst));
    drop(started);
    until(|| dropped.load(Ordering::SeqCst) && feed.subscribers() == 0).await;
    assert_eq!(harness.questions.list().len(), 1);
}

#[compio::test]
async fn autonomy_changes_are_delivered_without_loss_to_a_stalled_subscriber() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    let mut changes = harness.autonomy.changes();
    let writes = 1_100;
    for index in 0..writes {
        let mode = if index % 2 == 0 {
            DecisionMode::Auto
        } else {
            DecisionMode::Manual
        };
        harness.answers(&owner, mode).await;
    }
    for _ in 0..writes {
        assert_eq!(
            ycoding_core::exec::timeout(Duration::from_secs(2), changes.next())
                .await
                .unwrap(),
            Some(owner.clone())
        );
    }
    assert!(
        ycoding_core::exec::timeout(Duration::from_millis(100), changes.next())
            .await
            .is_err()
    );
}

fn fixture_location() -> ycoding_schema::location::Ref {
    ycoding_schema::location::Ref::decode(
        &parse_json(r#"{"directory":"/workspace/project"}"#).unwrap(),
    )
    .unwrap()
}

fn restart_stage(name: &str) -> Option<(std::path::PathBuf, String, Harness)> {
    let Some(root) = std::env::var_os("YCODING_TEST_GOAL_SETTLEMENT_STORE") else {
        let root = std::env::temp_dir().join(format!(
            "{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        for stage in ["write", "recover", "verify"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env("YCODING_TEST_GOAL_SETTLEMENT_STORE", &root)
                .env("YCODING_TEST_GOAL_SETTLEMENT_STAGE", stage)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{stage}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::fs::remove_dir_all(root).unwrap();
        return None;
    };
    let root = std::path::PathBuf::from(root);
    let stage = std::env::var("YCODING_TEST_GOAL_SETTLEMENT_STAGE").unwrap();
    let path = root.join("settings.redb");
    let catalog = ycoding_store::native::catalog(ycoding_store::native::DatabaseKind::Core);
    let store = if stage == "write" {
        ycoding_store::Store::initialize(
            path,
            ycoding_store::Options::core(),
            catalog,
            ycoding_store::Metadata::new([19; 16], 1),
        )
    } else {
        ycoding_store::Store::open(
            path,
            ycoding_store::Options {
                max_snapshots: 1,
                ..ycoding_store::Options::core()
            },
            catalog,
        )
    }
    .unwrap();
    Some((
        root,
        stage,
        Harness::with_fixture(Fixture::with_store(store)),
    ))
}

#[compio::test]
async fn only_the_current_owner_decision_can_run_its_bound_payment_once() {
    use ycoding_core::tools::policy::questions::Error;
    let h = Harness::new();
    let owner = h.owner("ses_payment", true, "auto");
    let other = h.owner("ses_other_payment", true, "auto");
    let effects = AtomicUsize::new(0);
    let effect = |action: &ycoding_core::tools::policy::questions::spending::SpendingAction| {
        assert_eq!(action, &spending_action(&owner, "per_invoice"));
        effects.fetch_add(1, Ordering::SeqCst);
    };
    let register = || {
        h.questions.request_spending(
            spending_action(&owner, "per_invoice"),
            Default::default(),
            effect,
        )
    };
    let (old, cancelled) = register().unwrap();
    assert!(matches!(register(), Err(Error::Duplicate)));
    drop(cancelled);
    let (id, effect_wait) = register().unwrap();
    assert_ne!(old, id);
    let approve = || Some(vec![vec!["Approve this payment".into()]]);
    let goals = h.goals(true);
    goals.inspect(&owner).await;
    h.questions.reconcile_autonomy(&owner).await.unwrap();
    assert_eq!(h.questions.defer_pending(&owner).await.unwrap(), 0);
    assert_eq!(h.synth.0.load(Ordering::SeqCst), 0);
    for (who, which, answer) in [
        (&owner, &old, approve()),
        (&other, &id, approve()),
        (&owner, &id, Some(vec![vec!["Fast (Recommended)".into()]])),
        (
            &owner,
            &id,
            Some(vec![vec!["Approve this payment".into(), "extra".into()]]),
        ),
    ] {
        assert!(h.questions.settle_for_session(who, which, answer).is_err());
    }
    assert!(h.questions.reply(&id, approve().unwrap()).is_err());
    assert!(
        h.questions
            .settle_delegated_for_session(&owner, &id, approve())
            .is_err()
    );
    let forged = replied(&owner, &question_name(&id), false);
    goals.handle(&forged).await;
    goals
        .recover_question_settlements(&owner, None)
        .await
        .unwrap();
    assert!(h.execution.wakes.lock().unwrap().is_empty());
    assert_eq!(
        h.outcomes(&owner),
        ["waiting:explicit-decision:purchase-spend"]
    );
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    h.approve(&owner, &id);
    assert!(
        h.questions
            .settle_for_session(&owner, &id, approve())
            .is_err()
    );
    effect_wait.await.unwrap();
    for _ in 0..2 {
        goals.handle(&forged).await;
        goals
            .recover_question_settlements(&owner, None)
            .await
            .unwrap();
    }
    assert_eq!(*h.execution.wakes.lock().unwrap(), vec![owner.clone()]);
    let reopened = Questions::for_location(
        h.fixture.authority(),
        h.fixture.publisher(),
        h.fixture.permissions(),
        fixture_location(),
    );
    let mut repriced = spending_action(&owner, "per_invoice");
    repriced.minor_units += 1;
    assert!(matches!(
        reopened.request_spending(repriced, Default::default(), effect),
        Err(Error::Duplicate)
    ));
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn informational_answers_in_any_language_never_authorize_a_spending_effect() {
    for text in [
        "Approve purchase of a license?",
        "Charge my card for the recommended plan?",
        "Acheter le forfait recommandé ?",
        "このプランを購入しますか？",
        "How should we format purchase-order IDs?",
    ] {
        let h = Harness::new();
        let owner = h.owner("ses_multilingual", true, "manual");
        let mut ordinary = question(&owner, "que_info", FAST);
        ordinary.questions[0].question = text.into();
        let Admission::Pending(ordinary) = h.questions.ask(ordinary).unwrap() else {
            panic!("expected manual Question");
        };
        let effects = AtomicUsize::new(0);
        let (id, payment) = h
            .questions
            .request_spending(
                spending_action(&owner, "per_invoice"),
                Default::default(),
                |_| {
                    effects.fetch_add(1, Ordering::SeqCst);
                },
            )
            .unwrap();
        h.answers(&owner, DecisionMode::Auto).await;
        h.goals(true).inspect(&owner).await;
        assert_eq!(
            ordinary.await.unwrap().unwrap(),
            vec![vec![ycoding_schema::LosslessString::from(
                "Fast (Recommended)"
            )]]
        );
        assert_eq!(h.questions.list()[0].id, id);
        assert_eq!(effects.load(Ordering::SeqCst), 0);
        h.questions.settle_for_session(&owner, &id, None).unwrap();
        assert!(payment.await.is_err());
        assert_eq!(effects.load(Ordering::SeqCst), 0);
    }
}

#[compio::test]
async fn a_revoked_payment_ceiling_wins_even_after_the_owner_reply() {
    let h = Harness::new();
    let owner = h.owner("ses_revoked_spending", true, "auto");
    let (id, wait) = h
        .questions
        .request_spending(
            spending_action(&owner, "per_revoke"),
            Default::default(),
            |_| panic!("denied effect"),
        )
        .unwrap();
    h.approve(&owner, &id);
    h.fixture
        .rules
        .lock()
        .unwrap()
        .push(ycoding_schema::permission::Rule {
            action: "purchase-spend".into(),
            resource: "*".into(),
            effect: ycoding_schema::permission::Effect("deny".into()),
        });
    assert!(wait.await.is_err());
}

#[compio::test]
async fn stopping_a_spending_invocation_before_dispatch_never_replays_its_effect() {
    use ycoding_core::tools::code_mode::Cancellation;
    for after_reply in [false, true] {
        let h = Harness::new();
        let owner = h.owner("ses_cancelled_charge", true, "auto");
        let cancel = Cancellation::default();
        let (id, wait) = h
            .questions
            .request_spending(
                spending_action(&owner, "per_cancel"),
                cancel.clone(),
                |_| panic!("cancelled payment"),
            )
            .unwrap();
        if after_reply {
            h.approve(&owner, &id);
        }
        cancel.cancel();
        assert!(wait.await.is_err());
        assert!(h.questions.list().is_empty());
        assert!(
            h.questions
                .settle_for_session(&owner, &id, Some(vec![vec!["Approve this payment".into()]]))
                .is_err()
        );
    }
}

#[compio::test]
async fn a_committed_spending_decision_recovers_the_goal_without_replaying_dispatch() {
    use ycoding_core::tools::policy::questions::Error;
    let Some((root, stage, h)) =
        restart_stage("a_committed_spending_decision_recovers_the_goal_without_replaying_dispatch")
    else {
        return;
    };
    let owner = session::Id::new("ses_spending_restart").unwrap();
    let goals = h.goals(true);
    let pipeline =
        ycoding_core::session::read_pipeline::ReadPipeline::for_client(&h.fixture.store.client());
    pipeline.sync().await.unwrap();
    let evidence = root.join("synthetic-effects");
    let register = || {
        h.questions.request_spending(
            spending_action(&owner, "per_once"),
            Default::default(),
            |_| {
                use std::io::Write;
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&evidence)
                    .unwrap()
                    .write_all(b"effect\n")
                    .unwrap();
            },
        )
    };
    if stage == "write" {
        h.owner("ses_spending_restart", true, "auto");
        let (id, wait) = register().unwrap();
        goals.inspect(&owner).await;
        assert!(!evidence.exists());
        assert_eq!(
            h.outcomes(&owner),
            ["waiting:explicit-decision:purchase-spend"]
        );
        h.approve(&owner, &id);
        wait.await.unwrap();
        let feed = small_feed(&h);
        let slow = feed
            .subscribe_types(
                ycoding_core::event_feed::Scope::Global,
                &["question.rejected"],
                || {},
            )
            .unwrap();
        flood(&feed, 64);
        assert!(slow.next().is_err());
    } else {
        assert!(matches!(register(), Err(Error::Duplicate)));
        goals.recover_pending_question_settlements().await.unwrap();
        pipeline.sync().await.unwrap();
        goals.recover_pending_question_settlements().await.unwrap();
        assert_eq!(
            h.outcomes(&owner),
            ["waiting:explicit-decision:purchase-spend", "resumed"]
        );
        assert_eq!(
            *h.execution.wakes.lock().unwrap(),
            if stage == "recover" {
                vec![owner]
            } else {
                vec![]
            }
        );
    }
    assert_eq!(std::fs::read_to_string(evidence).unwrap(), "effect\n");
}

#[compio::test]
async fn moving_a_session_invalidates_its_pending_payment_at_settlement_and_dispatch() {
    for after_reply in [false, true] {
        let h = Harness::new();
        let owner = h.owner("ses_moved_payment", true, "manual");
        let (id, wait) = h
            .questions
            .request_spending(
                spending_action(&owner, "per_moved"),
                Default::default(),
                |_| panic!("payment used an obsolete Location"),
            )
            .unwrap();
        if after_reply {
            h.approve(&owner, &id);
        }
        let member = owner.clone();
        h.fixture
            .store
            .submit(move |tx| {
                let mut row = tx
                    .get::<SessionTable>(&tuple_key(&[KeyPart::String(member.as_lossless())]))?
                    .unwrap();
                row.directory = "/workspace/other-project".into();
                tx.put::<SessionTable>(&row)
            })
            .unwrap()
            .wait()
            .unwrap();
        if !after_reply {
            assert!(
                h.questions
                    .settle_for_session(
                        &owner,
                        &id,
                        Some(vec![vec!["Approve this payment".into()]])
                    )
                    .is_err()
            );
            h.questions.cancel_session(&owner);
        }
        assert!(wait.await.is_err());
    }
}

struct RestartSteer(AtomicUsize, Option<&'static str>);

impl autonomy::Steer for RestartSteer {
    fn steer(&self, _request: autonomy::SteerRequest) -> autonomy::SteerFuture<'_> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let text = self.1;
        Box::pin(async move { text.and_then(autonomy::SteerDecision::parse) })
    }
}

fn lifecycle(harness: &Harness, session: &session::Id, id: &str, type_: &str, data: &str) {
    let session = session.as_lossless().clone();
    let id = id.to_owned();
    let type_ = type_.to_owned();
    let data = parse_json(data).unwrap();
    harness
        .fixture
        .store
        .submit(move |tx| {
            ycoding_store::session::append(
                tx,
                &ycoding_store::session::NewEvent {
                    id: id.into(),
                    aggregate_id: session,
                    created: 5,
                    type_: type_.into(),
                    data,
                },
                None,
            )
            .map(|_| ())
        })
        .unwrap()
        .wait()
        .unwrap();
}

fn shutdown(harness: &Harness, session: &session::Id, id: &str) {
    lifecycle(
        harness,
        session,
        &format!("{id}_started"),
        "session.execution.started.1",
        "{}",
    );
    lifecycle(
        harness,
        session,
        id,
        "session.execution.interrupted.1",
        r#"{"reason":"shutdown"}"#,
    );
}

fn restart_inputs(harness: &Harness, owner: &session::Id) -> Vec<(String, String)> {
    store::Service::new(harness.fixture.store.client())
        .pending_list(owner)
        .unwrap()
        .into_iter()
        .filter(|pending| {
            pending
                .id
                .as_str()
                .is_some_and(|id| id.starts_with("msg_goal_"))
        })
        .map(|pending| {
            (
                pending.id.as_str().unwrap().to_owned(),
                text(field(&pending.data, "text").unwrap()),
            )
        })
        .collect()
}

#[compio::test]
async fn startup_recovery_inspects_every_active_goal_owner_once() {
    let harness = Harness::new();
    let first = harness.owner("ses_first", true, "manual");
    let second = harness.owner("ses_second", true, "manual");
    let idle = harness.owner("ses_idle", false, "manual");
    let first_wait = harness.ask(&first, "que_first", FAST);
    let second_wait = harness.ask(&second, "que_second", FAST);
    let _idle_wait = harness.ask(&idle, "que_idle", FAST);
    for owner in [&first, &second, &idle] {
        harness.answers(owner, DecisionMode::Auto).await;
    }
    let steer = RestartSteer(AtomicUsize::new(0), Some("Resume the work."));
    harness.goals(true).recover_restart(&steer).await;
    ycoding_core::exec::timeout(Duration::from_secs(2), first_wait)
        .await
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(2), second_wait)
        .await
        .unwrap();
    assert_eq!(harness.questions.list().len(), 1);
    assert_eq!(harness.outcomes(&first), vec!["settled:allowed"]);
    assert_eq!(harness.outcomes(&second), vec!["settled:allowed"]);
    assert!(harness.outcomes(&idle).is_empty());
    harness.goals(true).recover_restart(&steer).await;
    assert_eq!(harness.outcomes(&first), vec!["settled:allowed"]);
    assert_eq!(steer.0.load(Ordering::SeqCst), 0);
    assert!(harness.execution.wakes.lock().unwrap().is_empty());
}

#[compio::test]
async fn a_shutdown_interrupted_root_goal_resumes_once_per_interruption() {
    let harness = Harness::new();
    let owner = harness.owner("ses_owner", true, "manual");
    harness.autonomy.advance(&owner).await.unwrap();
    harness.autonomy.report(&owner).await.unwrap();
    shutdown(&harness, &owner, "evt_shutdown_one");
    let steer = RestartSteer(AtomicUsize::new(0), Some("Resume the parser fix."));
    harness.goals(true).recover_restart(&steer).await;
    let inputs = restart_inputs(&harness, &owner);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].1, "Resume the parser fix.");
    let pending = store::Service::new(harness.fixture.store.client())
        .pending_list(&owner)
        .unwrap();
    let metadata = field(field(&pending[0].data, "metadata").unwrap(), "autonomy").unwrap();
    assert_eq!(field(metadata, "restart"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        text(field(&pending[0].data, "description").unwrap()),
        "Goal · restart"
    );
    assert_eq!(
        *harness.execution.wakes.lock().unwrap(),
        vec![owner.clone()]
    );
    let goal = harness.autonomy.get(&owner).unwrap().goal.unwrap();
    assert_eq!((goal.iteration, goal.no_progress), (1, 1));

    harness.goals(true).recover_restart(&steer).await;
    assert_eq!(restart_inputs(&harness, &owner), inputs);
    assert_eq!(steer.0.load(Ordering::SeqCst), 1);
    assert_eq!(harness.execution.wakes.lock().unwrap().len(), 2);

    shutdown(&harness, &owner, "evt_shutdown_two");
    harness.goals(true).recover_restart(&steer).await;
    assert_eq!(restart_inputs(&harness, &owner).len(), 2);
}

#[compio::test]
async fn crash_settled_roots_and_unprocessed_inputs_resume_with_a_fallback_steer() {
    let harness = Harness::new();
    let crashed = harness.owner("ses_crashed", true, "manual");
    lifecycle(
        &harness,
        &crashed,
        "evt_crash_started",
        "session.execution.started.1",
        "{}",
    );
    lifecycle(
        &harness,
        &crashed,
        "evt_crash",
        "session.execution.failed.1",
        r#"{"error":{"type":"interrupted","message":"The server stopped before this run finished"}}"#,
    );
    let queued = harness.owner("ses_queued", true, "manual");
    store::Service::new(harness.fixture.store.client())
        .admit_input(ycoding_core::session::pending::Request {
            id: ycoding_schema::session_message::Id::new("msg_user_queued").unwrap(),
            session_id: queued.clone(),
            input: ycoding_schema::session_pending::Message::decode(
                &parse_json(
                    r#"{"type":"synthetic","data":{"text":"Keep going"},"delivery":"steer"}"#,
                )
                .unwrap(),
            )
            .unwrap(),
            event_id: ycoding_schema::event::Id::new("evt_queued").unwrap(),
            created: 6,
        })
        .await
        .unwrap();
    let steer = RestartSteer(AtomicUsize::new(0), None);
    harness.goals(true).recover_restart(&steer).await;
    for owner in [&crashed, &queued] {
        let inputs = restart_inputs(&harness, owner);
        assert_eq!(inputs.len(), 1, "{owner:?}");
        assert!(
            inputs[0]
                .1
                .starts_with("The service restarted before this goal iteration finished.")
        );
    }
    let mut wakes = harness.execution.wakes.lock().unwrap().clone();
    wakes.sort();
    assert_eq!(wakes, vec![crashed, queued]);
}

#[compio::test]
async fn restart_does_not_turn_a_deferred_wait_into_a_retry() {
    let harness = Harness::new();
    let owner = harness.owner("ses_deferred", true, "manual");
    deferred::open(&harness.fixture.store, &owner).await;
    shutdown(&harness, &owner, "evt_shutdown_wait");
    let steer = RestartSteer(
        AtomicUsize::new(0),
        Some("KIND: wait\nFOCUS: review\nDIRECTIVE: Await the user's choice."),
    );
    harness.goals(true).recover_restart(&steer).await;
    assert_eq!(steer.0.load(Ordering::SeqCst), 1);
    assert!(restart_inputs(&harness, &owner).is_empty());
    assert!(harness.execution.wakes.lock().unwrap().is_empty());
    deferred::assert_pending(&harness.fixture.store, &owner);
}

#[compio::test]
async fn deferred_review_allows_one_restart_input_and_no_decision() {
    let harness = Harness::new();
    let owner = harness.owner("ses_deferred", true, "manual");
    deferred::open(&harness.fixture.store, &owner).await;
    shutdown(&harness, &owner, "evt_shutdown_deferred");
    let steer = RestartSteer(AtomicUsize::new(0), Some("Verify the other file."));
    for _ in 0..2 {
        harness.goals(true).recover_restart(&steer).await;
    }
    assert_eq!(restart_inputs(&harness, &owner).len(), 1);
    assert_eq!(steer.0.load(Ordering::SeqCst), 1);
    assert!(harness.execution.wakes.lock().unwrap().contains(&owner));
    assert!(harness.outcomes(&owner).is_empty());
    deferred::assert_pending(&harness.fixture.store, &owner);
}

#[compio::test]
async fn restart_continuation_respects_the_owner_resume_gates() {
    let harness = Harness::new();
    let succeeded = harness.owner("ses_succeeded", true, "manual");
    lifecycle(
        &harness,
        &succeeded,
        "evt_ok_started",
        "session.execution.started.1",
        "{}",
    );
    lifecycle(
        &harness,
        &succeeded,
        "evt_ok",
        "session.execution.succeeded.1",
        "{}",
    );
    let user = harness.owner("ses_user", true, "manual");
    lifecycle(
        &harness,
        &user,
        "evt_user_started",
        "session.execution.started.1",
        "{}",
    );
    lifecycle(
        &harness,
        &user,
        "evt_user",
        "session.execution.interrupted.1",
        r#"{"reason":"user"}"#,
    );
    let stopped = harness.owner("ses_stopped", false, "manual");
    shutdown(&harness, &stopped, "evt_stopped");
    let reviewed = harness.owner("ses_reviewed", true, "manual");
    shutdown(&harness, &reviewed, "evt_reviewed");
    harness.fixture.store.submit(|tx| {
        ycoding_store::session::append(tx, &ycoding_store::session::NewEvent { id: "evt_review_restart".into(), aggregate_id: "ses_reviewed".into(), created: 7, type_: "session.review.deferred.1".into(), data: parse_json(r#"{"sessionID":"ses_reviewed","itemID":"rvw_restart","kind":"question","reason":"free_text","origin":{"requestID":"frm_restart"},"payload":{"type":"form","title":"Plan","fields":[{"key":"plan","type":"string","required":true}]}}"#).unwrap() }, None).map(|_| ())
    }).unwrap().wait().unwrap();
    let archived = harness.owner("ses_archived", true, "manual");
    shutdown(&harness, &archived, "evt_archived");
    harness
        .fixture
        .store
        .submit(|tx| {
            let mut row = tx
                .get::<SessionTable>(&tuple_key(&[KeyPart::String(&"ses_archived".into())]))?
                .unwrap();
            row.time_archived = Some(8);
            tx.put::<SessionTable>(&row)
        })
        .unwrap()
        .wait()
        .unwrap();
    harness.owner("ses_parent", false, "manual");
    let child = harness.fixture.session_with(
        "ses_child",
        Some("ses_parent"),
        ["manual", "manual", "manual"],
        true,
        None,
    );
    shutdown(&harness, &child, "evt_child");
    let running = harness.owner("ses_running", true, "manual");
    shutdown(&harness, &running, "evt_running");
    harness
        .execution
        .active
        .lock()
        .unwrap()
        .push(running.clone());
    let steer = RestartSteer(AtomicUsize::new(0), Some("Resume."));
    harness.goals(true).recover_restart(&steer).await;
    for owner in [
        &succeeded, &user, &stopped, &reviewed, &archived, &child, &running,
    ] {
        assert!(restart_inputs(&harness, owner).is_empty(), "{owner:?}");
    }
    assert_eq!(steer.0.load(Ordering::SeqCst), 0);
    assert!(harness.execution.wakes.lock().unwrap().is_empty());
}

#[compio::test]
async fn durable_goal_triggers_committed_while_stopped_catch_up_from_cursor() {
    use ycoding_core::session::goal_decisions::CONSUMER;
    use ycoding_store::{
        analytics::facts,
        session::{NewEvent, append},
    };

    let harness = Harness::new();
    let owner = harness.owner("ses_crash_goal", true, "manual");
    let first_feed = Feed::attach(&harness.fixture.store.client());
    let started = harness
        .goals(true)
        .start(&first_feed, harness.autonomy.clone())
        .unwrap();
    until(|| {
        let pos = facts::position(&harness.fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
        pos.high_water > 0 && pos.cursor == pos.high_water
    })
    .await;
    started.shutdown().await.unwrap();

    let before = facts::position(&harness.fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
    assert_eq!(before.cursor, before.high_water);

    let wait = harness.ask(&owner, "que_crash_goal", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    harness
        .fixture
        .store
        .submit(|tx| {
            append(
                tx,
                &NewEvent {
                    id: "evt_goal_crash_trigger".into(),
                    aggregate_id: "ses_crash_goal".into(),
                    created: 9,
                    type_: "session.context.observed.1".into(),
                    data: parse_json(
                        r#"{"sessionID":"ses_crash_goal","source":"session-state","text":"resumed"}"#,
                    )
                    .unwrap(),
                },
                None,
            )?;
            Ok(())
        })
        .unwrap()
        .wait()
        .unwrap();

    let during = facts::position(&harness.fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
    assert_eq!(during.cursor, before.cursor);
    assert!(during.high_water > during.cursor);
    assert!(harness.outcomes(&owner).is_empty());

    let second_feed = Feed::attach(&harness.fixture.store.client());
    let restarted = harness
        .goals(true)
        .start(&second_feed, harness.autonomy.clone())
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), wait)
        .await
        .unwrap();
    until(|| {
        let pos = facts::position(&harness.fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
        harness.outcomes(&owner) == vec!["settled:allowed"] && pos.cursor == pos.high_water
    })
    .await;

    let after = facts::position(&harness.fixture.store.snapshot().unwrap(), CONSUMER).unwrap();
    assert_eq!(after.cursor, after.high_water);
    assert!(after.cursor >= during.high_water);
    assert!(harness.questions.list().is_empty());
    restarted.shutdown().await.unwrap();
}

#[compio::test]
async fn startup_recovery_passes_over_a_goal_owner_that_cannot_be_read() {
    let harness = Harness::new();
    let cut = harness.owner("ses_cut", true, "manual");
    let owner = harness.owner("ses_first", true, "manual");
    let wait = harness.ask(&owner, "que_first", FAST);
    harness.answers(&owner, DecisionMode::Auto).await;
    let key = tuple_key(&[KeyPart::String(cut.as_lossless())]);
    let stored = key.clone();
    harness
        .fixture
        .store
        .submit(move |tx| {
            let row = tx.get::<SessionTable>(&stored)?.unwrap();
            tx.put::<cut_support::Cut<SessionTable>>(&row)
        })
        .unwrap()
        .wait()
        .unwrap();
    let steer = RestartSteer(AtomicUsize::new(0), Some("Resume the work."));

    harness.goals(true).recover_restart(&steer).await;

    ycoding_core::exec::timeout(Duration::from_secs(2), wait)
        .await
        .unwrap();
    assert_eq!(harness.outcomes(&owner), vec!["settled:allowed"]);
    assert!(
        harness
            .fixture
            .store
            .snapshot()
            .unwrap()
            .get::<SessionTable>(&key)
            .is_err()
    );
}
