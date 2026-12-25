#[cfg(all(test, target_os = "macos"))]
use super::macos::tests::libc;
use super::{KillOptions, KillSignal};
use futures_channel::oneshot;
#[cfg(unix)]
use std::time::Instant;
use std::{
    future::Future,
    io,
    pin::Pin,
    process::ExitStatus,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[cfg(unix)]
const TERMINATE_GRACE: Duration = Duration::from_secs(3);
#[cfg(unix)]
const KILL_CONFIRMATION: Duration = Duration::from_secs(1);
#[cfg(unix)]
const MEMBERSHIP_POLL: Duration = Duration::from_millis(25);
#[cfg(unix)]
const REAP_POLL: Duration = Duration::from_millis(25);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub pid: u32,
    pub pgid: u32,
    pub started: String,
}

impl Member {
    #[cfg(any(test, not(target_os = "macos")))]
    pub(crate) fn from_ps(pid: &str, pgid: &str, start: &[&str]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid ps process row");
        let started = start.join(" ");
        chrono::NaiveDateTime::parse_from_str(&started, "%a %b %e %T %Y").map_err(|_| invalid())?;
        let number = |text: &str| {
            text.parse::<u32>()
                .ok()
                .filter(|id| *id <= i32::MAX as u32)
                .ok_or_else(invalid)
        };
        Ok(Self {
            pid: number(pid)?,
            pgid: number(pgid)?,
            started,
        })
    }

    pub(crate) fn matches_start(&self, recorded: &str) -> bool {
        if self.started == recorded {
            return true;
        }
        #[cfg(target_os = "macos")]
        if !recorded.contains('.')
            && let Ok(started) =
                chrono::NaiveDateTime::parse_from_str(&self.started, "%a %b %e %T%.6f %Y")
        {
            return started.format("%a %b %-d %T %Y").to_string() == recorded;
        }
        false
    }
}

pub(crate) fn owns_group(snapshot: &[Member], pid: u32, started: Option<&str>) -> bool {
    if let Some(leader) = snapshot.iter().find(|member| member.pid == pid) {
        return leader.pgid == pid && started.is_some_and(|start| leader.matches_start(start));
    }
    snapshot.iter().any(|member| member.pgid == pid)
}

pub type Members<'a> = Pin<Box<dyn Future<Output = io::Result<Vec<Member>>> + Send + 'a>>;

pub trait GroupSystem: std::fmt::Debug + Send + Sync {
    fn read(&self, pid: u32, grouped: bool) -> Members<'_>;
    fn signal(&self, target: i32, signal: KillSignal) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NativeGroupSystem;

impl GroupSystem for NativeGroupSystem {
    fn read(&self, pid: u32, grouped: bool) -> Members<'_> {
        Box::pin(read_members(pid, grouped))
    }

    fn signal(&self, target: i32, signal: KillSignal) -> io::Result<()> {
        #[cfg(unix)]
        {
            let number = if signal == KillSignal::Kill {
                libc::SIGKILL
            } else {
                libc::SIGTERM
            };
            if unsafe { libc::kill(target, number) } == 0 {
                return Ok(());
            }
            Err(io::Error::last_os_error())
        }
        #[cfg(windows)]
        {
            let _ = (target, signal);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "POSIX process signals are unavailable on Windows",
            ))
        }
    }
}

#[cfg(target_os = "macos")]
use super::macos::members as read_members;

#[cfg(all(unix, not(target_os = "macos")))]
async fn read_members(_: u32, _: bool) -> io::Result<Vec<Member>> {
    Ok(snapshot()
        .await?
        .into_iter()
        .map(|(member, _)| member)
        .collect())
}

#[cfg(windows)]
async fn read_members(_: u32, _: bool) -> io::Result<Vec<Member>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "POSIX process groups are unavailable on Windows",
    ))
}

#[cfg(unix)]
#[derive(Debug)]
pub(crate) enum CleanupError {
    Observation(io::Error),
    Signal(io::Error),
}

#[cfg(unix)]
impl From<CleanupError> for io::Error {
    fn from(error: CleanupError) -> Self {
        match error {
            CleanupError::Observation(error) | CleanupError::Signal(error) => error,
        }
    }
}

#[cfg(unix)]
#[derive(Clone, Debug, Default)]
pub(crate) struct VerifiedMembers(Arc<std::collections::BTreeMap<u32, String>>);

#[cfg(unix)]
pub(crate) struct Group {
    system: Arc<dyn GroupSystem>,
    leader: u32,
    grouped: bool,
    original: Option<String>,
    recorded: bool,
    pub(crate) witnesses: Option<VerifiedMembers>,
    closed: bool,
}

#[cfg(unix)]
impl Group {
    pub(crate) async fn new(
        system: Arc<dyn GroupSystem>,
        leader: u32,
        grouped: bool,
    ) -> io::Result<Self> {
        let original = system
            .read(leader, false)
            .await?
            .into_iter()
            .find(|member| member.pid == leader)
            .map(|member| member.started);
        Ok(Self {
            system,
            leader,
            grouped,
            original,
            recorded: false,
            witnesses: None,
            closed: false,
        })
    }

    pub(crate) fn started(&self) -> Option<String> {
        self.original.clone()
    }

    pub(crate) fn recorded(
        system: Arc<dyn GroupSystem>,
        leader: u32,
        started: Option<String>,
    ) -> Self {
        Self {
            system,
            leader,
            grouped: true,
            original: started,
            recorded: true,
            witnesses: None,
            closed: false,
        }
    }

    pub(crate) async fn populated(&mut self) -> io::Result<bool> {
        if self.closed {
            return Ok(false);
        }
        let snapshot = crate::exec::timeout(
            KILL_CONFIRMATION,
            self.system.read(self.leader, self.grouped),
        )
        .await??;
        let original = self.original.as_deref();
        if self.recorded
            && original.is_none_or(str::is_empty)
            && snapshot.iter().any(|member| member.pgid == self.leader)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Missing recorded process birth identity",
            ));
        }
        self.closed = if self.grouped {
            !owns_group(&snapshot, self.leader, original)
        } else {
            !snapshot.iter().any(|member| {
                member.pid == self.leader
                    && original.is_some_and(|start| member.matches_start(start))
            })
        };
        if self.recorded && !self.closed {
            if snapshot.iter().any(|member| member.pid == self.leader) {
                let descendants = snapshot
                    .into_iter()
                    .filter(|member| member.pgid == self.leader && member.pid != self.leader)
                    .map(|member| (member.pid, member.started))
                    .collect();
                self.witnesses = Some(VerifiedMembers(Arc::new(descendants)));
            } else if let Some(previous) = &self.witnesses
                && !snapshot.iter().any(|member| {
                    member.pgid == self.leader
                        && previous.0.get(&member.pid) == Some(&member.started)
                })
            {
                return Err(io::Error::other(
                    "process group has no verified surviving member",
                ));
            }
        }
        Ok(!self.closed)
    }

    pub(crate) async fn signal(&mut self, signal: KillSignal) -> io::Result<()> {
        self.send(signal).await.map_err(Into::into)
    }

    async fn send(&mut self, signal: KillSignal) -> Result<(), CleanupError> {
        if !self.observe().await.map_err(CleanupError::Observation)? {
            return Ok(());
        }
        let leader = self.leader as i32;
        let target = if self.grouped { -leader } else { leader };
        match self.system.signal(target, signal) {
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => {
                self.closed = true;
                Ok(())
            }
            result => result.map_err(CleanupError::Signal),
        }
    }

    async fn gone(&mut self, within: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + within;
        loop {
            if self.closed {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            let Ok(populated) = crate::exec::timeout_at(deadline, self.observe()).await else {
                return Ok(false);
            };
            if !populated? {
                return Ok(true);
            }
            crate::exec::sleep(
                MEMBERSHIP_POLL.min(deadline.saturating_duration_since(Instant::now())),
            )
            .await;
        }
    }

    pub(crate) async fn escalate(&mut self, options: KillOptions) -> Result<(), CleanupError> {
        if let Err(refused) = self.send(options.signal).await {
            return self.gone_despite(refused).await;
        }
        if options.signal == KillSignal::Term {
            if self
                .gone(options.force_kill_after.unwrap_or(TERMINATE_GRACE))
                .await
                .map_err(CleanupError::Observation)?
            {
                return Ok(());
            }
            if let Err(refused) = self.send(KillSignal::Kill).await {
                return self.gone_despite(refused).await;
            }
        }
        if self
            .gone(KILL_CONFIRMATION)
            .await
            .map_err(CleanupError::Observation)?
        {
            return Ok(());
        }
        Err(CleanupError::Signal(io::Error::other(
            "Process group remained alive after SIGKILL",
        )))
    }

    async fn gone_despite(&mut self, refused: CleanupError) -> Result<(), CleanupError> {
        if matches!(refused, CleanupError::Signal(_))
            && matches!(self.gone(KILL_CONFIRMATION).await, Ok(true))
        {
            return Ok(());
        }
        Err(refused)
    }

    async fn observe(&mut self) -> io::Result<bool> {
        let deadline = Instant::now() + KILL_CONFIRMATION;
        loop {
            match self.populated().await {
                Err(_) if !self.recorded && Instant::now() < deadline => {
                    crate::exec::sleep(MEMBERSHIP_POLL).await;
                }
                result => return result,
            }
        }
    }

    pub(crate) async fn stop(&mut self, options: KillOptions) -> io::Result<()> {
        self.escalate(options).await.map_err(Into::into)
    }

    pub(crate) async fn terminate(
        &mut self,
        _child: &mut Owned,
        options: KillOptions,
    ) -> io::Result<Option<ExitStatus>> {
        self.stop(options).await.map(|()| None)
    }

    pub(crate) async fn sweep(&mut self, grace: Duration) -> io::Result<()> {
        self.stop(KillOptions {
            signal: KillSignal::Term,
            force_kill_after: Some(grace),
        })
        .await
    }
}

#[cfg(windows)]
pub(crate) struct Group {
    pid: u32,
}

#[cfg(windows)]
impl Group {
    pub(crate) async fn new(
        _system: Arc<dyn GroupSystem>,
        leader: u32,
        _grouped: bool,
    ) -> io::Result<Self> {
        Ok(Self { pid: leader })
    }

    pub(crate) fn started(&self) -> Option<String> {
        None
    }

    pub(crate) async fn signal(&mut self, _signal: KillSignal) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        let status = std::process::Command::new("taskkill")
            .args(["/pid", &self.pid.to_string()])
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other("taskkill failed to signal process"))
        }
    }

    pub(crate) async fn stop(&mut self, _options: KillOptions) -> io::Result<()> {
        let pid = self.pid;
        let status = crate::exec::spawn_blocking(move || {
            use std::os::windows::process::CommandExt;
            std::process::Command::new("taskkill")
                .args(["/pid", &pid.to_string(), "/T", "/F"])
                .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
                .status()
        })
        .await
        .map_err(io::Error::other)??;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(
                "taskkill failed to terminate process tree",
            ))
        }
    }

    pub(crate) async fn terminate(
        &mut self,
        child: &mut Owned,
        options: KillOptions,
    ) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let stopped = self.stop(options).await;
        if stopped.is_err() && child.try_wait()?.is_none() {
            return stopped.map(|()| None);
        }
        child.wait().await.map(Some)
    }

    pub(crate) async fn sweep(&mut self, _grace: Duration) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) struct Owned {
    pid: u32,
    grouped: bool,
    pub(crate) released: bool,
    reaped: Arc<AtomicBool>,
    status: Option<ExitStatus>,
    #[cfg(unix)]
    unix_exit: Arc<std::sync::Mutex<Option<ExitStatus>>>,
    waiter: Option<oneshot::Receiver<io::Result<ExitStatus>>>,
    pub(crate) stdin: Option<compio::process::ChildStdin>,
    pub(crate) stdout: Option<compio::process::ChildStdout>,
    pub(crate) stderr: Option<compio::process::ChildStderr>,
}

impl Owned {
    pub(crate) fn new(child: compio::process::Child, grouped: bool) -> Self {
        Self::pending(child, grouped).0
    }

    pub(crate) async fn with_group(
        child: compio::process::Child,
        grouped: bool,
        system: Arc<dyn GroupSystem>,
    ) -> io::Result<(Self, Group)> {
        let (owned, begin_reap) = Self::pending(child, grouped);
        let group = Group::new(system, owned.pid, grouped).await?;
        drop(begin_reap);
        Ok((owned, group))
    }

    fn pending(mut child: compio::process::Child, grouped: bool) -> (Self, oneshot::Sender<()>) {
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let reaped = Arc::new(AtomicBool::new(false));
        let reaped_flag = reaped.clone();
        #[cfg(unix)]
        let unix_exit = Arc::new(std::sync::Mutex::new(None));
        #[cfg(unix)]
        let observed_exit = unix_exit.clone();
        let (tx, rx) = oneshot::channel();
        let (begin_reap, ready) = oneshot::channel();
        crate::exec::spawn_local(async move {
            let _ = ready.await;
            #[cfg(unix)]
            let result = reap(child, &observed_exit).await;
            #[cfg(windows)]
            let result = child.wait().await;
            reaped_flag.store(true, Ordering::Release);
            let _ = tx.send(result);
        })
        .detach();
        (
            Self {
                pid,
                grouped,
                released: false,
                reaped,
                status: None,
                #[cfg(unix)]
                unix_exit,
                waiter: Some(rx),
                stdin,
                stdout,
                stderr,
            },
            begin_reap,
        )
    }

    pub(crate) fn id(&self) -> Option<u32> {
        (!self.reaped.load(Ordering::Acquire)).then_some(self.pid)
    }

    #[cfg(windows)]
    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        if let Some(waiter) = self.waiter.as_mut() {
            match waiter.try_recv() {
                Ok(Some(result)) => {
                    self.waiter = None;
                    let status = result?;
                    self.status = Some(status);
                    return Ok(Some(status));
                }
                Ok(None) => return Ok(None),
                Err(_) => {
                    self.waiter = None;
                    return Err(io::Error::other("Child waiter cancelled"));
                }
            }
        }
        Ok(None)
    }

    pub(crate) async fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        #[cfg(unix)]
        if let Some(status) = try_reap(self.pid, &self.unix_exit)? {
            self.reaped.store(true, Ordering::Release);
            self.status = Some(status);
            return Ok(status);
        }
        let waiter = self
            .waiter
            .as_mut()
            .ok_or_else(|| io::Error::other("Child already waited"))?;
        let result = waiter
            .await
            .map_err(|_| io::Error::other("Child waiter cancelled"))?;
        self.waiter = None;
        let status = result?;
        self.status = Some(status);
        Ok(status)
    }

    #[cfg(windows)]
    pub(crate) fn start_kill(&mut self) -> io::Result<()> {
        if self.reaped.load(Ordering::Acquire) {
            return Ok(());
        }
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
        };
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, self.pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let ok = unsafe { TerminateProcess(handle, 1) };
        let error = (ok == 0).then(io::Error::last_os_error);
        unsafe {
            CloseHandle(handle);
        }
        match error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        let Some(pid) = self.id() else {
            return;
        };
        #[cfg(unix)]
        {
            let leader = pid as i32;
            let exit = self
                .unix_exit
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if exit.is_none()
                && leader > 1
                && (!self.grouped || unsafe { libc::getpgid(leader) } == leader)
            {
                unsafe {
                    libc::kill(if self.grouped { -leader } else { leader }, libc::SIGKILL);
                }
            }
        }
        #[cfg(windows)]
        {
            let _ = (pid, self.grouped);
            let _ = self.start_kill();
        }
    }
}

#[cfg(unix)]
async fn reap(
    child: compio::process::Child,
    exit: &std::sync::Mutex<Option<ExitStatus>>,
) -> io::Result<ExitStatus> {
    loop {
        if let Some(status) = try_reap(child.id(), exit)? {
            return Ok(status);
        }
        crate::exec::sleep_local(REAP_POLL).await;
    }
}

#[cfg(unix)]
fn try_reap(
    pid: u32,
    exit: &std::sync::Mutex<Option<ExitStatus>>,
) -> io::Result<Option<ExitStatus>> {
    use std::os::unix::process::ExitStatusExt;
    let mut exit = exit
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if exit.is_some() {
        return Ok(*exit);
    }
    loop {
        let mut status = 0;
        match unsafe { libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG) } {
            0 => return Ok(None),
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            _ => {
                *exit = Some(ExitStatus::from_raw(status));
                return Ok(*exit);
            }
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn snapshot() -> io::Result<Vec<(Member, u64)>> {
    crate::exec::spawn_blocking(|| {
        use std::{
            io::Read,
            process::{Command, Stdio},
        };
        const MAX_BYTES: usize = 4 * 1024 * 1024;
        let mut child = Command::new("ps")
            .args(["-axo", "pid=,pgid=,rss=,stat=,lstart="])
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut bytes = Vec::new();
        let read = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing ps output"))
            .and_then(|stdout| stdout.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes));
        if read.is_err() || bytes.len() > MAX_BYTES {
            let _ = child.kill();
        }
        let status = child.wait();
        read?;
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::other("Process listing exceeded its byte limit"));
        }
        if !status?.success() {
            return Err(io::Error::other("Process listing failed"));
        }
        let mut members = Vec::new();
        for line in ps_lines(&bytes)? {
            let fields: Vec<_> = line.split_whitespace().collect();
            let [pid, pgid, rss, status, start @ ..] = fields.as_slice() else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            let member = Member::from_ps(pid, pgid, start)?;
            let rss = rss.parse::<u64>().map_err(|_| io::ErrorKind::InvalidData)?;
            if !status.starts_with('Z') {
                members.push((member, rss));
            }
        }
        Ok(members)
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(any(test, not(target_os = "macos")))]
pub(crate) fn ps_lines(stdout: &[u8]) -> io::Result<std::str::Lines<'_>> {
    if !stdout.ends_with(b"\n") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Incomplete ps inventory",
        ));
    }
    Ok(std::str::from_utf8(stdout)
        .map_err(|_| io::ErrorKind::InvalidData)?
        .lines())
}

pub async fn identity(pid: u32) -> io::Result<Option<String>> {
    #[cfg(target_os = "macos")]
    {
        Ok(super::macos::members(pid, false)
            .await?
            .pop()
            .map(|member| member.started))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Ok(snapshot()
            .await?
            .into_iter()
            .find(|(member, _)| member.pid == pid)
            .map(|(member, _)| member.started))
    }
    #[cfg(windows)]
    {
        let _ = pid;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "POSIX process identity is unavailable on Windows",
        ))
    }
}

pub async fn process_group_memory(pid: u32) -> io::Result<Option<(String, u64)>> {
    #[cfg(target_os = "macos")]
    {
        super::macos::memory(pid).await
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let processes = snapshot().await?;
        Ok(processes
            .iter()
            .find(|(member, _)| member.pid == pid && member.pgid == pid)
            .map(|(root, _)| {
                (
                    root.started.clone(),
                    processes
                        .iter()
                        .filter(|(member, _)| member.pgid == pid)
                        .map(|(_, rss)| rss)
                        .sum(),
                )
            }))
    }
    #[cfg(windows)]
    {
        let _ = pid;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Shell process-tree memory limits are unavailable on Windows",
        ))
    }
}

pub fn is_alive(pid: u32) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    {
        super::macos::alive(pid)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()?;
        Ok(output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .any(|state| !state.starts_with('Z')))
    }
    #[cfg(windows)]
    {
        let _ = pid;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "POSIX process observation is unavailable on Windows",
        ))
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::{Group, NativeGroupSystem};
    use crate::platform::process::KillOptions;
    use std::{process::Stdio, sync::Arc};

    #[compio::test]
    async fn terminating_an_already_reaped_child_never_signals_the_stored_pid() {
        use super::Owned;
        let mut exited_cmd = compio::process::Command::new("cmd");
        exited_cmd.args(["/C", "exit", "0"]);
        let mut exited = Owned::new(exited_cmd.spawn().unwrap(), false);
        exited.wait().await.unwrap();
        let mut decoy_cmd = compio::process::Command::new("ping");
        decoy_cmd.args(["-n", "60", "127.0.0.1"]);
        let _ = decoy_cmd.stdout(Stdio::null());
        let mut decoy = Owned::new(decoy_cmd.spawn().unwrap(), false);
        let mut group = Group::new(
            Arc::new(NativeGroupSystem),
            decoy.id().expect("decoy is live"),
            false,
        )
        .await
        .unwrap();
        let status = group
            .terminate(&mut exited, KillOptions::default())
            .await
            .unwrap()
            .expect("reaped child reports its status");
        let alive = decoy.try_wait().unwrap().is_none();
        decoy.start_kill().unwrap();
        decoy.wait().await.unwrap();
        assert_eq!(status.code(), Some(0));
        assert!(alive, "the stale-PID terminate signalled a live process");
    }
}
