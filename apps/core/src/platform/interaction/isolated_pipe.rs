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
            [
                "--headless=new".into(),
                format!("--user-data-dir={}", root.display()),
                "--remote-debugging-pipe".into(),
                "--no-first-run".into(),
                "--no-default-browser-check".into(),
                "--disable-extensions".into(),
                "--disable-background-networking".into(),
                "--disable-component-update".into(),
                "--disable-sync".into(),
                "about:blank".into(),
            ],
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
