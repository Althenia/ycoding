use crate::platform::process::{
    KillOptions, KillSignal, NativeGroupSystem,
    tree::{Group, Owned},
};
use compio::process::{ChildStdin, ChildStdout, Command};
use std::{io, process::Stdio, sync::Arc, time::Duration};

pub(crate) struct Process {
    child: Owned,
    group: Group,
}

impl Process {
    pub(crate) async fn spawn(
        command: &mut Command,
    ) -> io::Result<(Self, ChildStdin, ChildStdout)> {
        let _ = command.stdin(Stdio::piped());
        let _ = command.stdout(Stdio::piped());
        let _ = command.stderr(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);
        let (mut child, group) =
            Owned::with_group(command.spawn()?, cfg!(unix), Arc::new(NativeGroupSystem)).await?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("ACP stdin unavailable"))?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("ACP stdout unavailable"))?;
        Ok((Self { child, group }, input, output))
    }

    pub(crate) async fn shutdown(mut self) -> io::Result<()> {
        let cleanup = async {
            let options = KillOptions {
                signal: KillSignal::Term,
                force_kill_after: Some(Duration::from_millis(500)),
            };
            let (stopped, reaped) =
                futures_util::join!(self.group.stop(options), self.child.wait());
            reaped?;
            #[cfg(unix)]
            if stopped
                .as_ref()
                .is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied)
                && !self.group.populated().await?
            {
                return Ok(());
            }
            stopped
        };
        crate::exec::timeout(Duration::from_secs(5), cleanup)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "ACP process cleanup timed out"))?
    }
}

#[cfg(windows)]
impl Drop for Process {
    fn drop(&mut self) {
        use std::os::windows::process::CommandExt;
        if let Some(pid) = self.child.id() {
            let _ = std::process::Command::new("taskkill")
                .args(["/pid", &pid.to_string(), "/T", "/F"])
                .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use compio::io::compat::AsyncReadStream;
    use futures_util::AsyncBufReadExt;

    #[compio::test]
    async fn acp_process_shutdown_reaps_a_cooperative_child() {
        let mut command = compio::process::Command::new("/bin/sh");
        command.args([
            "-c",
            "trap 'exit 0' TERM; echo ready; while read line; do :; done",
        ]);
        let (process, input, output) = Process::spawn(&mut command).await.unwrap();
        let pid = process.child.id().unwrap();
        let mut output = std::pin::pin!(AsyncReadStream::new(output));
        let mut line = String::new();
        output.read_line(&mut line).await.unwrap();
        assert_eq!(line, "ready\n");
        drop(input);
        process.shutdown().await.unwrap();
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }

    #[compio::test]
    async fn acp_process_shutdown_forces_an_uncooperative_child() {
        let mut command = compio::process::Command::new("/bin/sh");
        command.args(["-c", "trap '' TERM; sleep 30 & echo $!; wait"]);
        let (process, _input, output) = Process::spawn(&mut command).await.unwrap();
        let pid = process.child.id().unwrap();
        let mut output = std::pin::pin!(AsyncReadStream::new(output));
        let mut line = String::new();
        output.read_line(&mut line).await.unwrap();
        let descendant: u32 = line.trim().parse().unwrap();
        process.shutdown().await.unwrap();
        assert_eq!(unsafe { libc::kill(pid as i32, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        assert!(!crate::platform::process::is_alive(descendant).unwrap());
    }

    #[compio::test]
    async fn acp_process_drop_kills_child_group() {
        let mut command = compio::process::Command::new("/bin/sh");
        command.args(["-c", "sleep 30 & echo $!; wait"]);
        let (process, _input, output) = Process::spawn(&mut command).await.unwrap();
        let pid = process.child.id().unwrap();
        let mut output = std::pin::pin!(AsyncReadStream::new(output));
        let mut line = String::new();
        output.read_line(&mut line).await.unwrap();
        let descendant: i32 = line.trim().parse().unwrap();
        drop(process);
        crate::exec::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if !crate::platform::process::is_alive(pid).unwrap()
                    && !crate::platform::process::is_alive(descendant as u32).unwrap()
                {
                    break;
                }
                crate::exec::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[compio::test]
    async fn acp_process_cancelled_shutdown_kills_child() {
        let mut command = compio::process::Command::new("/bin/sh");
        command.args([
            "-c",
            "trap '' TERM; echo ready; while read line; do :; done",
        ]);
        let (process, _input, output) = Process::spawn(&mut command).await.unwrap();
        let pid = process.child.id().unwrap();
        let mut output = std::pin::pin!(AsyncReadStream::new(output));
        let mut line = String::new();
        output.read_line(&mut line).await.unwrap();
        assert_eq!(line, "ready\n");
        let mut shutdown = crate::exec::spawn(process.shutdown());
        crate::exec::yield_now().await;
        shutdown.abort();
        let _ = shutdown.await;
        crate::exec::timeout(std::time::Duration::from_secs(3), async {
            while crate::platform::process::is_alive(pid).unwrap() {
                crate::exec::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
}
