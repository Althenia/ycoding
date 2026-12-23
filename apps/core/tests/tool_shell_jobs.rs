#![cfg(unix)]
include!("tool_fixture.rs");

use maitake_sync::WaitQueue;
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use ycoding_core::{
    job::{self, Status},
    platform::{
        process::{GroupSystem, NativeGroupSystem},
        shell::{MemoryProbe, MemorySampleFuture, Shell},
    },
    resources::config::{Configuration, LoadOptions, Roots},
    tools::{
        builtin::shell::{AUTO_BACKGROUND, Deliver, JobShells, NoticeFuture, ShellTool},
        registry::Tool,
    },
};
use ycoding_schema::{
    DomainDecode, JsonValue, parse_json, session, session_delivery::Delivery, session_pending,
    stringify_json,
};

type Delivered = Arc<Mutex<Vec<(session::Id, session_pending::Message)>>>;

struct Harness {
    fixture: ToolFixture,
    store: ycoding_store::Store,
    shell: Arc<Shell>,
    jobs: job::Jobs,
    delivered: Delivered,
    gate: Arc<Mutex<Option<Arc<WaitQueue>>>>,
    outcome: Arc<Mutex<std::io::ErrorKind>>,
    tool: Arc<ShellTool>,
}

impl Harness {
    async fn new(auto_background: Duration) -> Self {
        Self::with_system(auto_background, Arc::new(NativeGroupSystem)).await
    }

    async fn with_system(auto_background: Duration, system: Arc<dyn GroupSystem>) -> Self {
        Self::with_probes(auto_background, system, None).await
    }

    async fn with_probes(
        auto_background: Duration,
        system: Arc<dyn GroupSystem>,
        probe: Option<Arc<dyn MemoryProbe>>,
    ) -> Self {
        let fixture = ToolFixture::new();
        fixture.authority.session("ses_tool", None, 0, false, None);
        let store = ycoding_store::Store::disposable(
            ycoding_store::Options::core(),
            ycoding_store::Catalog::new(1, ycoding_store::resources::TABLES),
            ycoding_store::Metadata::new([31; 16], 1),
        )
        .unwrap();
        let roots = Roots::development(&fixture.root).unwrap();
        let configuration = Arc::new(
            Configuration::load(LoadOptions {
                directory: fixture.root.clone(),
                roots: roots.clone(),
                project: false,
                content: Some("{\"shell\":\"/bin/sh\"}".into()),
                file: None,
                env: Default::default(),
            })
            .unwrap(),
        );
        let shell = Shell::new(&roots, fixture.root.clone(), "project", store.client())
            .await
            .unwrap()
            .with_process_system(system);
        let shell = Arc::new(match probe {
            Some(probe) => shell.with_memory_probe(probe),
            None => shell,
        });
        let jobs = job::Jobs::new();
        let delivered = Delivered::default();
        let gate = Arc::new(Mutex::new(None::<Arc<WaitQueue>>));
        let outcome = Arc::new(Mutex::new(std::io::ErrorKind::Other));
        let deliver: Deliver = {
            let (delivered, gate, outcome) = (delivered.clone(), gate.clone(), outcome.clone());
            Arc::new(move |session_id, message| -> NoticeFuture {
                delivered.lock().unwrap().push((session_id, message));
                let waiting = gate.lock().unwrap().clone();
                let failure = *outcome.lock().unwrap();
                Box::pin(async move {
                    if let Some(waiting) = waiting {
                        let _ = waiting.wait().await;
                    }
                    match failure {
                        std::io::ErrorKind::Other => Ok(()),
                        kind => Err(std::io::Error::new(kind, "delivery failed")),
                    }
                })
            })
        };
        let tool = Arc::new(ShellTool {
            shell: shell.clone(),
            configuration,
            paths: fixture.paths(),
            policy: fixture.policy.clone(),
            jobs: Arc::new(JobShells::new(jobs.clone(), deliver)),
            auto_background,
        });
        Self {
            fixture,
            store,
            shell,
            jobs,
            delivered,
            gate,
            outcome,
            tool,
        }
    }

    async fn call(&self, input: serde_json::Value) -> ycoding_ai::llm::ToolOutput {
        ycoding_core::exec::timeout(
            Duration::from_secs(30),
            self.tool.settle(
                parse_json(&input.to_string()).unwrap(),
                self.fixture.context(),
            ),
        )
        .await
        .expect("shell tool call exceeds 30 seconds")
        .expect("shell tool call fails")
    }

    fn outstanding(&self) -> bool {
        self.jobs
            .outstanding_sessions()
            .contains(&session::Id::new("ses_tool").unwrap())
    }

    fn job(&self) -> Option<job::Info> {
        self.jobs.list().into_iter().find(|job| job.kind == "shell")
    }

    async fn finish(self) {
        self.shell.shutdown().await.unwrap();
        drop(self.tool);
        drop(self.shell);
        self.store.shutdown().unwrap();
        self.fixture.cleanup();
    }
}

fn release_loop(release: &Path, then: &str) -> String {
    format!(
        "while [ ! -e '{}' ]; do sleep 0.05; done; {then}",
        release.display()
    )
}

async fn until<T>(mut probe: impl FnMut() -> Option<T>) -> T {
    for _ in 0..1000 {
        if let Some(value) = probe() {
            return value;
        }
        ycoding_core::exec::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not reached within 10 seconds")
}

fn synthetic(message: &session_pending::Message) -> (String, Option<String>, String, Delivery) {
    let session_pending::Message::Synthetic(message) = message else {
        panic!("expected a synthetic input")
    };
    (
        message.data.text.to_utf8().unwrap(),
        message
            .data
            .description
            .as_ref()
            .map(|text| text.to_utf8().unwrap()),
        message
            .data
            .metadata
            .as_ref()
            .map(|metadata| stringify_json(&JsonValue::Object(metadata.clone())))
            .unwrap_or_default(),
        message.delivery,
    )
}

#[compio::test]
async fn an_abandoned_foreground_call_stops_its_process() {
    let harness = Harness::new(AUTO_BACKGROUND).await;
    let release = harness.fixture.root.join("release");
    let finished = harness.fixture.root.join("finished");
    let command = release_loop(&release, &format!("touch '{}'", finished.display()));
    let call = ycoding_core::exec::timeout(
        Duration::from_secs(1),
        harness.tool.settle(
            parse_json(&serde_json::json!({ "command": command }).to_string()).unwrap(),
            harness.fixture.context(),
        ),
    )
    .await;
    assert!(call.is_err(), "the call must still be waiting when dropped");
    ycoding_core::exec::sleep(Duration::from_secs(1)).await;
    std::fs::write(&release, "").unwrap();
    ycoding_core::exec::sleep(Duration::from_millis(500)).await;
    assert!(!finished.exists(), "the abandoned process kept running");
    harness.finish().await;
}

#[compio::test]
async fn omitted_background_waits_for_exit_without_a_completion_notice() {
    let harness = Harness::new(AUTO_BACKGROUND).await;
    let output = harness
        .call(serde_json::json!({"command": "printf done; exit 7"}))
        .await;
    let structured = stringify_json(&output.structured);
    assert!(structured.contains("\"exit\":7"), "{structured}");
    assert!(!structured.contains("shellID"), "{structured}");
    until(|| (harness.job()?.status == Status::Completed).then_some(())).await;
    assert!(!harness.outstanding());
    assert!(harness.delivered.lock().unwrap().is_empty());
    harness.finish().await;
}

#[compio::test]
async fn a_background_shell_stays_outstanding_until_its_completion_notice_is_admitted() {
    let harness = Harness::new(AUTO_BACKGROUND).await;
    let release = harness.fixture.root.join("release");
    let command = release_loop(&release, "echo done");
    let hold = Arc::new(WaitQueue::new());
    *harness.gate.lock().unwrap() = Some(hold.clone());

    let output = harness
        .call(serde_json::json!({"command": command, "background": true}))
        .await;
    assert!(stringify_json(&output.structured).contains("shellID"));
    let info = harness.job().unwrap();
    let JsonValue::Object(structured) = output.structured else {
        panic!("shell output must be structured");
    };
    assert_eq!(
        structured.get(&"shellID".into()),
        Some(&JsonValue::String(info.id.clone().into()))
    );
    assert_eq!(
        (info.kind.as_str(), info.title.as_deref(), info.status),
        ("shell", Some(command.as_str()), Status::Running)
    );
    assert_eq!(
        info.metadata.unwrap().get("sessionID"),
        Some(&serde_json::json!("ses_tool"))
    );
    assert!(harness.outstanding());

    std::fs::write(&release, "").unwrap();
    until(|| (!harness.delivered.lock().unwrap().is_empty()).then_some(())).await;
    assert!(harness.outstanding());
    assert_eq!(harness.job().unwrap().status, Status::Completed);

    hold.wake();
    until(|| (!harness.outstanding()).then_some(())).await;
    until(|| (harness.job()?.status == Status::Completed).then_some(())).await;

    let delivered = harness.delivered.lock().unwrap().clone();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].0, session::Id::new("ses_tool").unwrap());
    let (text, description, metadata, delivery) = synthetic(&delivered[0].1);
    assert_eq!(
        text,
        format!(
            "<shell id=\"{}\" state=\"completed\" command=\"{command}\">\ndone\n\n</shell>",
            info.id
        )
    );
    assert_eq!(description.as_deref(), Some(command.as_str()));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&metadata).unwrap(),
        serde_json::json!({
            "source":"shell", "state":"completed", "shellID": info.id, "invocationID":"call_tool", "exit":0
        })
    );
    assert_eq!(delivery, Delivery::Steer);
    harness.finish().await;
}

#[compio::test]
async fn a_completion_notice_that_fails_to_deliver_keeps_the_session_outstanding() {
    let harness = Harness::new(AUTO_BACKGROUND).await;
    *harness.outcome.lock().unwrap() = std::io::ErrorKind::BrokenPipe;

    harness
        .call(serde_json::json!({"command": "echo done", "background": true}))
        .await;
    until(|| (!harness.delivered.lock().unwrap().is_empty()).then_some(())).await;
    until(|| (harness.job()?.status == Status::Completed).then_some(())).await;

    assert!(harness.outstanding());
    harness.finish().await;
}

fn shell_rows(store: &ycoding_store::Store) -> usize {
    store
        .client()
        .snapshot()
        .unwrap()
        .scan::<ycoding_store::resources::ShellTable>(
            std::ops::Bound::Unbounded,
            std::ops::Bound::Unbounded,
            8,
        )
        .unwrap()
        .len()
}

#[compio::test]
async fn a_completion_notice_for_a_deleted_session_is_discarded_without_keeping_work_outstanding() {
    let harness = Harness::new(AUTO_BACKGROUND).await;
    *harness.outcome.lock().unwrap() = std::io::ErrorKind::NotFound;

    harness
        .call(serde_json::json!({"command": "echo done", "background": true}))
        .await;
    until(|| (!harness.delivered.lock().unwrap().is_empty()).then_some(())).await;
    until(|| (harness.job()?.status == Status::Completed).then_some(())).await;

    until(|| (!harness.outstanding()).then_some(())).await;
    until(|| (shell_rows(&harness.store) == 0).then_some(())).await;
    assert_eq!(harness.delivered.lock().unwrap().len(), 1);
    harness.finish().await;
}

#[compio::test]
async fn ownership_retry_dead_probe_failure_owes_only_the_gated_error_notice() {
    #[derive(Debug)]
    struct Denied;
    impl MemoryProbe for Denied {
        fn sample(&self, _: u32) -> MemorySampleFuture<'_> {
            Box::pin(async { Err(std::io::Error::from_raw_os_error(libc::EACCES)) })
        }
    }
    let harness = Harness::with_probes(
        AUTO_BACKGROUND,
        Arc::new(NativeGroupSystem),
        Some(Arc::new(Denied)),
    )
    .await;
    let gate = Arc::new(WaitQueue::new());
    *harness.gate.lock().unwrap() = Some(gate.clone());
    harness.call(serde_json::json!({"command":"exec sleep 15", "background":true, "memory_limit_mb":100})).await;
    until(|| (!harness.delivered.lock().unwrap().is_empty()).then_some(())).await;
    let status = harness.job().unwrap().status;
    let outstanding = harness.outstanding();
    let rows = shell_rows(&harness.store);
    let running = harness.shell.list();
    gate.wake();
    until(|| (!harness.outstanding() && shell_rows(&harness.store) == 0).then_some(())).await;
    let delivered = harness.delivered.lock().unwrap().clone();
    harness.finish().await;
    assert!(running.is_empty());
    assert!(outstanding);
    assert_eq!(rows, 1);
    assert_eq!(delivered.len(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&synthetic(&delivered[0].1).2).unwrap()["state"],
        "error"
    );
    assert_eq!(
        status,
        Status::Completed,
        "dead shell still marked running during delivery"
    );
}

#[compio::test]
async fn ownership_background_cleanup_error_does_not_complete_the_live_job() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use ycoding_core::platform::process::{KillSignal, Members};

    #[derive(Debug, Default)]
    struct Observation(AtomicBool);

    impl GroupSystem for Observation {
        fn read(&self, pid: u32, grouped: bool) -> Members<'_> {
            if grouped && self.0.load(Ordering::Acquire) {
                return Box::pin(async { Err(std::io::Error::from_raw_os_error(libc::EPERM)) });
            }
            NativeGroupSystem.read(pid, grouped)
        }

        fn signal(&self, target: i32, signal: KillSignal) -> std::io::Result<()> {
            assert!(!self.0.load(Ordering::Acquire));
            NativeGroupSystem.signal(target, signal)
        }
    }

    let system = Arc::new(Observation::default());
    let harness = Harness::with_system(AUTO_BACKGROUND, system.clone()).await;
    harness
        .call(serde_json::json!({"command":"exec sleep 30", "background":true}))
        .await;
    let id = harness.shell.list().pop().unwrap().id;
    system.0.store(true, Ordering::Release);
    harness.shell.timeout(&id, 1).await.unwrap();
    until(|| (!harness.delivered.lock().unwrap().is_empty()).then_some(())).await;
    let status = harness.job().unwrap().status;
    let outstanding = harness.outstanding();
    let rows = shell_rows(&harness.store);
    system.0.store(false, Ordering::Release);
    harness.shell.remove(&id).await.unwrap();
    until(|| (!harness.outstanding()).then_some(())).await;
    assert_eq!(harness.delivered.lock().unwrap().len(), 1);
    harness.finish().await;
    assert_eq!(status, Status::Running);
    assert!(outstanding);
    assert_eq!(rows, 1);
}

#[compio::test]
async fn removing_a_background_shell_delivers_one_cancelled_notice() {
    let harness = Harness::new(AUTO_BACKGROUND).await;
    let output = harness
        .call(serde_json::json!({"command": "exec sleep 600", "background": true}))
        .await;
    let JsonValue::Object(structured) = &output.structured else {
        panic!("background output is structured")
    };
    let shell_id = structured.get(&"shellID".into()).unwrap();
    let JsonValue::String(shell_id_text) = shell_id else {
        panic!("shell ID must be text");
    };
    let id = ycoding_schema::shell::Id::decode(shell_id).unwrap();
    harness.shell.remove(&id).await.unwrap();

    until(|| (!harness.outstanding()).then_some(())).await;
    until(|| (harness.job()?.status == Status::Cancelled).then_some(())).await;
    let delivered = harness.delivered.lock().unwrap().clone();
    assert_eq!(delivered.len(), 1);
    let (text, _, metadata, delivery) = synthetic(&delivered[0].1);
    assert_eq!(
        text,
        format!(
            "<shell id=\"{}\" state=\"cancelled\" command=\"exec sleep 600\">\nCommand cancelled\n</shell>",
            shell_id_text.as_str().unwrap()
        )
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&metadata).unwrap(),
        serde_json::json!({
            "source":"shell", "state":"cancelled", "shellID":shell_id_text.as_str().unwrap(), "invocationID":"call_tool"
        })
    );
    assert_eq!(delivery, Delivery::Steer);
    until(|| (shell_rows(&harness.store) == 0).then_some(())).await;
    harness.finish().await;
}

#[compio::test]
async fn a_foreground_shell_that_finishes_is_not_outstanding_and_delivers_nothing() {
    let harness = Harness::new(AUTO_BACKGROUND).await;
    assert!(
        harness
            .call(serde_json::json!({"command": "echo done", "background": false}))
            .await
            .structured
            != JsonValue::Null
    );

    until(|| (harness.job()?.status == Status::Completed).then_some(())).await;
    assert!(!harness.outstanding());
    assert!(harness.delivered.lock().unwrap().is_empty());
    harness.finish().await;
}

#[compio::test]
async fn a_user_background_request_moves_a_foreground_shell_and_keeps_it_outstanding() {
    let harness = Harness::new(AUTO_BACKGROUND).await;
    let release = harness.fixture.root.join("release");
    let command = release_loop(&release, "echo moved");
    let running = ycoding_core::exec::spawn({
        let (tool, context) = (harness.tool.clone(), harness.fixture.context());
        let input =
            parse_json(&serde_json::json!({"command": command, "background": false}).to_string())
                .unwrap();
        async move { tool.settle(input, context).await }
    });

    until(|| harness.job()).await;
    let moved = harness
        .jobs
        .background_all(&session::Id::new("ses_tool").unwrap(), Some("shell"));
    assert_eq!(moved.len(), 1);

    let output = ycoding_core::exec::timeout(Duration::from_secs(30), running)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(stringify_json(&output.structured).contains("shellID"));
    assert!(harness.outstanding());
    assert_eq!(harness.job().unwrap().status, Status::Running);

    std::fs::write(&release, "").unwrap();
    until(|| (!harness.outstanding()).then_some(())).await;
    let delivered = harness.delivered.lock().unwrap().clone();
    assert_eq!(delivered.len(), 1);
    assert!(synthetic(&delivered[0].1).0.contains("state=\"completed\""));
    harness.finish().await;
}

#[compio::test]
async fn the_foreground_deadline_delivers_a_steer_and_keeps_the_shell_outstanding() {
    let harness = Harness::new(Duration::from_millis(100)).await;
    let release = harness.fixture.root.join("release");
    let command = release_loop(&release, "echo late");

    harness
        .call(serde_json::json!({"command": command, "timeout": 60000, "background": false}))
        .await;
    assert!(harness.outstanding());
    assert_eq!(harness.job().unwrap().status, Status::Running);
    {
        let delivered = harness.delivered.lock().unwrap();
        assert_eq!(delivered.len(), 1);
        let (text, description, metadata, delivery) = synthetic(&delivered[0].1);
        assert_eq!(
            text,
            "The foreground shell exceeded 300 seconds and was moved to the background. Continue without waiting; completion will be delivered automatically."
        );
        assert_eq!(
            (description, metadata, delivery),
            (None, String::new(), Delivery::Steer)
        );
    }

    std::fs::write(&release, "").unwrap();
    until(|| (!harness.outstanding()).then_some(())).await;
    assert_eq!(harness.delivered.lock().unwrap().len(), 2);
    harness.finish().await;
}
