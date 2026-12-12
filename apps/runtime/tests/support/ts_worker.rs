use super::*;
use compio::{
    BufResult,
    io::AsyncRead,
    process::{Child, Command},
};
use prost::Message;
use std::{
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use ycoding_core::event_feed::{Data, Ephemeral};
use ycoding_core::exec::{sleep, spawn_local, timeout};
use ycoding_core::ycoding_schema::parse_json;
use ycoding_protocol::v5;

pub const SESSION: &str = "ses_interrupt";
pub const FLOOD: usize = 14_000;

pub fn interaction(index: usize) -> Ephemeral {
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

pub async fn subscribers_settle_at(expected: usize) {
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

pub struct Worker {
    pub child: Child,
    lines: async_channel::Receiver<String>,
    pub stderr: Arc<Mutex<Vec<String>>>,
    pub seen: Vec<String>,
}

async fn pump_lines<R: AsyncRead>(mut reader: R, mut on_line: impl FnMut(String) -> bool) {
    let mut pending = Vec::new();
    let mut buf = Vec::with_capacity(4096);
    loop {
        buf.clear();
        let BufResult(res, next) = reader.read(buf).await;
        buf = next;
        let Ok(read) = res else {
            break;
        };
        if read == 0 {
            if !pending.is_empty() {
                let mut line = String::from_utf8_lossy(&pending).into_owned();
                if line.ends_with('\r') {
                    line.pop();
                }
                let _ = on_line(line);
            }
            break;
        }
        pending.extend_from_slice(&buf[..read]);
        while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
            let mut slice = pending.drain(..=pos).collect::<Vec<_>>();
            slice.pop();
            if slice.last() == Some(&b'\r') {
                slice.pop();
            }
            let line = String::from_utf8_lossy(&slice).into_owned();
            if !on_line(line) {
                return;
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

impl Worker {
    pub fn spawn(script: &str, args: &[&str]) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf();
        let mut command = Command::new("bun");
        command
            .arg("run")
            .arg(root.join("apps/runtime/tests/support").join(script))
            .args(args)
            .current_dir(&root);
        command.stdin(Stdio::null()).unwrap();
        command.stdout(Stdio::piped()).unwrap();
        command.stderr(Stdio::piped()).unwrap();
        let mut child = command.spawn().unwrap();
        let (sender, lines) = async_channel::unbounded();
        let stdout = child.stdout.take().unwrap();
        spawn_local(async move {
            pump_lines(stdout, |line| sender.try_send(line).is_ok()).await;
        })
        .detach();
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let sink = stderr.clone();
        let pipe = child.stderr.take().unwrap();
        spawn_local(async move {
            pump_lines(pipe, |line| {
                sink.lock().unwrap().push(line);
                true
            })
            .await;
        })
        .detach();
        Self {
            child,
            lines,
            stderr,
            seen: Vec::new(),
        }
    }

    pub async fn phase(&mut self, name: &str, wait: Duration) -> String {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let next = timeout(left, self.lines.recv()).await;
            let Ok(Ok(value)) = next else {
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

pub fn prompt_request(id: &str) -> Vec<u8> {
    v5::SessionPromptRequest {
        params: v5::SessionPromptRequestParams {
            session_id: text(SESSION),
        },
        payload: v5::SessionPromptRequestPayload {
            text_upload: None,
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
