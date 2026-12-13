use super::{Error, uuid};
use crate::{
    exec::TaskHandle,
    platform::{browser::cdp, process},
};
use compio::{
    BufResult,
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
};
use futures_util::FutureExt;
use see::sync as watch;
use std::{path::Path, pin::pin, sync::Arc, time::Duration};

pub(super) struct Pipe {
    pub client: Arc<cdp::Client>,
    pub cancel: watch::Sender<bool>,
    settled: watch::Receiver<Option<Result<(), Error>>>,
    task: maitake_sync::Mutex<Option<TaskHandle<()>>>,
}
impl Pipe {
    pub async fn launch(
        executable: &Path,
        mut outer: watch::Receiver<bool>,
    ) -> Result<Arc<Self>, Error> {
        let root = std::env::temp_dir().join(format!("ycoding-interaction-chrome-{}", uuid()?));
        let mut directory = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.create(&root).map_err(|_| Error("unavailable"))?;
        let mut command = process::Command::new(
            executable.to_string_lossy(),
            crate::platform::browser::chrome::isolated_launch_args(&root),
        );
        command.stdin = process::Input::Ignore;
        command.stdout = process::Output::Ignore;
        command.stderr = process::Output::Ignore;
        command.detached = true;
        command
            .additional_fds
            .insert(3, process::FdDirection::Input);
        command
            .additional_fds
            .insert(4, process::FdDirection::Output);
        let child = process::spawn(command).await;
        let mut child = match child {
            Ok(child) => child,
            Err(_) => {
                crate::exec::fs::remove_dir_all(&root)
                    .await
                    .map_err(|_| Error("cleanup"))?;
                return Err(Error("unavailable"));
            }
        };
        let output = child.take_output().ok_or(Error("unavailable"))?;
        let control = child.control();
        let (wire, bridge) = cdp::duplex(8192);
        let (read, write) = wire.into_split();
        let client = Arc::new(cdp::Client::connect(read, write, Duration::from_secs(5)));
        let (mut outgoing, mut incoming) = bridge.into_split();
        let writer_control = control.clone();
        let writer = crate::exec::spawn(async move {
            let mut buffer = Vec::with_capacity(8192);
            loop {
                buffer.clear();
                let BufResult(res, returned) = outgoing.read(buffer).await;
                buffer = returned;
                let count = res?;
                if count == 0 {
                    break;
                }
                writer_control.write_fd(3, buffer[..count].to_vec()).await?;
            }
            Ok::<(), std::io::Error>(())
        });
        let reader = crate::exec::spawn(async move {
            while let Ok(chunk) = output.recv().await {
                if chunk.kind == process::StreamKind::Fd(4) {
                    incoming.write_all(chunk.bytes).await.0?;
                }
            }
            incoming.shutdown().await
        });
        let (cancel, mut stop) = watch::channel(false);
        let (settle, settled) = watch::channel(None);
        let link = client.clone();
        let ended = cancel.clone();
        let task = crate::exec::spawn(async move {
            {
                let mut stop_fut = pin!(
                    async {
                        let _ = stop.wait_for(|v| *v).await;
                    }
                    .fuse()
                );
                let mut outer_fut = pin!(
                    async {
                        let _ = outer.wait_for(|v| *v).await;
                    }
                    .fuse()
                );
                let mut closed_fut = pin!(link.closed().fuse());
                let mut wait_fut = pin!(child.wait().fuse());
                futures_util::select! {
                    () = stop_fut => {}
                    () = outer_fut => {}
                    () = closed_fut => {}
                    _ = wait_fut => {}
                }
            }
            let _ = ended.send_replace(true);
            link.close();
            let mut failure = false;
            if child.is_running()
                && child
                    .kill(process::KillOptions {
                        signal: process::KillSignal::Term,
                        force_kill_after: Some(Duration::from_millis(900)),
                    })
                    .await
                    .is_err()
            {
                failure = true;
            }
            if child.wait().await.is_err()
                || child.reap_group(Duration::from_millis(900)).await.is_err()
            {
                failure = true;
            }
            let _ = control.close_fd(3).await;
            for mut pump in [reader, writer] {
                pump.abort();
                match pump.await {
                    Ok(Ok(())) => {}
                    Err(e) if e.is_cancelled() => {}
                    Ok(Err(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
                    _ => failure = true,
                }
            }
            if link.shutdown().await.is_err() {
                failure = true;
            }
            if !failure && crate::exec::fs::remove_dir_all(&root).await.is_err() {
                failure = true;
            }
            let _ = settle.send_replace(Some(if failure {
                Err(Error("cleanup"))
            } else {
                Ok(())
            }));
        });
        Ok(Arc::new(Self {
            client,
            cancel,
            settled,
            task: maitake_sync::Mutex::new(Some(task)),
        }))
    }
    pub async fn close(&self) -> Result<(), Error> {
        let _ = self.cancel.send_replace(true);
        let mut settled = self.settled.clone();
        let waited = settled
            .wait_for(|r| r.is_some())
            .await
            .map(|guard| guard.clone());
        let result = match waited {
            Ok(value) => value,
            Err(_) => settled.borrow_and_update().clone(),
        }
        .ok_or(Error("cleanup"))?;
        if let Some(task) = self.task.lock().await.take() {
            task.await.map_err(|_| Error("cleanup"))?;
        }
        result
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.cancel.send_replace(true);
        if let Some(task) = self.task.get_mut().take() {
            task.detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Pipe, uuid, watch};
    use serde_json::{Value, json};
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};

    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "ycoding-isolated-pipe-test-{}",
                uuid().expect("uuid")
            ));
            std::fs::create_dir(&root).unwrap();
            let script = root.join("chrome");
            std::fs::write(
                &script,
                concat!(
                    "#!/usr/bin/env python3\n",
                    "import json, os, pathlib, sys\n",
                    "if '--fixture-ready' in sys.argv:\n",
                    "    sys.exit(0)\n",
                    "base = pathlib.Path(__file__).parent\n",
                    "tmp = base / 'record.tmp'\n",
                    "tmp.write_text(json.dumps({'args': sys.argv[1:]}))\n",
                    "os.replace(tmp, base / 'record')\n",
                    "with os.fdopen(3, 'rb', buffering=0) as reader:\n",
                    "    reader.read()\n",
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            let ready = (0..2000).any(|_| {
                match std::process::Command::new(&script)
                    .arg("--fixture-ready")
                    .status()
                {
                    Err(failure) if failure.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                        std::thread::sleep(Duration::from_millis(5));
                        false
                    }
                    status => {
                        assert!(status.unwrap().success());
                        true
                    }
                }
            });
            assert!(ready, "fixture script stayed busy");
            Self { root }
        }

        fn executable(&self) -> PathBuf {
            self.root.join("chrome")
        }

        fn record(&self) -> Option<Value> {
            let bytes = std::fs::read(self.root.join("record")).ok()?;
            serde_json::from_slice(&bytes).ok()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[compio::test]
    async fn launch_emits_every_non_disruption_flag_and_cleans_up_profile() {
        let fixture = Fixture::new();
        let (_cancel, outer) = watch::channel(false);
        let pipe = Pipe::launch(&fixture.executable(), outer).await.unwrap();
        let record = crate::exec::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(record) = fixture.record() {
                    return record;
                }
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("fixture did not record launch args");
        pipe.close().await.unwrap();

        let args = record["args"].as_array().unwrap();
        let user_data_dir = args
            .iter()
            .filter_map(Value::as_str)
            .find_map(|arg| arg.strip_prefix("--user-data-dir="))
            .expect("missing --user-data-dir flag");
        assert!(!PathBuf::from(user_data_dir).exists());

        for flag in [
            "--headless=new",
            "--remote-debugging-pipe",
            "--use-mock-keychain",
            "--password-store=basic",
            "--no-first-run",
            "--no-default-browser-check",
            "--no-service-autorun",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-extensions",
            "--disable-breakpad",
            "--disable-external-intent-requests",
            "--disable-popup-blocking",
            "--deny-permission-prompts",
            "--disable-prompt-on-repost",
            "--disable-hang-monitor",
            "--disable-features=MediaRouter,DialMediaRouteProvider",
            "--mute-audio",
            "--window-position=-32000,-32000",
            "--renderer-process-limit=1",
            "--metrics-recording-only",
            "about:blank",
        ] {
            assert!(args.contains(&json!(flag)), "missing launch flag {flag}");
        }
    }
}
