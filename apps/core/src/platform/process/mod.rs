use crate::exec::{Drained, TaskHandle};
use futures_channel::oneshot;
use futures_util::FutureExt;
use maitake_sync::{Semaphore, WaitQueue};
use see::sync as watch;
use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    pin::pin,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
#[cfg(unix)]
mod fds;
#[cfg(target_os = "macos")]
pub(crate) mod macos;
#[cfg(test)]
mod tests;
pub(crate) mod tree;
pub use tree::{
    GroupSystem, Member, Members, NativeGroupSystem, identity, is_alive, process_group_memory,
};
const FORCED_DRAIN_IDLE: Duration = Duration::from_millis(100);
const FORCED_DRAIN_TOTAL: Duration = Duration::from_secs(1);
const LEFTOVER_RETRY_FIRST: Duration = Duration::from_secs(1);
const LEFTOVER_RETRY_LAST: Duration = Duration::from_secs(60);
const LEFTOVER_NOTE: &str =
    "\n[ycoding] Some processes this command started could not be stopped and are still running.\n";
const OUTPUT_CAPACITY: usize = 16;
#[derive(Debug)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    pub extend_env: bool,
    pub stdin: Input,
    pub stdout: Output,
    pub stderr: Output,
    pub additional_fds: BTreeMap<u32, FdDirection>,
    pipe_from: Option<Box<(Command, PipeOptions)>>,
    pub timeout: Duration,
    pub detached: bool,
    pub kill: KillOptions,
    pub shell: Option<ShellRoute>,
    pub(crate) system: Arc<dyn GroupSystem>,
    pub(crate) group_cleanup: bool,
}
impl Command {
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: BTreeMap::new(),
            cwd: None,
            extend_env: true,
            stdin: Input::Pipe,
            stdout: Output::Pipe,
            stderr: Output::Pipe,
            additional_fds: BTreeMap::new(),
            pipe_from: None,
            timeout: Duration::ZERO,
            detached: cfg!(unix),
            kill: KillOptions::default(),
            shell: None,
            system: Arc::new(NativeGroupSystem),
            group_cleanup: false,
        }
    }
    pub fn pipe_to(self, mut next: Self, options: PipeOptions) -> Self {
        next.pipe_from = Some(Box::new((self, options)));
        next
    }
    pub fn describe(&self) -> String {
        let current = if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        };
        match &self.pipe_from {
            Some(left) => format!("{} | {current}", left.0.describe()),
            None => current,
        }
    }
}
#[derive(Debug)]
pub enum ShellRoute {
    System,
    Path(PathBuf),
}
#[derive(Debug, Default)]
pub enum Input {
    #[default]
    Pipe,
    Ignore,
    Inherit,
    Bytes(Vec<u8>),
    Stream(async_channel::Receiver<io::Result<Vec<u8>>>),
}
#[derive(Clone, Copy, Debug, Default)]
pub enum Output {
    #[default]
    Pipe,
    Ignore,
    Inherit,
}
#[derive(Clone, Copy, Debug)]
pub enum FdDirection {
    Input,
    Output,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PipeSource {
    #[default]
    Stdout,
    Stderr,
    All,
    Fd(u32),
}
#[derive(Clone, Copy, Debug, Default)]
pub struct PipeOptions {
    pub from: PipeSource,
    pub to: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KillSignal {
    #[default]
    Term,
    Kill,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct KillOptions {
    pub signal: KillSignal,
    pub force_kill_after: Option<Duration>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Stdout,
    Stderr,
    Fd(u32),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Termination {
    Exit,
    Timeout,
    MemoryLimit,
    Cancelled,
    Killed,
}
#[derive(Clone, Debug)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub reason: Termination,
}
#[derive(Default)]
pub struct RunOptions {
    pub stdin: Option<Input>,
    pub signal: Option<watch::Receiver<bool>>,
    pub max_output_bytes: Option<usize>,
    pub max_error_bytes: Option<usize>,
    pub combine_output: bool,
    pub timeout: Option<Duration>,
}
pub struct RunResult {
    pub command: String,
    pub exit: Exit,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub output: Option<Vec<u8>>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub output_truncated: Option<bool>,
}
impl RunResult {
    pub fn require_success(&self) -> std::io::Result<&Self> {
        self.require_exit_in(&[0])
    }
    pub fn require_exit_in(&self, codes: &[i32]) -> std::io::Result<&Self> {
        if self.exit.code.is_some_and(|code| codes.contains(&code)) {
            return Ok(self);
        }
        Err(std::io::Error::other(format!(
            "Command failed{}: {}{}",
            self.exit
                .code
                .map(|code| format!(" (exit {code})"))
                .unwrap_or_default(),
            self.command,
            if self.stderr.is_empty() {
                String::new()
            } else {
                format!(": {}", String::from_utf8_lossy(&self.stderr).trim())
            }
        )))
    }
}
pub struct Chunk {
    pub kind: StreamKind,
    pub bytes: Vec<u8>,
}
pub struct OutputReceiver {
    rx: async_channel::Receiver<(Chunk, maitake_sync::semaphore::OwnedPermit)>,
}
impl OutputReceiver {
    pub async fn recv(&self) -> Result<Chunk, async_channel::RecvError> {
        self.rx.recv().await.map(|(chunk, _permit)| chunk)
    }
    pub fn try_recv(&self) -> Result<Chunk, async_channel::TryRecvError> {
        self.rx.try_recv().map(|(chunk, _permit)| chunk)
    }
    pub fn close(&self) -> bool {
        self.rx.close()
    }
    pub fn is_closed(&self) -> bool {
        self.rx.is_closed()
    }
}
pub(crate) type OnEnqueue = Box<dyn FnOnce() + Send>;
enum Request {
    Signal(KillSignal, oneshot::Sender<io::Result<()>>),
    Release(oneshot::Sender<()>),
    Write(Vec<u8>, oneshot::Sender<io::Result<()>>, Option<OnEnqueue>),
    CloseInput(oneshot::Sender<io::Result<()>>),
    Terminate(Termination, oneshot::Sender<io::Result<()>>),
    Timeout(Duration),
    Kill(KillOptions, oneshot::Sender<io::Result<()>>),
    WriteFd(u32, Vec<u8>, oneshot::Sender<io::Result<()>>),
    CloseFd(u32, oneshot::Sender<io::Result<()>>),
}
enum InputRequest {
    Write(u32, Vec<u8>, oneshot::Sender<io::Result<()>>),
    Close(u32, oneshot::Sender<io::Result<()>>),
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Teardown {
    pub attempt: u64,
    pub failure: Option<(io::ErrorKind, String)>,
}
#[derive(Clone)]
pub struct Control {
    running: Arc<AtomicBool>,
    pid: u32,
    sender: async_channel::Sender<Request>,
    group: Arc<maitake_sync::Mutex<tree::Group>>,
    abandon: Arc<WaitQueue>,
    teardown: watch::Receiver<Teardown>,
    exited: watch::Receiver<Option<std::process::ExitStatus>>,
}
impl Control {
    pub(crate) async fn reap_group(&self, grace: Duration) -> io::Result<()> {
        self.group.lock().await.sweep(grace).await
    }
    pub(crate) async fn exited(&self) -> Option<std::process::ExitStatus> {
        let mut exited = self.exited.clone();
        exited
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|status| *status)
    }
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }
    pub async fn signal(&self, signal: KillSignal) -> io::Result<()> {
        if !self.is_running() {
            return Ok(());
        }
        self.settle(|reply| Request::Signal(signal, reply)).await
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn terminate_now(&self) {
        if self.sender.is_closed() {
            return;
        }
        self.abandon.wake();
    }
    pub fn teardown(&self) -> watch::Receiver<Teardown> {
        self.teardown.clone()
    }
    fn settled(&self) -> io::Result<()> {
        match &self.teardown.borrow().failure {
            Some((kind, message)) => Err(io::Error::new(*kind, message.clone())),
            None => Ok(()),
        }
    }
    async fn settle(
        &self,
        request: impl FnOnce(oneshot::Sender<io::Result<()>>) -> Request,
    ) -> io::Result<()> {
        let (send, receive) = oneshot::channel();
        if self.sender.send(request(send)).await.is_err() {
            return self.settled();
        }
        receive.await.unwrap_or_else(|_| self.settled())
    }
    pub async fn write(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.write_observed(bytes, None).await
    }
    async fn write_observed(
        &self,
        bytes: Vec<u8>,
        on_enqueue: Option<OnEnqueue>,
    ) -> io::Result<()> {
        let (send, receive) = oneshot::channel();
        self.sender
            .send(Request::Write(bytes, send, on_enqueue))
            .await
            .map_err(closed)?;
        receive.await.map_err(closed)?
    }
    pub async fn close_input(&self) -> io::Result<()> {
        self.settle(Request::CloseInput).await
    }
    pub async fn terminate(&self, reason: Termination) -> io::Result<()> {
        self.settle(|reply| Request::Terminate(reason, reply)).await
    }
    pub async fn set_timeout(&self, duration: Duration) -> io::Result<()> {
        self.sender
            .send(Request::Timeout(duration))
            .await
            .map_err(closed)
    }
    pub async fn kill(&self, options: KillOptions) -> io::Result<()> {
        self.settle(|reply| Request::Kill(options, reply)).await
    }
    pub async fn write_fd(&self, fd: u32, bytes: Vec<u8>) -> io::Result<()> {
        if fd == 0 {
            return self.write(bytes).await;
        }
        let (send, receive) = oneshot::channel();
        self.sender
            .send(Request::WriteFd(fd, bytes, send))
            .await
            .map_err(closed)?;
        receive.await.map_err(closed)?
    }
    pub async fn close_fd(&self, fd: u32) -> io::Result<()> {
        if fd == 0 {
            return self.close_input().await;
        }
        self.settle(|reply| Request::CloseFd(fd, reply)).await
    }
}
pub struct Process {
    started: Option<String>,
    force_on_drop: bool,
    control: Control,
    output: Option<OutputReceiver>,
    task: Option<TaskHandle<io::Result<Exit>>>,
    exit: Option<Exit>,
    owned: Vec<Process>,
    pumps: Vec<TaskHandle<io::Result<()>>>,
    pump_error: Arc<std::sync::Mutex<Option<io::Error>>>,
    cancellation: Option<TaskHandle<()>>,
}
impl Process {
    pub fn is_running(&self) -> bool {
        self.control.is_running()
    }
    pub async fn shutdown_gracefully(&mut self, grace: Duration) -> io::Result<Option<Exit>> {
        if self.is_running() {
            match self.control.close_input().await {
                Ok(()) => (),
                Err(error) if !self.is_running() || error.kind() == io::ErrorKind::BrokenPipe => (),
                Err(error) => return Err(error),
            }
            self.control.signal(KillSignal::Term).await?;
        }
        match crate::exec::timeout(grace, self.wait()).await {
            Ok(exit) => exit.map(Some),
            Err(_) => Ok(None),
        }
    }
    // Reaps descendants a leader left behind after it exited and was joined.
    pub async fn reap_group(&self, grace: Duration) -> io::Result<()> {
        self.control.reap_group(grace).await
    }
    pub fn leader_started(&self) -> Option<String> {
        self.started.clone()
    }
    pub async fn release(mut self) -> io::Result<()> {
        if self.task.is_some() {
            let (send, receive) = oneshot::channel();
            if self
                .control
                .sender
                .send(Request::Release(send))
                .await
                .is_ok()
            {
                let _ = receive.await;
            }
        }
        self.force_on_drop = false;
        Ok(())
    }
    pub fn pid(&self) -> u32 {
        self.control.pid
    }
    pub fn control(&self) -> Control {
        self.control.clone()
    }
    pub fn take_output(&mut self) -> Option<OutputReceiver> {
        self.output.take()
    }
    pub async fn write(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.control.write(bytes).await
    }
    pub(crate) async fn write_observed(
        &self,
        bytes: Vec<u8>,
        on_enqueue: Option<OnEnqueue>,
    ) -> io::Result<()> {
        self.control.write_observed(bytes, on_enqueue).await
    }
    pub async fn terminate(&self, reason: Termination) -> io::Result<()> {
        self.control.terminate(reason).await
    }
    pub async fn set_timeout(&self, duration: Duration) -> io::Result<()> {
        self.control.set_timeout(duration).await
    }
    pub async fn kill(&mut self, options: KillOptions) -> io::Result<Exit> {
        self.control.kill(options).await?;
        self.wait().await
    }
    pub async fn shutdown(&mut self, grace: Duration) -> io::Result<Exit> {
        self.control.close_input().await?;
        self.kill(KillOptions {
            signal: KillSignal::Term,
            force_kill_after: Some(grace),
        })
        .await
    }
    pub async fn wait(&mut self) -> io::Result<Exit> {
        if let Some(exit) = &self.exit {
            return Ok(exit.clone());
        }
        let result = self
            .task
            .as_mut()
            .ok_or_else(|| io::Error::other("Process was already joined"))?
            .await
            .map_err(io::Error::other)?;
        self.task = None;
        let exit = result?;
        for child in &self.owned {
            child.control.terminate(Termination::Cancelled).await?;
        }
        for task in &mut self.pumps {
            if !task.is_finished() {
                task.abort();
            }
            match task.await {
                Ok(result) => result?,
                Err(error) if error.is_cancelled() => (),
                Err(error) => return Err(io::Error::other(error)),
            }
        }
        self.pumps.clear();
        if let Some(error) = self
            .pump_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            return Err(error);
        }
        for child in &mut self.owned {
            Box::pin(child.wait()).await?;
        }
        self.owned.clear();
        if let Some(mut task) = self.cancellation.take() {
            task.abort();
            let _ = task.await;
        }
        self.exit = Some(exit.clone());
        Ok(exit)
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if let Some(task) = &mut self.cancellation {
            task.abort();
        }
        for task in &mut self.pumps {
            task.abort();
        }
        if self.force_on_drop
            && let Some(task) = self.task.take()
        {
            self.control.terminate_now();
            task.detach();
        }
    }
}

pub async fn spawn(mut command: Command) -> io::Result<Process> {
    let input = std::mem::take(&mut command.stdin);
    let upstream = command.pipe_from.take();
    let upstream = match upstream {
        Some(upstream) => Some((Box::pin(spawn(upstream.0)).await?, upstream.1)),
        None => None,
    };
    command.stdin = match input {
        Input::Ignore => Input::Ignore,
        Input::Inherit => Input::Inherit,
        _ => Input::Pipe,
    };
    if let Some((_, options)) = &upstream {
        if options.to == 0 {
            command.stdin = Input::Pipe;
        } else {
            command
                .additional_fds
                .insert(options.to, FdDirection::Input);
        }
    }
    let mut process = spawn_standard(command).await?;
    if let Some((mut upstream, options)) = upstream {
        let output = upstream
            .take_output()
            .ok_or_else(|| io::Error::other("Pipeline output already taken"))?;
        let control = process.control();
        process.pumps.push(crate::exec::spawn(async move {
            while let Ok(chunk) = output.recv().await {
                let selected = match options.from {
                    PipeSource::Stdout => chunk.kind == StreamKind::Stdout,
                    PipeSource::Stderr => chunk.kind == StreamKind::Stderr,
                    PipeSource::All => {
                        matches!(chunk.kind, StreamKind::Stdout | StreamKind::Stderr)
                    }
                    PipeSource::Fd(fd) => chunk.kind == StreamKind::Fd(fd),
                };
                if selected && let Err(error) = control.write_fd(options.to, chunk.bytes).await {
                    if control.sender.is_closed() {
                        return Ok(());
                    }
                    return Err(error);
                }
            }
            if !control.sender.is_closed() {
                control.close_fd(options.to).await?;
            }
            Ok(())
        }));
        process.owned.push(upstream);
    } else if matches!(input, Input::Bytes(_) | Input::Stream(_)) {
        let control = process.control();
        let pump_error = process.pump_error.clone();
        process.pumps.push(crate::exec::spawn(async move {
            let feed = async {
                match input {
                    Input::Bytes(bytes) => control.write(bytes).await?,
                    Input::Stream(stream) => {
                        while let Ok(bytes) = stream.recv().await {
                            control.write(bytes?).await?;
                        }
                    }
                    _ => unreachable!("stream input selected"),
                }
                control.close_input().await
            }
            .await;
            if let Err(error) = feed {
                {
                    let mut slot = pump_error
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if slot.is_none() {
                        *slot = Some(io::Error::new(error.kind(), error.to_string()));
                    }
                }
                let _ = control.terminate(Termination::Cancelled).await;
                return Err(error);
            }
            Ok(())
        }));
    }
    Ok(process)
}

async fn spawn_standard(command: Command) -> io::Result<Process> {
    crate::exec::spawn_local(async move {
        #[cfg(unix)]
        let extra = fds::prepare(&command.additional_fds)?;
        #[cfg(windows)]
        if !command.additional_fds.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Additional process FDs are unavailable on Windows",
            ));
        }
        let routed = command.shell.as_ref().map(|route| {
            let shell = match route {
                ShellRoute::Path(path) => path.clone(),
                ShellRoute::System => {
                    if cfg!(windows) {
                        command
                            .env
                            .get("COMSPEC")
                            .map(PathBuf::from)
                            .or_else(|| {
                                command
                                    .extend_env
                                    .then(|| std::env::var_os("COMSPEC").map(PathBuf::from))
                                    .flatten()
                            })
                            .unwrap_or_else(|| "cmd.exe".into())
                    } else {
                        "/bin/sh".into()
                    }
                }
            };
            let args = if cfg!(windows)
                && shell
                    .file_stem()
                    .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("cmd"))
            {
                vec!["/d".into(), "/s".into(), "/c".into(), command.describe()]
            } else {
                vec!["-c".into(), command.describe()]
            };
            (shell, args)
        });
        let mut cmd = compio::process::Command::new(
            routed
                .as_ref()
                .map_or_else(|| PathBuf::from(&command.program), |route| route.0.clone()),
        );
        cmd.args(routed.as_ref().map_or(&command.args, |route| &route.1));
        let _ = cmd.stdin(match command.stdin {
            Input::Inherit => Stdio::inherit(),
            Input::Ignore => Stdio::null(),
            _ => Stdio::piped(),
        });
        let _ = cmd.stdout(stdio(command.stdout));
        let _ = cmd.stderr(stdio(command.stderr));
        if !command.extend_env {
            cmd.env_clear();
        }
        cmd.envs(&command.env);
        if let Some(cwd) = &command.cwd {
            cmd.current_dir(cwd);
        }
        #[cfg(unix)]
        unsafe {
            let detached = command.detached;
            let child_fds = extra.child;
            cmd.pre_exec(move || {
                if detached && libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                use std::os::fd::AsRawFd;
                for (target, source) in &child_fds {
                    if libc::dup2(source.as_raw_fd(), *target) == -1 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        #[cfg(windows)]
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        let spawned = cmd.spawn()?;
        crate::exec::set_nonblocking_pipes(&spawned)?;
        let (mut child, group) =
            tree::Owned::with_group(spawned, command.detached, command.system.clone()).await?;
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("Spawn returned no process ID"))?;
        let (sender, receiver) = async_channel::bounded(16);
        let (output, receive) = async_channel::unbounded();
        let output_budget = Arc::new(Semaphore::new(OUTPUT_CAPACITY));
        let started = group.started();
        let group = Arc::new(maitake_sync::Mutex::new(group));
        let abandon = Arc::new(WaitQueue::new());
        let (teardown_sender, teardown) = watch::channel(Teardown::default());
        let (exit_sender, exited) = watch::channel(None);
        let control = Control {
            running: Arc::new(AtomicBool::new(true)),
            pid,
            sender,
            group: group.clone(),
            abandon: abandon.clone(),
            teardown,
            exited,
        };
        #[cfg(unix)]
        let parents = extra.parent;
        let mut inputs: BTreeMap<u32, InputSink> = BTreeMap::new();
        let mut readers: Vec<TaskHandle<io::Result<()>>> = Vec::new();
        #[cfg(unix)]
        for (fd, (direction, stream)) in parents {
            let stream = compio::net::UnixStream::from_std(stream)?;
            match direction {
                FdDirection::Input => {
                    inputs.insert(fd, InputSink::Unix(stream));
                }
                FdDirection::Output => {
                    let output = output.clone();
                    let budget = output_budget.clone();
                    let control = control.clone();
                    readers.push(crate::exec::spawn_local(async move {
                        let result = read_fd(stream, fd, output, budget).await;
                        if result.is_err() {
                            control.terminate(Termination::Cancelled).await?;
                        }
                        result
                    }));
                }
            }
        }
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let running = control.running.clone();
        let task = crate::exec::spawn_local(async move {
            let root = supervise(
                child,
                Streams {
                    stdin,
                    stdout,
                    stderr,
                    inputs,
                },
                Drained::new(receiver),
                output,
                output_budget,
                Settings {
                    running,
                    timeout: command.timeout,
                    kill: command.kill,
                    group,
                    cleanup: command.group_cleanup,
                    abandon,
                    teardown: teardown_sender,
                    exited: exit_sender,
                },
            );
            let extra = async {
                for task in readers {
                    task.await.map_err(io::Error::other)??;
                }
                Ok::<_, io::Error>(())
            };
            let (root, extra) = futures_util::future::join(root, extra).await;
            extra?;
            root
        });
        Ok(Process {
            started,
            force_on_drop: true,
            control,
            output: Some(OutputReceiver { rx: receive }),
            task: Some(task),
            exit: None,
            owned: Vec::new(),
            pumps: Vec::new(),
            pump_error: Arc::new(std::sync::Mutex::new(None)),
            cancellation: None,
        })
    })
    .await
    .map_err(io::Error::other)?
}

enum InputSink {
    Stdin(compio::process::ChildStdin),
    #[cfg(unix)]
    Unix(compio::net::UnixStream),
}
impl InputSink {
    async fn write_all(&mut self, bytes: Vec<u8>) -> io::Result<()> {
        use compio::io::AsyncWriteExt;
        match self {
            Self::Stdin(stdin) => stdin.write_all(bytes).await.0,
            #[cfg(unix)]
            Self::Unix(stream) => stream.write_all(bytes).await.0,
        }
    }
    async fn shutdown(&mut self) -> io::Result<()> {
        use compio::io::AsyncWrite;
        match self {
            Self::Stdin(stdin) => stdin.shutdown().await,
            #[cfg(unix)]
            Self::Unix(stream) => stream.shutdown().await,
        }
    }
}
struct Streams {
    stdin: Option<compio::process::ChildStdin>,
    stdout: Option<compio::process::ChildStdout>,
    stderr: Option<compio::process::ChildStderr>,
    inputs: BTreeMap<u32, InputSink>,
}
struct Settings {
    running: Arc<AtomicBool>,
    timeout: Duration,
    kill: KillOptions,
    group: Arc<maitake_sync::Mutex<tree::Group>>,
    cleanup: bool,
    abandon: Arc<WaitQueue>,
    teardown: watch::Sender<Teardown>,
    exited: watch::Sender<Option<std::process::ExitStatus>>,
}
fn clear_later(
    group: Arc<maitake_sync::Mutex<tree::Group>>,
    kill: KillOptions,
    leader: Option<u32>,
) {
    crate::exec::spawn_local(async move {
        let mut wait = LEFTOVER_RETRY_FIRST;
        loop {
            crate::exec::sleep(wait).await;
            if group.lock().await.stop(kill).await.is_ok() {
                break;
            }
            wait = (wait * 2).min(LEFTOVER_RETRY_LAST);
        }
        tracing::info!(group = ?leader, "processes of an ended command are gone");
    })
    .detach();
}
async fn attempt(
    group: &maitake_sync::Mutex<tree::Group>,
    child: &mut tree::Owned,
    options: KillOptions,
    teardown: &watch::Sender<Teardown>,
) -> io::Result<Option<std::process::ExitStatus>> {
    let result = group.lock().await.terminate(child, options).await;
    teardown.send_modify(|state| {
        state.attempt += 1;
        state.failure = result
            .as_ref()
            .err()
            .map(|error| (error.kind(), error.to_string()));
    });
    result
}
async fn supervise(
    mut child: tree::Owned,
    streams: Streams,
    requests: Drained<Request>,
    output: async_channel::Sender<(Chunk, maitake_sync::semaphore::OwnedPermit)>,
    output_budget: Arc<Semaphore>,
    settings: Settings,
) -> io::Result<Exit> {
    use compio::io::AsyncRead;
    let mut stdout = streams.stdout;
    let mut stderr = streams.stderr;
    let mut inputs = streams.inputs;
    if let Some(stdin) = streams.stdin {
        inputs.insert(0, InputSink::Stdin(stdin));
    }
    let kill = settings.kill;
    #[cfg(unix)]
    {
        child.released = true;
    }
    let group = settings.group.clone();
    let cleanup = settings.cleanup;
    let abandon = settings.abandon.clone();
    let teardown = &settings.teardown;
    let (input, input_requests) = async_channel::bounded(16);
    let mut input_task = crate::exec::spawn_local(async move {
        while let Ok(request) = input_requests.recv().await {
            match request {
                InputRequest::Write(fd, bytes, reply) => {
                    let result = match inputs.get_mut(&fd) {
                        Some(stdin) => stdin.write_all(bytes).await,
                        None if fd != 0 => Ok(()),
                        None => Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "Process input closed",
                        )),
                    };
                    let _ = reply.send(result);
                }
                InputRequest::Close(fd, reply) => {
                    let result = match inputs.remove(&fd) {
                        Some(mut stdin) => stdin.shutdown().await,
                        None => Ok(()),
                    };
                    let _ = reply.send(result);
                }
            }
        }
    });
    let mut out_buf = Some(Vec::with_capacity(65536));
    let mut err_buf = Some(Vec::with_capacity(65536));
    type PipeRead<P> = TaskHandle<(P, io::Result<usize>, Vec<u8>)>;
    let mut stdout_read: Option<PipeRead<compio::process::ChildStdout>> = None;
    let mut stderr_read: Option<PipeRead<compio::process::ChildStderr>> = None;
    let mut out_open = stdout.is_some();
    let mut err_open = stderr.is_some();
    let mut output = Some(output);
    let mut deadline = (!settings.timeout.is_zero()).then(|| Instant::now() + settings.timeout);
    let mut exit = None;
    let mut reason = Termination::Exit;
    let mut pending = None;
    let mut released = false;
    let mut closed = false;
    let mut forced: Option<Instant> = None;
    let mut last_data = Instant::now();
    let mut unresolved = false;
    let mut note = None;
    let leader = child.id();
    let mut discard = false;
    let mut abandoned = false;
    let mut final_attempt = false;
    let result = async {
        while exit.is_none() || out_open || err_open || unresolved {
            if !out_open
                && !err_open
                && pending.is_none()
                && note.is_none()
                && !(cleanup && exit.is_none())
            {
                output = None;
            }
            if exit.is_some() {
                settings.running.store(false, Ordering::Release);
            }
            if out_open
                && pending.is_none()
                && stdout_read.is_none()
                && let (Some(mut stream), Some(mut buf)) = (stdout.take(), out_buf.take())
            {
                buf.clear();
                stdout_read = Some(crate::exec::spawn_local(async move {
                    let compio::BufResult(res, buf) = stream.read(buf).await;
                    (stream, res, buf)
                }));
            }
            if err_open
                && pending.is_none()
                && stderr_read.is_none()
                && let (Some(mut stream), Some(mut buf)) = (stderr.take(), err_buf.take())
            {
                buf.clear();
                stderr_read = Some(crate::exec::spawn_local(async move {
                    let compio::BufResult(res, buf) = stream.read(buf).await;
                    (stream, res, buf)
                }));
            }
            let drain_end = forced.map(|forced| {
                (last_data.max(forced) + FORCED_DRAIN_IDLE).min(forced + FORCED_DRAIN_TOTAL)
            });
            let deadline_target = (exit.is_none() || (cleanup && forced.is_none() && !unresolved))
                .then_some(deadline)
                .flatten();
            enum LoopEvent {
                Sent(Result<maitake_sync::semaphore::OwnedPermit, ()>),
                DrainEnd,
                Stdout(
                    Result<
                        (compio::process::ChildStdout, io::Result<usize>, Vec<u8>),
                        crate::exec::TaskError,
                    >,
                ),
                Stderr(
                    Result<
                        (compio::process::ChildStderr, io::Result<usize>, Vec<u8>),
                        crate::exec::TaskError,
                    >,
                ),
                Exit(io::Result<std::process::ExitStatus>),
                Abandon,
                Request(Result<Request, async_channel::RecvError>),
                Deadline,
            }
            let event = {
                let mut sent_fut = pin!(
                    async {
                        if pending.is_some() {
                            let sender = output.as_ref().expect("pending output has a sender");
                            let mut closed_fut = pin!(sender.closed().fuse());
                            let mut acquire_fut = pin!(output_budget.acquire_owned(1).fuse());
                            futures_util::select_biased! {
                                _ = closed_fut => Err(()),
                                permit = acquire_fut => permit.map_err(|_| ()),
                            }
                        } else {
                            std::future::pending().await
                        }
                    }
                    .fuse()
                );
                let mut drain_fut = pin!(
                    async {
                        match drain_end {
                            Some(at) => crate::exec::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    }
                    .fuse()
                );
                let mut out_fut = pin!(
                    async {
                        if out_open && pending.is_none() {
                            match stdout_read.as_mut() {
                                Some(handle) => handle.await,
                                None => std::future::pending().await,
                            }
                        } else {
                            std::future::pending().await
                        }
                    }
                    .fuse()
                );
                let mut err_fut = pin!(
                    async {
                        if err_open && pending.is_none() {
                            match stderr_read.as_mut() {
                                Some(handle) => handle.await,
                                None => std::future::pending().await,
                            }
                        } else {
                            std::future::pending().await
                        }
                    }
                    .fuse()
                );
                let mut exit_fut = pin!(
                    async {
                        if exit.is_none() {
                            child.wait().await
                        } else {
                            std::future::pending().await
                        }
                    }
                    .fuse()
                );
                let mut abandon_fut = pin!(
                    async {
                        if !abandoned {
                            let _ = abandon.wait().await;
                        } else {
                            std::future::pending().await
                        }
                    }
                    .fuse()
                );
                let mut req_fut = pin!(
                    async {
                        if !released && !closed {
                            requests.recv().await
                        } else {
                            std::future::pending().await
                        }
                    }
                    .fuse()
                );
                let mut deadline_fut = pin!(
                    async {
                        match deadline_target {
                            Some(at) => crate::exec::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    }
                    .fuse()
                );
                let mut next = pin!(
                    async {
                        futures_util::select! {
                            sent = sent_fut => LoopEvent::Sent(sent),
                            () = drain_fut => LoopEvent::DrainEnd,
                            read = out_fut => LoopEvent::Stdout(read),
                            read = err_fut => LoopEvent::Stderr(read),
                            () = abandon_fut => LoopEvent::Abandon,
                            request = req_fut => LoopEvent::Request(request),
                            () = deadline_fut => LoopEvent::Deadline,
                        }
                    }
                    .fuse()
                );
                futures_util::select_biased! {
                    status = exit_fut => LoopEvent::Exit(status),
                    event = next => event,
                }
            };
            match event {
                LoopEvent::Sent(sent) => {
                    let delivered = match sent {
                        Ok(permit) => {
                            let chunk = pending.take().expect("pending output selected");
                            output
                                .as_ref()
                                .expect("pending output has a sender")
                                .try_send((chunk, permit))
                                .is_ok()
                        }
                        Err(()) => false,
                    };
                    if !delivered {
                        pending = None;
                        discard = true;
                        if exit.is_none() && !released {
                            match attempt(&group, &mut child, kill, teardown).await {
                                Ok(status) => {
                                    reason = Termination::Cancelled;
                                    if let Some(status) = status {
                                        exit = Some(status);
                                    }
                                    if cleanup && forced.is_none() {
                                        forced = Some(Instant::now());
                                    }
                                    unresolved = false;
                                }
                                Err(_) => {
                                    unresolved = true;
                                }
                            }
                        } else if cleanup {
                            out_open = false;
                            err_open = false;
                            stdout_read = None;
                            stderr_read = None;
                        }
                    }
                }
                LoopEvent::DrainEnd => {
                    if let Some(chunk) = pending.take()
                        && let Some(sender) = &output
                        && let Ok(permit) = output_budget.try_acquire_owned(1)
                    {
                        let _ = sender.try_send((chunk, permit));
                    }
                    out_open = false;
                    err_open = false;
                    stdout_read = None;
                    stderr_read = None;
                }
                LoopEvent::Stdout(read) => {
                    stdout_read = None;
                    let (stream, res, buf) = read.map_err(io::Error::other)?;
                    let count = res?;
                    out_open = count != 0;
                    if count != 0 {
                        last_data = Instant::now();
                        if !discard {
                            pending = Some(Chunk {
                                kind: StreamKind::Stdout,
                                bytes: buf[..count].to_vec(),
                            });
                        }
                    }
                    stdout = Some(stream);
                    out_buf = Some(buf);
                }
                LoopEvent::Stderr(read) => {
                    stderr_read = None;
                    let (stream, res, buf) = read.map_err(io::Error::other)?;
                    let count = res?;
                    err_open = count != 0;
                    if count != 0 {
                        last_data = Instant::now();
                        if !discard {
                            pending = Some(Chunk {
                                kind: StreamKind::Stderr,
                                bytes: buf[..count].to_vec(),
                            });
                        }
                    }
                    stderr = Some(stream);
                    err_buf = Some(buf);
                }
                LoopEvent::Exit(status) => {
                    exit = Some(status?);
                    let _ = settings.exited.send_replace(exit);
                    if cleanup
                        && cfg!(unix)
                        && reason == Termination::Exit
                        && !unresolved
                        && group
                            .lock()
                            .await
                            .terminate(&mut child, kill)
                            .await
                            .is_err()
                    {
                        forced.get_or_insert_with(Instant::now);
                        tracing::warn!(
                            group = ?leader,
                            "processes of an ended command could not be cleared; retrying"
                        );
                        note = Some(Chunk {
                            kind: StreamKind::Stderr,
                            bytes: LEFTOVER_NOTE.as_bytes().to_vec(),
                        });
                        clear_later(group.clone(), kill, leader);
                    }
                }
                LoopEvent::Abandon => {
                    abandoned = true;
                    if exit.is_none() || unresolved || cleanup {
                        match attempt(&group, &mut child, kill, teardown).await {
                            Ok(status) => {
                                if exit.is_none() {
                                    reason = Termination::Killed;
                                }
                                if let Some(status) = status {
                                    exit = Some(status);
                                }
                                if cleanup && forced.is_none() {
                                    forced = Some(Instant::now());
                                }
                                unresolved = false;
                            }
                            Err(error) => {
                                tracing::error!("Process group cleanup failed during abandonment");
                                final_attempt = true;
                                return Err(error);
                            }
                        }
                    }
                }
                LoopEvent::Request(request) => match request {
                    Ok(Request::Release(reply)) => {
                        released = true;
                        child.released = true;
                        let _ = reply.send(());
                    }
                    Ok(Request::Signal(signal, reply)) => {
                        reason = Termination::Killed;
                        let result = if exit.is_none() {
                            group.lock().await.signal(signal).await
                        } else {
                            Ok(())
                        };
                        let _ = reply.send(result);
                    }
                    Ok(Request::Write(bytes, reply, on_enqueue)) => {
                        if let Err(error) = input.try_send(InputRequest::Write(0, bytes, reply)) {
                            if let InputRequest::Write(_, _, reply) = error.into_inner() {
                                let _ = reply.send(Err(io::Error::new(
                                    io::ErrorKind::WouldBlock,
                                    "Process input queue full or closed",
                                )));
                            }
                        } else if let Some(enqueued) = on_enqueue {
                            enqueued();
                        }
                    }
                    Ok(Request::CloseInput(reply)) => {
                        if let Err(error) = input.try_send(InputRequest::Close(0, reply))
                            && let InputRequest::Close(_, reply) = error.into_inner()
                        {
                            let _ = reply.send(Err(io::Error::new(
                                io::ErrorKind::WouldBlock,
                                "Process input queue full or closed",
                            )));
                        }
                    }
                    Ok(Request::WriteFd(fd, bytes, reply)) => {
                        if let Err(error) = input.try_send(InputRequest::Write(fd, bytes, reply))
                            && let InputRequest::Write(_, _, reply) = error.into_inner()
                        {
                            let _ = reply.send(Err(io::Error::new(
                                io::ErrorKind::WouldBlock,
                                "Process input queue full or closed",
                            )));
                        }
                    }
                    Ok(Request::CloseFd(fd, reply)) => {
                        if let Err(error) = input.try_send(InputRequest::Close(fd, reply))
                            && let InputRequest::Close(_, reply) = error.into_inner()
                        {
                            let _ = reply.send(Err(io::Error::new(
                                io::ErrorKind::WouldBlock,
                                "Process input queue full or closed",
                            )));
                        }
                    }
                    Ok(Request::Timeout(duration)) => {
                        deadline = (!duration.is_zero()).then(|| Instant::now() + duration);
                    }
                    Ok(Request::Terminate(termination, reply)) => {
                        if exit.is_none() || unresolved {
                            match attempt(&group, &mut child, kill, teardown).await {
                                Ok(status) => {
                                    if exit.is_none() {
                                        reason = termination;
                                    }
                                    if let Some(status) = status {
                                        exit = Some(status);
                                    }
                                    if cleanup && forced.is_none() {
                                        forced = Some(Instant::now());
                                    }
                                    unresolved = false;
                                    let _ = reply.send(Ok(()));
                                }
                                Err(error) => {
                                    unresolved = true;
                                    let _ = reply
                                        .send(Err(io::Error::new(error.kind(), error.to_string())));
                                }
                            }
                        } else {
                            if cleanup && forced.is_none() {
                                forced = Some(Instant::now());
                            }
                            let _ = reply.send(Ok(()));
                        }
                    }
                    Ok(Request::Kill(options, reply)) => {
                        if exit.is_some() && !cleanup && !unresolved {
                            let _ = reply.send(Ok(()));
                            continue;
                        }
                        match attempt(&group, &mut child, options, teardown).await {
                            Ok(status) => {
                                if exit.is_none() {
                                    reason = Termination::Killed;
                                }
                                if let Some(status) = status {
                                    exit = Some(status);
                                }
                                if cleanup && forced.is_none() {
                                    forced = Some(Instant::now());
                                }
                                unresolved = false;
                                let _ = reply.send(Ok(()));
                            }
                            Err(error) => {
                                unresolved = true;
                                let _ = reply
                                    .send(Err(io::Error::new(error.kind(), error.to_string())));
                            }
                        }
                    }
                    Err(_) => {
                        closed = true;
                        if exit.is_none() || unresolved {
                            match attempt(&group, &mut child, kill, teardown).await {
                                Ok(status) => {
                                    if exit.is_none() {
                                        reason = Termination::Cancelled;
                                    }
                                    if let Some(status) = status {
                                        exit = Some(status);
                                    }
                                    if cleanup && forced.is_none() {
                                        forced = Some(Instant::now());
                                    }
                                    unresolved = false;
                                }
                                Err(error) => {
                                    tracing::error!(
                                        "Process group cleanup failed during abandonment"
                                    );
                                    final_attempt = true;
                                    return Err(error);
                                }
                            }
                        }
                    }
                },
                LoopEvent::Deadline => {
                    deadline = None;
                    if exit.is_none() {
                        match attempt(&group, &mut child, kill, teardown).await {
                            Ok(status) => {
                                reason = Termination::Timeout;
                                if let Some(status) = status {
                                    exit = Some(status);
                                }
                                if cleanup && forced.is_none() {
                                    forced = Some(Instant::now());
                                }
                                unresolved = false;
                            }
                            Err(_) => {
                                unresolved = true;
                            }
                        }
                    } else if cleanup && forced.is_none() {
                        forced = Some(Instant::now());
                    }
                }
            }
        }
        if let Some(chunk) = note.take()
            && !discard
            && let Some(sender) = &output
            && let Ok(permit) = output_budget.acquire_owned(1).await
        {
            let _ = sender.send((chunk, permit)).await;
        }
        let status = exit.ok_or_else(|| io::Error::other("Missing exit settlement"))?;
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            Ok(Exit {
                code: status.code(),
                signal: status.signal(),
                reason,
            })
        }
        #[cfg(windows)]
        Ok(Exit {
            code: status.code(),
            signal: None,
            reason,
        })
    }
    .await;
    drop(stdout_read);
    drop(stderr_read);
    if result.is_err() && !final_attempt {
        if released {
            child.wait().await?;
        } else {
            let _ = attempt(
                &group,
                &mut child,
                KillOptions {
                    signal: KillSignal::Kill,
                    force_kill_after: Some(Duration::ZERO),
                },
                teardown,
            )
            .await;
        }
    }
    settings.running.store(false, Ordering::Release);
    input_task.abort();
    if let Err(error) = input_task.await
        && !error.is_cancelled()
    {
        return Err(io::Error::other(error));
    }
    result
}

pub async fn run(mut command: Command, mut options: RunOptions) -> io::Result<RunResult> {
    let description = command.describe();
    if command.pipe_from.is_some() && options.stdin.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "stdin option only supports a standard command",
        ));
    }
    if let Some(input) = options.stdin.take() {
        command.stdin = input;
    }
    if options
        .signal
        .as_ref()
        .is_some_and(|signal| *signal.borrow())
    {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Aborted"));
    }
    command.timeout = options.timeout.unwrap_or(command.timeout);
    let mut process = spawn(command).await?;
    process.cancellation = options
        .signal
        .map(|signal| cancel_on(signal, process.control()));
    let output = process
        .take_output()
        .ok_or_else(|| io::Error::other("Output already taken"))?;
    let capture = async {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut combined = Vec::new();
        let mut stdout_truncated = false;
        let mut stderr_truncated = false;
        let mut combined_truncated = false;
        while let Ok(chunk) = output.recv().await {
            if options.combine_output {
                if matches!(chunk.kind, StreamKind::Fd(_)) {
                    continue;
                }
                collect(
                    &mut combined,
                    &chunk.bytes,
                    options.max_output_bytes,
                    &mut combined_truncated,
                );
                continue;
            }
            match chunk.kind {
                StreamKind::Stdout => collect(
                    &mut stdout,
                    &chunk.bytes,
                    options.max_output_bytes,
                    &mut stdout_truncated,
                ),
                StreamKind::Stderr => collect(
                    &mut stderr,
                    &chunk.bytes,
                    options.max_error_bytes,
                    &mut stderr_truncated,
                ),
                StreamKind::Fd(_) => (),
            }
        }
        (
            stdout,
            stderr,
            combined,
            stdout_truncated,
            stderr_truncated,
            combined_truncated,
        )
    };
    let capture = capture.await;
    let exit = process.wait().await?;
    if exit.signal.is_some() || exit.reason != Termination::Exit {
        return Err(io::Error::other(format!(
            "Command interrupted: {:?} (signal {:?})",
            exit.reason, exit.signal
        )));
    }
    Ok(RunResult {
        command: description,
        exit,
        stdout: capture.0,
        stderr: capture.1,
        output: options.combine_output.then_some(capture.2),
        stdout_truncated: capture.3,
        stderr_truncated: capture.4,
        output_truncated: options.combine_output.then_some(capture.5),
    })
}

fn collect(buffer: &mut Vec<u8>, bytes: &[u8], limit: Option<usize>, truncated: &mut bool) {
    let remaining = limit
        .map(|limit| limit.saturating_sub(buffer.len()))
        .unwrap_or(bytes.len());
    buffer.extend_from_slice(&bytes[..remaining.min(bytes.len())]);
    *truncated |= bytes.len() > remaining;
}
fn closed(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, error.to_string())
}

#[derive(Default)]
pub struct StreamOptions {
    pub include_stderr: bool,
    pub ok_exit_codes: Option<Vec<i32>>,
    pub max_error_bytes: Option<usize>,
    pub signal: Option<watch::Receiver<bool>>,
}
pub struct TextStream {
    process: Process,
    output: OutputReceiver,
    options: StreamOptions,
    held: Vec<u8>,
    line: String,
    lines: std::collections::VecDeque<String>,
    stderr: Vec<u8>,
    stderr_truncated: bool,
    ended: bool,
    decoder_started: bool,
}
impl TextStream {
    pub fn control(&self) -> Control {
        self.process.control()
    }
    pub async fn next(&mut self) -> io::Result<Option<String>> {
        loop {
            if let Some(line) = self.lines.pop_front() {
                return Ok(Some(line));
            }
            if self.ended {
                let exit = self.process.wait().await?;
                if exit.signal.is_some() || exit.reason != Termination::Exit {
                    return Err(io::Error::other(format!(
                        "Command interrupted: {:?}",
                        exit.reason
                    )));
                }
                if self.options.ok_exit_codes.as_ref().is_some_and(|codes| {
                    !codes.is_empty() && !exit.code.is_some_and(|code| codes.contains(&code))
                }) {
                    return Err(io::Error::other(format!(
                        "Command failed (exit {:?}): {}",
                        exit.code,
                        String::from_utf8_lossy(&self.stderr)
                    )));
                }
                return Ok(None);
            }
            match self.output.recv().await {
                Ok(chunk) => {
                    if matches!(chunk.kind, StreamKind::Fd(_)) {
                        continue;
                    }
                    if chunk.kind == StreamKind::Stderr {
                        collect(
                            &mut self.stderr,
                            &chunk.bytes,
                            self.options.max_error_bytes,
                            &mut self.stderr_truncated,
                        );
                        if !self.options.include_stderr {
                            continue;
                        }
                    }
                    self.held.extend(chunk.bytes);
                    let end = super::shell::paging::page_end(&self.held, self.held.len(), false);
                    let text = String::from_utf8_lossy(&self.held[..end]);
                    if !self.decoder_started && !text.is_empty() {
                        self.decoder_started = true;
                        self.line
                            .push_str(text.strip_prefix('\u{feff}').unwrap_or(&text));
                    } else {
                        self.line.push_str(&text);
                    }
                    self.held.drain(..end);
                    while let Some(end) = self.line.find('\n') {
                        let line = self.line[..end].trim_end_matches('\r').to_owned();
                        self.line.drain(..end + 1);
                        if !line.is_empty() {
                            self.lines.push_back(line);
                        }
                    }
                }
                Err(_) => {
                    self.ended = true;
                    self.line.push_str(&String::from_utf8_lossy(&self.held));
                    self.held.clear();
                    if !self.line.is_empty() {
                        self.lines.push_back(std::mem::take(&mut self.line));
                    }
                }
            }
        }
    }
}
pub async fn run_stream(command: Command, options: StreamOptions) -> io::Result<TextStream> {
    if options
        .signal
        .as_ref()
        .is_some_and(|signal| *signal.borrow())
    {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Aborted"));
    }
    let mut process = spawn(command).await?;
    process.cancellation = options
        .signal
        .clone()
        .map(|signal| cancel_on(signal, process.control()));
    let output = process
        .take_output()
        .ok_or_else(|| io::Error::other("Process output already taken"))?;
    Ok(TextStream {
        process,
        output,
        options,
        held: Vec::new(),
        line: String::new(),
        lines: std::collections::VecDeque::new(),
        stderr: Vec::new(),
        stderr_truncated: false,
        ended: false,
        decoder_started: false,
    })
}
fn stdio(mode: Output) -> Stdio {
    match mode {
        Output::Pipe => Stdio::piped(),
        Output::Ignore => Stdio::null(),
        Output::Inherit => Stdio::inherit(),
    }
}
fn cancel_on(mut signal: watch::Receiver<bool>, control: Control) -> TaskHandle<()> {
    crate::exec::spawn(async move {
        while !*signal.borrow_and_update() {
            if signal.changed().await.is_err() {
                if *signal.borrow_and_update() {
                    break;
                }
                return;
            }
        }
        let _ = control.terminate(Termination::Cancelled).await;
    })
}
#[cfg(unix)]
async fn read_fd(
    mut stream: compio::net::UnixStream,
    fd: u32,
    output: async_channel::Sender<(Chunk, maitake_sync::semaphore::OwnedPermit)>,
    budget: Arc<Semaphore>,
) -> io::Result<()> {
    use compio::io::AsyncRead;
    let mut bytes = Vec::with_capacity(65536);
    loop {
        bytes.clear();
        let compio::BufResult(res, buf) = stream.read(bytes).await;
        bytes = buf;
        let count = res?;
        if count == 0 {
            return Ok(());
        }
        let permit = {
            let mut closed_fut = pin!(output.closed().fuse());
            let mut acquire_fut = pin!(budget.acquire_owned(1).fuse());
            futures_util::select_biased! {
                _ = closed_fut => return Ok(()),
                permit = acquire_fut => match permit {
                    Ok(permit) => permit,
                    Err(_) => return Ok(()),
                },
            }
        };
        if output
            .try_send((
                Chunk {
                    kind: StreamKind::Fd(fd),
                    bytes: bytes[..count].to_vec(),
                },
                permit,
            ))
            .is_err()
        {
            return Ok(());
        }
    }
}
