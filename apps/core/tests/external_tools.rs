include!("policy_fixture.rs");

use maitake_sync::{Semaphore, WaitQueue};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use ycoding_ai::llm::{ToolDefinition, ToolOutput};
use ycoding_core::{
    session::store,
    tools::{
        code_mode::Cancellation,
        external::{
            CatalogScope, Controls, CurrentCheck, Error, ExternalFuture, Outcome, Principal,
            Request, Scope, Service, SessionResolver,
        },
        registry::Failure,
    },
};
use ycoding_schema::{JsonValue, LosslessString, session, tool_invocation};

struct Control {
    calls: AtomicUsize,
    started: WaitQueue,
    release: Semaphore,
    duplicate: bool,
}

impl Controls for Control {
    fn catalog(&self) -> Vec<ToolDefinition> {
        let definition = ToolDefinition {
            name: "session_remove".into(),
            description: "Remove a synthetic Session".into(),
            input_schema: JsonValue::Object(Default::default()),
            output_schema: Some(JsonValue::Object(Default::default())),
            cache: None,
            metadata: None,
            native: None,
        };
        if self.duplicate {
            return vec![definition.clone(), definition];
        }
        vec![definition]
    }

    fn validate<'a>(
        &'a self,
        _: &'a Principal,
        _: &'a Request,
        _: CurrentCheck,
        _: Cancellation,
    ) -> ExternalFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn invoke<'a>(
        &'a self,
        _: &'a Principal,
        _: &'a Request,
        _: CurrentCheck,
        _: Cancellation,
    ) -> ExternalFuture<'a, Outcome> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.started.wake();
            self.release.acquire(1).await.unwrap().forget();
            Ok(Outcome::Completed(ToolOutput {
                structured: JsonValue::Bool(true),
                content: Vec::new(),
            }))
        })
    }
}

struct NoSessions;

impl SessionResolver for NoSessions {
    fn catalog<'a>(
        &'a self,
        _: &'a session::Id,
        _: CurrentCheck,
        _: Cancellation,
    ) -> ExternalFuture<'a, CatalogScope> {
        Box::pin(async { Err(Failure::Defect("unexpected Session resolution".into())) })
    }

    fn resolve<'a>(
        &'a self,
        _: &'a session::Id,
        _: tool_invocation::Source,
        _: CurrentCheck,
        _: Cancellation,
    ) -> ExternalFuture<'a, Scope> {
        Box::pin(async { Err(Failure::Defect("unexpected Session resolution".into())) })
    }
}

struct CountingSessions(AtomicUsize);

impl SessionResolver for CountingSessions {
    fn catalog<'a>(
        &'a self,
        _: &'a session::Id,
        _: CurrentCheck,
        _: Cancellation,
    ) -> ExternalFuture<'a, CatalogScope> {
        Box::pin(async { Err(Failure::Defect("unexpected Session catalog".into())) })
    }

    fn resolve<'a>(
        &'a self,
        _: &'a session::Id,
        _: tool_invocation::Source,
        _: CurrentCheck,
        _: Cancellation,
    ) -> ExternalFuture<'a, Scope> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(Failure::Defect("unexpected Session resolution".into())) })
    }
}

struct ReplayControl(AtomicBool);

impl Controls for ReplayControl {
    fn catalog(&self) -> Vec<ToolDefinition> {
        self.0
            .load(Ordering::SeqCst)
            .then(|| ToolDefinition {
                name: "model_tool".into(),
                description: "Synthetic changing control".into(),
                input_schema: JsonValue::Object(Default::default()),
                output_schema: None,
                cache: None,
                metadata: None,
                native: None,
            })
            .into_iter()
            .collect()
    }

    fn validate<'a>(
        &'a self,
        _: &'a Principal,
        _: &'a Request,
        _: CurrentCheck,
        _: Cancellation,
    ) -> ExternalFuture<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    fn invoke<'a>(
        &'a self,
        _: &'a Principal,
        _: &'a Request,
        _: CurrentCheck,
        _: Cancellation,
    ) -> ExternalFuture<'a, Outcome> {
        Box::pin(async {
            Ok(Outcome::Completed(ToolOutput {
                structured: JsonValue::Bool(true),
                content: Vec::new(),
            }))
        })
    }
}

fn current() -> CurrentCheck {
    Arc::new(|| Box::pin(async { Ok(()) }))
}

fn tracked_current(
    checks: Arc<AtomicUsize>,
    ready: Arc<WaitQueue>,
    allowed: Arc<AtomicBool>,
) -> CurrentCheck {
    Arc::new(move || {
        let checks = checks.clone();
        let ready = ready.clone();
        let allowed = allowed.clone();
        Box::pin(async move {
            if checks.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                ready.wake();
            }
            if !allowed.load(Ordering::SeqCst) {
                return Err(Failure::Cancelled);
            }
            Ok(())
        })
    })
}

fn operation(id: &str, key: u8) -> (Principal, Request) {
    let id = LosslessString::from(id);
    (
        Principal::new(
            tool_invocation::ExternalSource {
                invocation_id: id.clone(),
            },
            [key; 32],
        ),
        Request {
            id,
            target: None,
            name: "session_remove".into(),
            input: JsonValue::Object(Default::default()),
        },
    )
}

#[compio::test]
async fn exact_live_control_retry_joins_one_execution_without_resolving_removed_target() {
    let fixture = Fixture::default();
    let control = Arc::new(Control {
        calls: AtomicUsize::new(0),
        started: WaitQueue::new(),
        release: Semaphore::new(0),
        duplicate: false,
    });
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        control.clone(),
        Arc::new(NoSessions),
    );
    let request_id = LosslessString::from("request_one");
    let principal = Principal::new(
        tool_invocation::ExternalSource {
            invocation_id: request_id.clone(),
        },
        [7; 32],
    );
    let request = Request {
        id: request_id,
        target: Some(session::Id::new("ses_removed_by_control").unwrap()),
        name: "session_remove".into(),
        input: JsonValue::Object(Default::default()),
    };
    let first = ycoding_core::exec::spawn({
        let service = service.clone();
        let principal = principal.clone();
        let request = request.clone();
        async move {
            service
                .invoke(&principal, request, current(), Cancellation::default())
                .await
        }
    });
    let _ = control.started.wait().await;
    let second = ycoding_core::exec::spawn({
        let service = service.clone();
        let principal = principal.clone();
        async move {
            service
                .invoke(&principal, request, current(), Cancellation::default())
                .await
        }
    });
    control.release.add_permits(1);
    assert!(matches!(
        first.await.unwrap().unwrap(),
        Outcome::Completed(_)
    ));
    assert!(matches!(
        second.await.unwrap().unwrap(),
        Outcome::Completed(_)
    ));
    assert_eq!(control.calls.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn known_pre_dispatch_rejection_replays_as_failed_not_unknown() {
    let fixture = Fixture::default();
    let control = Arc::new(Control {
        calls: AtomicUsize::new(0),
        started: WaitQueue::new(),
        release: Semaphore::new(0),
        duplicate: false,
    });
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        control.clone(),
        Arc::new(NoSessions),
    );
    let request_id = LosslessString::from("request_rejected");
    let principal = Principal::new(
        tool_invocation::ExternalSource {
            invocation_id: request_id.clone(),
        },
        [8; 32],
    );
    let request = Request {
        id: request_id,
        target: None,
        name: "unknown_control".into(),
        input: JsonValue::Object(Default::default()),
    };
    assert!(matches!(
        service
            .invoke(
                &principal,
                request.clone(),
                current(),
                Cancellation::default()
            )
            .await
            .unwrap(),
        Outcome::Failed(_)
    ));
    assert!(matches!(
        service
            .invoke(&principal, request, current(), Cancellation::default())
            .await
            .unwrap(),
        Outcome::Failed(_)
    ));
    assert_eq!(control.calls.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn model_tool_resolution_requires_native_target_admission() {
    let fixture = Fixture::default();
    let control = Arc::new(Control {
        calls: AtomicUsize::new(0),
        started: WaitQueue::new(),
        release: Semaphore::new(0),
        duplicate: false,
    });
    let resolver = Arc::new(CountingSessions(AtomicUsize::new(0)));
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        control,
        resolver.clone(),
    );
    let (principal, mut request) = operation("request_native_gate", 31);
    request.target = Some(session::Id::new("ses_target").unwrap());
    request.name = "model_tool".into();
    assert_eq!(
        service
            .invoke(&principal, request, current(), Cancellation::default())
            .await
            .unwrap(),
        Outcome::Cancelled
    );
    assert_eq!(resolver.0.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn model_tool_catalog_requires_native_target_admission() {
    let fixture = Fixture::default();
    let resolver = Arc::new(CountingSessions(AtomicUsize::new(0)));
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        Arc::new(Control {
            calls: AtomicUsize::new(0),
            started: WaitQueue::new(),
            release: Semaphore::new(0),
            duplicate: false,
        }),
        resolver.clone(),
    );
    assert!(matches!(
        service
            .catalog(
                Some(&session::Id::new("ses_target").unwrap()),
                None,
                current(),
                Cancellation::default()
            )
            .await,
        Err(Error::Execution(Failure::Cancelled))
    ));
    assert_eq!(resolver.0.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn model_tool_replay_requires_native_target_admission() {
    let fixture = Fixture::default();
    let control = Arc::new(ReplayControl(AtomicBool::new(true)));
    let resolver = Arc::new(CountingSessions(AtomicUsize::new(0)));
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        control.clone(),
        resolver.clone(),
    );
    let (principal, mut request) = operation("request_native_replay", 32);
    request.target = Some(session::Id::new("ses_target").unwrap());
    request.name = "model_tool".into();
    assert!(matches!(
        service
            .invoke(
                &principal,
                request.clone(),
                current(),
                Cancellation::default()
            )
            .await
            .unwrap(),
        Outcome::Completed(_)
    ));
    control.0.store(false, Ordering::SeqCst);
    assert_eq!(
        service
            .invoke(&principal, request, current(), Cancellation::default())
            .await
            .unwrap(),
        Outcome::Cancelled
    );
    assert_eq!(resolver.0.load(Ordering::SeqCst), 0);
}

#[compio::test]
async fn dropped_dispatched_invocation_retries_as_unknown_without_replay() {
    let fixture = Fixture::default();
    let control = Arc::new(Control {
        calls: AtomicUsize::new(0),
        started: WaitQueue::new(),
        release: Semaphore::new(0),
        duplicate: false,
    });
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        control.clone(),
        Arc::new(NoSessions),
    );
    let (principal, request) = operation("request_dropped", 9);
    let mut running = ycoding_core::exec::spawn({
        let service = service.clone();
        let principal = principal.clone();
        let request = request.clone();
        async move {
            service
                .invoke(&principal, request, current(), Cancellation::default())
                .await
        }
    });
    let _ = control.started.wait().await;
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    assert_eq!(
        service
            .invoke(&principal, request, current(), Cancellation::default())
            .await
            .unwrap(),
        Outcome::OutcomeUnknown
    );
    assert_eq!(control.calls.load(Ordering::SeqCst), 1);
}

#[compio::test]
async fn cancelled_joiner_stops_waiting_without_receiving_the_owner_output() {
    let fixture = Fixture::default();
    let control = Arc::new(Control {
        calls: AtomicUsize::new(0),
        started: WaitQueue::new(),
        release: Semaphore::new(0),
        duplicate: false,
    });
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        control.clone(),
        Arc::new(NoSessions),
    );
    let (principal, request) = operation("request_cancelled_joiner", 10);
    let owner = ycoding_core::exec::spawn({
        let service = service.clone();
        let principal = principal.clone();
        let request = request.clone();
        async move {
            service
                .invoke(&principal, request, current(), Cancellation::default())
                .await
        }
    });
    let _ = control.started.wait().await;
    let checks = Arc::new(AtomicUsize::new(0));
    let ready = Arc::new(WaitQueue::new());
    let allowed = Arc::new(AtomicBool::new(true));
    let cancellation = Cancellation::default();
    let joiner = ycoding_core::exec::spawn({
        let service = service.clone();
        let principal = principal.clone();
        let request = request.clone();
        let current = tracked_current(checks, ready.clone(), allowed);
        let cancellation = cancellation.clone();
        async move {
            service
                .invoke(&principal, request, current, cancellation)
                .await
        }
    });
    let _ = ready.wait().await;
    cancellation.cancel();
    assert!(matches!(
        joiner.await.unwrap(),
        Err(Error::Execution(Failure::Cancelled))
    ));
    control.release.add_permits(1);
    assert!(matches!(
        owner.await.unwrap().unwrap(),
        Outcome::Completed(_)
    ));
}

#[compio::test]
async fn revoked_joiner_cannot_receive_the_owner_output() {
    let fixture = Fixture::default();
    let control = Arc::new(Control {
        calls: AtomicUsize::new(0),
        started: WaitQueue::new(),
        release: Semaphore::new(0),
        duplicate: false,
    });
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        control.clone(),
        Arc::new(NoSessions),
    );
    let (principal, request) = operation("request_revoked_joiner", 11);
    let owner = ycoding_core::exec::spawn({
        let service = service.clone();
        let principal = principal.clone();
        let request = request.clone();
        async move {
            service
                .invoke(&principal, request, current(), Cancellation::default())
                .await
        }
    });
    let _ = control.started.wait().await;
    let checks = Arc::new(AtomicUsize::new(0));
    let ready = Arc::new(WaitQueue::new());
    let allowed = Arc::new(AtomicBool::new(true));
    let joiner = ycoding_core::exec::spawn({
        let service = service.clone();
        let principal = principal.clone();
        let current = tracked_current(checks, ready.clone(), allowed.clone());
        async move {
            service
                .invoke(&principal, request, current, Cancellation::default())
                .await
        }
    });
    let _ = ready.wait().await;
    allowed.store(false, Ordering::SeqCst);
    control.release.add_permits(1);
    assert!(matches!(
        owner.await.unwrap().unwrap(),
        Outcome::Completed(_)
    ));
    assert!(matches!(
        joiner.await.unwrap(),
        Err(Error::Execution(Failure::Cancelled))
    ));
}

#[compio::test]
async fn active_invocation_capacity_fails_closed_and_recovers_after_settlement() {
    let fixture = Fixture::default();
    let control = Arc::new(Control {
        calls: AtomicUsize::new(0),
        started: WaitQueue::new(),
        release: Semaphore::new(0),
        duplicate: false,
    });
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        control.clone(),
        Arc::new(NoSessions),
    );
    let mut running = Vec::new();
    for index in 0..128 {
        let service = service.clone();
        let (principal, request) = operation(&format!("request_capacity_{index}"), index as u8);
        running.push(ycoding_core::exec::spawn(async move {
            service
                .invoke(&principal, request, current(), Cancellation::default())
                .await
        }));
    }
    while control.calls.load(Ordering::SeqCst) < 128 {
        let _ = control.started.wait().await;
    }
    let (principal, request) = operation("request_over_capacity", 255);
    assert!(matches!(
        service
            .invoke(&principal, request, current(), Cancellation::default())
            .await,
        Err(Error::Capacity)
    ));
    control.release.add_permits(128);
    for invocation in running {
        assert!(matches!(
            invocation.await.unwrap().unwrap(),
            Outcome::Completed(_)
        ));
    }
    let (principal, request) = operation("request_after_capacity", 254);
    let invocation = ycoding_core::exec::spawn({
        let service = service.clone();
        async move {
            service
                .invoke(&principal, request, current(), Cancellation::default())
                .await
        }
    });
    let _ = control.started.wait().await;
    control.release.add_permits(1);
    assert!(matches!(
        invocation.await.unwrap().unwrap(),
        Outcome::Completed(_)
    ));
}

#[compio::test]
async fn catalog_rejects_duplicate_control_names_instead_of_deduplicating() {
    let fixture = Fixture::default();
    let service = Service::new(
        store::Service::new(fixture.store.client()),
        Arc::new(Control {
            calls: AtomicUsize::new(0),
            started: WaitQueue::new(),
            release: Semaphore::new(0),
            duplicate: true,
        }),
        Arc::new(NoSessions),
    );
    assert!(matches!(
        service
            .catalog(None, None, current(), Cancellation::default())
            .await,
        Err(Error::Conflict)
    ));
}
