mod support;

use prost::Message;
use std::{
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use support::*;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
    time::{sleep, timeout},
};
use ycoding_core::event_feed::{Data, Ephemeral};
use ycoding_core::ycoding_schema::parse_json;
use ycoding_protocol::{connection::Budgets, v5};
use ycoding_runtime::{LocalAuth, standard};

const SESSION: &str = "ses_interrupt";
const FLOOD: usize = 14_000;

fn interaction(index: usize) -> Ephemeral {
    let data = Data::decode(
        "session.interaction.changed",
        &parse_json(&format!(
            r#"{{"sessionID":"{SESSION}","generation":"12345678-1234-4234-8234-{index:012}"}}"#
        ))
        .unwrap(),
    )
    .unwrap();
    Ephemeral {
        id: format!("evt_overflow_{SESSION}_{index}").into(),
        created: 42,
        session: data.session().unwrap(),
        data,
        location: None,
        metadata: None,
    }
}

async fn subscribers_settle_at(expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while world().core.events.subscribers() != expected {
        assert!(
            Instant::now() < deadline,
            "expected {expected} feed subscribers, found {}",
            world().core.events.subscribers()
        );
        sleep(Duration::from_millis(20)).await;
    }
}

struct Worker {
    child: Child,
    lines: mpsc::UnboundedReceiver<String>,
    stderr: Arc<Mutex<Vec<String>>>,
    seen: Vec<String>,
}

impl Worker {
    fn spawn(url: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
            .to_path_buf();
        let mut child = Command::new("bun")
            .arg("run")
            .arg(root.join("rust/crates/runtime/tests/support/events-ts-client.ts"))
            .arg(url)
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let (sender, lines) = mpsc::unbounded_channel();
        let stdout = child.stdout.take().unwrap();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let sink = stderr.clone();
        let pipe = child.stderr.take().unwrap();
        tokio::spawn(async move {
            let mut reader = BufReader::new(pipe).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                sink.lock().unwrap().push(line);
            }
        });
        Self {
            child,
            lines,
            stderr,
            seen: Vec::new(),
        }
    }

    async fn phase(&mut self, name: &str, wait: Duration) -> String {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let next = timeout(left, self.lines.recv()).await;
            let Ok(Some(value)) = next else {
                panic!(
                    "child phase {name} not reached; saw {:#?}; stderr {:#?}",
                    self.seen,
                    self.stderr.lock().unwrap()
                );
            };
            self.seen.push(value.clone());
            let reached = value.starts_with(&format!(r#"{{"phase":"{name}""#));
            assert!(
                reached || !value.starts_with(r#"{"phase":"done""#),
                "child finished before {name}: {:#?}\nstderr {:#?}",
                self.seen,
                self.stderr.lock().unwrap()
            );
            if reached {
                return value;
            }
        }
    }
}

fn prompt_request(id: &str) -> Vec<u8> {
    v5::SessionPromptRequest {
        params: v5::SessionPromptRequestParams {
            session_id: text(SESSION),
        },
        payload: v5::SessionPromptRequestPayload {
            id: Some(text(id)),
            text: text("event probe"),
            files: None,
            agents: None,
            metadata: None,
            delivery: Some(v5::SessionPromptRequestPayloadDelivery::Queue as i32),
            resume: Some(false),
        },
    }
    .encode_to_vec()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_typescript_client_resumes_from_the_durable_cursor_after_overflow() {
    timeout(Duration::from_secs(85), async {
        let mut configured = services(LocalAuth::disabled(), true);
        configured.budgets = Budgets {
            event_queue_count: 16,
            ..Budgets::default()
        };
        let server = start(configured, standard().unwrap()).await;
        let mut child = Worker::spawn(&format!("http://{}", server.address()));

        child.phase("subscribed", Duration::from_secs(30)).await;
        subscribers_settle_at(2).await;
        child.phase("cursor", Duration::from_secs(30)).await;
        child.phase("stalling", Duration::from_secs(30)).await;

        for index in 0..FLOOD {
            world().core.events.publish(interaction(index));
        }
        subscribers_settle_at(0).await;

        let mut client = Client::open(server.address(), &[]).await.unwrap();
        let _: v5::SessionPromptResult = success(
            client
                .call(
                    "session.prompt",
                    session_scope(SESSION),
                    prompt_request("msg_tsgap_2"),
                )
                .await,
        );

        let ended = child.phase("ended", Duration::from_secs(40)).await;
        assert!(ended.contains(r#""state":"established""#), "{ended}");
        child.phase("resumed", Duration::from_secs(40)).await;
        let done = child.phase("done", Duration::from_secs(40)).await;
        assert!(
            done.contains(r#""ok":true"#) && done.contains(r#""state":"established""#),
            "{done}\nreported: {:#?}\nstderr {:#?}",
            child.seen,
            child.stderr.lock().unwrap()
        );
        println!("ts child reported: {:#?}", child.seen);

        child.child.kill().await.ok();
        server.shutdown().await.unwrap();
    })
    .await
    .expect("test exceeded its time bound");
}
