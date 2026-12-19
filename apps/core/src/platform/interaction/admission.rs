use super::{Authority, Error, Reservation, Source, Value, now};
use crate::{
    platform::computer::Future,
    session::{execution::Execution, pending::Request, prompt_cache::sha256},
};
use std::sync::Arc;
use ycoding_schema::{event, session, session_delivery, session_message, session_pending};

pub(super) type Submit = fn(Request) -> Future<'static, Result<(), Error>>;

pub(super) fn submit(input: Request) -> Future<'static, Result<(), Error>> {
    Box::pin(async move {
        Execution::global()
            .ok_or(Error("unavailable"))?
            .prompt(input, None)
            .await
            .map_err(|_| Error("admission_failed"))?;
        Ok(())
    })
}

pub async fn steer(
    authority: &Arc<Authority>,
    session: &str,
    generation: &str,
    request: &str,
    instruction: &str,
    source: Source,
) -> Result<Value, Error> {
    begin(
        authority,
        session,
        generation,
        request,
        instruction,
        source,
        submit,
    )
    .await
}

pub(super) fn begin(
    authority: &Arc<Authority>,
    session: &str,
    generation: &str,
    request: &str,
    instruction: &str,
    source: Source,
    admit: Submit,
) -> Future<'static, Result<Value, Error>> {
    let reservation = authority.reserve_steer(session, generation, request, instruction, source);
    let authority = authority.clone();
    let session = session.to_owned();
    let generation = generation.to_owned();
    let request = request.to_owned();
    let instruction = instruction.to_owned();
    Box::pin(async move {
        if let Reservation::Committed(view) = reservation? {
            return Ok(view);
        }
        let digest = sha256(&format!("{session}\0{generation}\0{request}"));
        let message = format!("msg_live_{digest}");
        let result = async {
            let input = Request {
                id: session_message::Id::new(message.clone()).map_err(|_| Error("invalid"))?,
                session_id: session::Id::new(session.as_str()).map_err(|_| Error("invalid"))?,
                input: session_pending::Message::User(session_pending::UserMessage {
                    data: session_pending::UserData {
                        text: instruction.into(),
                        files: None,
                        agents: None,
                        metadata: None,
                    },
                    delivery: session_delivery::Delivery::Steer,
                }),
                event_id: event::Id::new(format!("evt_live_{digest}"))
                    .map_err(|_| Error("invalid"))?,
                created: now() as i64,
            };
            admit(input).await
        }
        .await;
        if let Err(error) = result {
            authority.release_steer(&session, &generation, &request);
            return Err(error);
        }
        authority.commit_steer(&session, &generation, &request, &message)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{
        computer,
        interaction::{Capabilities, Control, Driver, Fence, Native, Operation, Options},
    };
    use see::sync as watch;
    use serde_json::json;
    use std::sync::{
        Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    const SESSION: &str = "ses_admission_fixture";
    const TARGET: &str = "50000000-0000-4000-8000-000000000001";
    const LEASE: &str = "50000000-0000-4000-8000-000000000002";
    const ELEMENT: &str = "50000000-0000-4000-8000-000000000003";
    const REQUEST: &str = "steer-request-1";
    const TEXT: &str = "Set parallel jobs to 8";

    #[derive(Default)]
    struct Window {
        fences: Mutex<Vec<Fence>>,
        performed: AtomicUsize,
    }
    impl Driver for Window {
        fn platform(&self) -> &'static str {
            "macos"
        }
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                attended: true,
                ..Capabilities::default()
            }
        }
        fn fence(&self, _: &str, fence: Fence) {
            self.fences.lock().unwrap().push(fence);
        }
        fn call(
            &self,
            operation: Operation,
            _: Value,
            _: watch::Receiver<bool>,
        ) -> computer::Future<'_, Result<Value, Error>> {
            if operation == Operation::Perform {
                self.performed.fetch_add(1, Ordering::SeqCst);
            }
            Box::pin(async move {
                Ok(match operation {
                    Operation::Inventory => {
                        json!([{"kind":"macos-window","id":TARGET,"label":"Synthetic","bundleID":"local.synthetic.Example"}])
                    }
                    Operation::Attach => json!({"id":LEASE}),
                    Operation::Observe => {
                        json!({"revision":1,"elements":[{"id":ELEMENT,"role":"AXButton","label":"Apply","actions":["press"],"editable":false}]})
                    }
                    Operation::Perform => json!({"outcome":"applied"}),
                    Operation::Resume => json!(true),
                    Operation::Run | Operation::Preview | Operation::Detach => Value::Null,
                })
            })
        }
    }

    struct Fixture {
        authority: Arc<Authority>,
        window: Arc<Window>,
        facts: Arc<Mutex<Vec<Value>>>,
        generation: String,
    }

    async fn fixture() -> Fixture {
        let facts = Arc::new(Mutex::new(Vec::new()));
        let recorded = facts.clone();
        let authority = Authority::new(Options {
            record: Arc::new(move |_, fact| recorded.lock().unwrap().push(fact)),
            ..Options::default()
        });
        let window = Arc::new(Window::default());
        let native: Native = authority.register("macos", window.clone()).unwrap();
        let pending = authority
            .request_control(SESSION, json!({"platform":"macos"}), Control::Attended)
            .unwrap();
        let candidate = native.pending()[0]["candidateID"]
            .as_str()
            .unwrap()
            .to_owned();
        native.inventory(&candidate).await;
        assert!(
            native
                .approve(json!({"candidateID":candidate,"sessionID":SESSION,"targetID":TARGET,"authorization":"native-proof"}))
                .await
        );
        Fixture {
            authority,
            window,
            facts,
            generation: pending["generation"].as_str().unwrap().to_owned(),
        }
    }

    impl Fixture {
        fn instructions(&self) -> usize {
            self.facts
                .lock()
                .unwrap()
                .iter()
                .filter(|fact| matches!(fact["kind"].as_str(), Some("instruction" | "correction")))
                .count()
        }
        fn state(&self) -> Value {
            self.authority.status(SESSION)["state"].clone()
        }
        fn blocked(&self) -> bool {
            self.window
                .fences
                .lock()
                .unwrap()
                .iter()
                .any(|fence| matches!(fence, Fence::Block))
        }
    }

    fn stalled_gate() -> &'static (async_channel::Sender<()>, async_channel::Receiver<()>) {
        static GATE: OnceLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
            OnceLock::new();
        GATE.get_or_init(async_channel::unbounded)
    }

    fn stalled(_: Request) -> Future<'static, Result<(), Error>> {
        Box::pin(async {
            let _ = stalled_gate().1.recv().await;
            Ok(())
        })
    }

    static COUNTED: AtomicUsize = AtomicUsize::new(0);
    static REFUSED: AtomicUsize = AtomicUsize::new(0);

    fn counted(_: Request) -> Future<'static, Result<(), Error>> {
        COUNTED.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }

    fn refused(_: Request) -> Future<'static, Result<(), Error>> {
        REFUSED.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(Error("admission_failed")) })
    }

    fn uncounted(_: Request) -> Future<'static, Result<(), Error>> {
        panic!("a retried key must never reach admission again")
    }

    #[compio::test]
    async fn pause_stop_action_and_stop_take_effect_while_admission_is_stalled_and_the_late_commit_changes_nothing()
     {
        for (action, state, blocks) in [
            ("pause", "paused", false),
            ("stop_action", "active", false),
            ("stop", "stopped", true),
        ] {
            let fixture = fixture().await;
            let authority = &fixture.authority;
            let mut admission = begin(
                authority,
                SESSION,
                &fixture.generation,
                REQUEST,
                TEXT,
                Source::Typed,
                stalled,
            );
            assert!(futures_util::poll!(admission.as_mut()).is_pending());
            match action {
                "pause" => assert!(authority.pause(SESSION, &fixture.generation, "user_takeover")),
                "stop_action" => {
                    authority.stop_action(SESSION, &fixture.generation);
                }
                _ => assert!(authority.stop(SESSION, &fixture.generation)),
            }
            assert_eq!(fixture.state(), state, "{action}");
            assert_eq!(fixture.blocked(), blocks, "{action}");
            assert!(futures_util::poll!(admission.as_mut()).is_pending());
            stalled_gate().0.send(()).await.unwrap();
            assert_eq!(admission.await, Err(Error("stale")), "{action}");
            assert_eq!(fixture.instructions(), 0, "{action}");
            assert_eq!(
                fixture.window.performed.load(Ordering::SeqCst),
                0,
                "{action}"
            );
            authority.shutdown().await.unwrap();
        }
    }

    #[compio::test]
    async fn a_lost_reply_retried_with_the_same_key_admits_once_and_a_changed_payload_is_refused() {
        let fixture = fixture().await;
        let authority = &fixture.authority;
        let admit = |text: &'static str, admit: Submit| {
            begin(
                authority,
                SESSION,
                &fixture.generation,
                REQUEST,
                text,
                Source::Typed,
                admit,
            )
        };
        let first = admit(TEXT, counted).await.unwrap();
        let retried = admit(TEXT, counted).await.unwrap();
        assert_eq!(first["task"]["intent"], retried["task"]["intent"]);
        assert_eq!(
            admit("Set parallel jobs to 2", counted).await,
            Err(Error("invalid"))
        );
        assert_eq!(COUNTED.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.instructions(), 1);
        assert_eq!(fixture.window.performed.load(Ordering::SeqCst), 0);
        authority.shutdown().await.unwrap();
    }

    #[compio::test]
    async fn a_refused_admission_is_released_and_its_key_is_never_reused_for_an_effect() {
        let fixture = fixture().await;
        let authority = &fixture.authority;
        let attempt = |admit: Submit| {
            begin(
                authority,
                SESSION,
                &fixture.generation,
                REQUEST,
                TEXT,
                Source::Typed,
                admit,
            )
        };
        assert_eq!(attempt(refused).await, Err(Error("admission_failed")));
        assert_eq!(attempt(uncounted).await, Err(Error("stale")));
        assert_eq!(REFUSED.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.instructions(), 0);
        authority.shutdown().await.unwrap();
    }
}
