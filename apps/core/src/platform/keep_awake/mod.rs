mod lid;
mod manual;

use super::process::{self, Command, Input, Output, Process};
use crate::exec::TaskHandle;
use futures_channel::oneshot;
use futures_util::FutureExt;
use see::sync as watch;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use ycoding_schema::keep_awake::{LidState, State, Status};

pub fn macos_inhibitor(pid: u32) -> Command {
    let mut command = Command::new(
        "/usr/bin/caffeinate",
        [
            "-d".to_string(),
            "-i".to_string(),
            "-s".to_string(),
            "-w".to_string(),
            pid.to_string(),
        ],
    );
    command.stdin = Input::Ignore;
    command.stdout = Output::Ignore;
    command.stderr = Output::Ignore;
    command
}

struct Worker {
    sender: async_channel::Sender<Request>,
    task: TaskHandle<()>,
}
struct Inner {
    supported: bool,
    command: Arc<dyn Fn() -> Command + Send + Sync>,
    status: watch::Sender<Status>,
    worker: Mutex<Option<Worker>>,
    lid: Mutex<Option<lid::Controller>>,
    preference: Option<PathBuf>,
    reapply: Duration,
    events: async_channel::Receiver<()>,
    observe: Observe,
    closed: std::sync::atomic::AtomicBool,
}
pub const LID_GUARD_ARGUMENT: &str = lid::GUARD_ARGUMENT;

pub fn run_lid_guard(file: &std::path::Path) {
    if !lid::owns_machine(file) {
        return;
    }
    lid::guard(
        file,
        std::path::Path::new(lid::MACHINE_LOCK),
        lid::native(),
        lid::GUARD_GRACE,
    );
}

const NOT_CONFIRMED: &str = "Lid protection is on; macOS has not confirmed it yet";
const ON_BATTERY: &str = "On battery, macOS may still sleep when you close the lid.";

#[derive(Clone, Copy, Debug, Default)]
pub struct Mac {
    pub record: u64,
    pub causes_sleep: Option<bool>,
    pub on_battery: bool,
}

pub type Observe = Arc<dyn Fn() -> Mac + Send + Sync>;

#[derive(Clone)]
pub struct Service(Arc<Inner>);
enum Request {
    Update(Change, oneshot::Sender<Status>),
    Close(oneshot::Sender<Status>),
}
enum Change {
    Manual(bool),
    Hold(String),
    Release(String),
    Recover,
}

impl Default for Service {
    fn default() -> Self {
        Self::new()
    }
}
impl Service {
    pub fn new() -> Self {
        Self::with_command(
            cfg!(target_os = "macos"),
            Arc::new(|| macos_inhibitor(std::process::id())),
        )
    }
    pub async fn open(file: PathBuf) -> Self {
        let supported = cfg!(target_os = "macos");
        let service = Self::make(
            supported,
            Arc::new(|| macos_inhibitor(std::process::id())),
            if supported && lid::owns_machine(&file) {
                lid::Controller::new(file.clone(), lid::native())
                    .guarded_by(lid::spawn_guard())
                    .sharing(PathBuf::from(lid::MACHINE_LOCK))
            } else {
                lid::Controller::unsupported()
            },
            supported.then(|| file.with_file_name(manual::FILE)),
            Duration::from_secs(1),
            lid::events(),
        )
        .observing(Arc::new(lid::observe));
        service.recover().await;
        service
    }
    pub fn with_command(supported: bool, command: Arc<dyn Fn() -> Command + Send + Sync>) -> Self {
        Self::make(
            supported,
            command,
            lid::Controller::unsupported(),
            None,
            Duration::from_secs(30),
            async_channel::bounded(1).1,
        )
    }
    pub fn with_lid(
        supported: bool,
        command: Arc<dyn Fn() -> Command + Send + Sync>,
        file: PathBuf,
        native: Box<dyn FnMut(bool) -> LidState + Send>,
        reapply: Duration,
    ) -> Self {
        Self::with_events(
            supported,
            command,
            file,
            native,
            reapply,
            async_channel::bounded(1).1,
        )
    }
    pub fn with_events(
        supported: bool,
        command: Arc<dyn Fn() -> Command + Send + Sync>,
        file: PathBuf,
        native: Box<dyn FnMut(bool) -> LidState + Send>,
        reapply: Duration,
        events: async_channel::Receiver<()>,
    ) -> Self {
        let preference = supported.then(|| file.with_file_name(manual::FILE));
        Self::make(
            supported,
            command,
            if supported {
                lid::Controller::new(file, native)
            } else {
                lid::Controller::unsupported()
            },
            preference,
            reapply,
            events,
        )
    }
    fn make(
        supported: bool,
        command: Arc<dyn Fn() -> Command + Send + Sync>,
        lid: lid::Controller,
        preference: Option<PathBuf>,
        reapply: Duration,
        events: async_channel::Receiver<()>,
    ) -> Self {
        let mut status = initial(supported);
        status.lid = Some(if supported {
            lid.state
        } else {
            LidState::Unsupported
        });
        Self(Arc::new(Inner {
            supported,
            command,
            status: watch::channel(status).0,
            worker: Mutex::new(None),
            lid: Mutex::new(Some(lid)),
            preference,
            reapply,
            events,
            observe: Arc::new(Mac::default),
            closed: std::sync::atomic::AtomicBool::new(false),
        }))
    }
    pub fn observing(mut self, observe: Observe) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.0) {
            inner.observe = observe;
        }
        self
    }
    pub fn get(&self) -> Status {
        let status = self.0.status.borrow().clone();
        self.with_power(status)
    }
    fn with_power(&self, mut status: Status) -> Status {
        if !self.0.supported || !(self.0.observe)().on_battery {
            return status;
        }
        let message = match status.message.as_ref().and_then(|message| message.as_str()) {
            Some(text) => format!(
                "{}{} {ON_BATTERY}",
                text,
                if text.ends_with('.') { "" } else { "." }
            ),
            None => ON_BATTERY.to_owned(),
        };
        if message.len() <= ycoding_schema::keep_awake::MAX_MESSAGE_LENGTH {
            status.message = Some(message.into());
        }
        status
    }
    pub async fn set(&self, enabled: bool) -> Status {
        self.update(Change::Manual(enabled)).await
    }
    pub async fn hold(&self, root: &str) -> Status {
        self.update(Change::Hold(root.to_owned())).await
    }
    pub async fn release(&self, root: &str) -> Status {
        self.update(Change::Release(root.to_owned())).await
    }
    pub async fn recover(&self) -> Status {
        self.update(Change::Recover).await
    }
    async fn update(&self, change: Change) -> Status {
        let sender = {
            let mut worker = self.0.worker.lock().unwrap_or_else(PoisonError::into_inner);
            if self.0.closed.load(std::sync::atomic::Ordering::Acquire) {
                return self.get();
            }
            worker
                .get_or_insert_with(|| {
                    let (sender, receiver) = async_channel::bounded(8);
                    Worker {
                        sender,
                        task: crate::exec::spawn(run(
                            receiver,
                            self.0.status.clone(),
                            self.0.command.clone(),
                            self.0.supported,
                            self.0
                                .lid
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .take()
                                .expect("keep-awake worker owns lid controller"),
                            self.0.preference.clone(),
                            self.0.reapply,
                            self.0.events.clone(),
                            self.0.observe.clone(),
                        )),
                    }
                })
                .sender
                .clone()
        };
        let (reply, receive) = oneshot::channel();
        if sender.send(Request::Update(change, reply)).await.is_err() {
            return self.get();
        }
        match receive.await {
            Ok(status) => self.with_power(status),
            Err(_) => self.get(),
        }
    }
    pub async fn close(&self) {
        let worker = {
            let mut worker = self.0.worker.lock().unwrap_or_else(PoisonError::into_inner);
            self.0
                .closed
                .store(true, std::sync::atomic::Ordering::Release);
            worker.take()
        };
        if let Some(Worker { sender, task }) = worker {
            let (done, finished) = oneshot::channel();
            crate::exec::spawn(async move {
                let (reply, receive) = oneshot::channel();
                let _ = sender.send(Request::Close(reply)).await;
                let _ = receive.await;
                let _ = task.await;
                let _ = done.send(());
            })
            .detach();
            let _ = finished.await;
        }
    }
}

fn initial(supported: bool) -> Status {
    inhibitor_status(if supported {
        State::Off
    } else {
        State::Unsupported
    })
}
fn inhibitor_status(state: State) -> Status {
    let supported = state != State::Unsupported;
    Status {
        state,
        message: (!supported).then(|| "Keep machine awake is available on macOS only.".into()),
        manual: None,
        lid: Some(if supported {
            LidState::Off
        } else {
            LidState::Unsupported
        }),
        defer_hold: Some(false),
        system: None,
        display: Some(state),
        activity: None,
    }
}
fn error(message: impl Into<ycoding_schema::LosslessString>) -> Status {
    Status {
        message: Some(message.into()),
        ..inhibitor_status(State::Error)
    }
}
fn exited(exit: std::io::Result<process::Exit>) -> Status {
    error(match exit.ok().and_then(|exit| exit.code) {
        Some(code) => format!("The sleep inhibitor stopped unexpectedly (exit code {code})."),
        None => "The sleep inhibitor stopped unexpectedly (terminated by a signal).".to_string(),
    })
}
async fn stop(active: &mut Option<Process>) -> Status {
    if let Some(mut process) = active.take()
        && process.kill(process::KillOptions::default()).await.is_err()
    {
        return error("The sleep inhibitor could not be stopped.");
    }
    initial(true)
}
#[allow(clippy::too_many_arguments)]
async fn run(
    requests: async_channel::Receiver<Request>,
    status: watch::Sender<Status>,
    command: Arc<dyn Fn() -> Command + Send + Sync>,
    supported: bool,
    mut lid: lid::Controller,
    preference: Option<PathBuf>,
    reapply: Duration,
    events: async_channel::Receiver<()>,
    observe: Observe,
) {
    let requests = crate::exec::Drained::new(requests);
    let armed_at = Mutex::new(None);
    let mut active: Option<Process> = None;
    let mut manual = false;
    let mut preference_error = None;
    let mut holds = BTreeSet::new();
    let mut base = initial(supported);
    let mut interval = crate::exec::interval_at(Instant::now() + reapply, reapply);
    interval.set_missed_tick_behavior(crate::exec::MissedTickBehavior::Delay);
    let publish = |base: &Status, manual, holds: &BTreeSet<String>, lid, error: Option<&str>| {
        let (lid, unconfirmed) = confirm(
            lid,
            observe(),
            &mut armed_at.lock().unwrap_or_else(PoisonError::into_inner),
        );
        publish(
            &status,
            base,
            (preference.is_some() || !holds.is_empty()).then_some(manual),
            !holds.is_empty(),
            (lid, unconfirmed),
            error,
        );
    };
    loop {
        let request = if let Some(process) = active.as_mut() {
            enum LoopEvent {
                Request(Result<Request, async_channel::RecvError>),
                Exit(std::io::Result<process::Exit>),
                Tick,
                Changed,
            }
            let event = {
                let mut req = pin!(requests.recv().fuse());
                let mut wait = pin!(process.wait().fuse());
                let mut tick = pin!(interval.tick().fuse());
                let mut changed = pin!(
                    async {
                        if events.recv().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                    .fuse()
                );
                futures_util::select! {
                    request = req => LoopEvent::Request(request),
                    exit = wait => LoopEvent::Exit(exit),
                    _ = tick => LoopEvent::Tick,
                    _ = changed => LoopEvent::Changed,
                }
            };
            match event {
                LoopEvent::Request(request) => request,
                LoopEvent::Exit(exit) => {
                    active = None;
                    base = exited(exit);
                    lid.apply(false);
                    publish(&base, manual, &holds, lid.state, preference_error);
                    continue;
                }
                LoopEvent::Tick | LoopEvent::Changed => {
                    lid.apply(true);
                    publish(&base, manual, &holds, lid.state, preference_error);
                    continue;
                }
            }
        } else {
            requests.recv().await
        };
        let Ok(request) = request else {
            stop(&mut active).await;
            lid.close();
            return;
        };
        let (change, mut reply) = match request {
            Request::Close(reply) => {
                base = if supported {
                    stop(&mut active).await
                } else {
                    initial(false)
                };
                lid.close();
                holds.clear();
                publish(&base, manual, &holds, lid.state, None);
                let _ = reply.send(status.borrow().clone());
                return;
            }
            Request::Update(change, reply) => (change, reply),
        };
        let cancelable = matches!(change, Change::Manual(_));
        let manual_enable = matches!(change, Change::Manual(true));
        if cancelable && reply.is_canceled() {
            continue;
        }
        let recovering = matches!(change, Change::Recover);
        let requested = match change {
            Change::Manual(enabled) => supported.then_some(enabled),
            Change::Hold(root) => {
                holds.insert(root);
                None
            }
            Change::Release(root) => {
                holds.remove(&root);
                None
            }
            Change::Recover => {
                if active.is_none() && supported {
                    lid.recover();
                }
                if let Some(path) = &preference {
                    match manual::read(path) {
                        Ok(saved) => {
                            manual = saved;
                            preference_error = None;
                        }
                        Err(_) => {
                            preference_error =
                                Some("The manual keep-awake setting could not be read.")
                        }
                    }
                }
                None
            }
        };
        let enabled = requested.unwrap_or(manual) || !holds.is_empty();
        let mut staged = None;
        let start = if supported && enabled && active.is_none() {
            let spawned = if cancelable {
                let mut cancel = reply.cancellation().fuse();
                let mut spawn = pin!(process::spawn(command()).fuse());
                futures_util::select_biased! {
                    _ = cancel => continue,
                    spawned = spawn => spawned,
                }
            } else {
                process::spawn(command()).await
            };
            Some(match spawned {
                Ok(mut child) => {
                    let next = if manual_enable {
                        enum StartOutcome {
                            Cancelled,
                            Exited(std::io::Result<process::Exit>),
                            Ready,
                        }
                        let outcome = {
                            let mut cancel = reply.cancellation().fuse();
                            let mut wait = pin!(child.wait().fuse());
                            let mut delay =
                                pin!(crate::exec::sleep(Duration::from_millis(300)).fuse());
                            futures_util::select_biased! {
                                _ = cancel => StartOutcome::Cancelled,
                                exit = wait => StartOutcome::Exited(exit),
                                _ = delay => StartOutcome::Ready,
                            }
                        };
                        match outcome {
                            StartOutcome::Cancelled => {
                                let _ = child.kill(process::KillOptions::default()).await;
                                continue;
                            }
                            StartOutcome::Exited(exit) => exited(exit),
                            StartOutcome::Ready => inhibitor_status(State::On),
                        }
                    } else if !child.is_running() {
                        exited(child.wait().await)
                    } else {
                        inhibitor_status(State::On)
                    };
                    if next.state == State::On {
                        staged = Some(child);
                    }
                    next
                }
                Err(_) => error("The sleep inhibitor could not be started."),
            })
        } else {
            None
        };
        if let Some(requested) = requested {
            if preference
                .as_deref()
                .is_some_and(|path| manual::write(path, requested).is_err())
            {
                if staged.is_some() {
                    base = stop(&mut staged).await;
                }
                preference_error = Some("The manual keep-awake setting could not be saved.");
                publish(&base, manual, &holds, lid.state, preference_error);
                let _ = reply.send(status.borrow().clone());
                continue;
            }
            manual = requested;
            preference_error = None;
        }
        if supported {
            if !enabled {
                let was_active = active.is_some();
                base = stop(&mut active).await;
                if !recovering || was_active {
                    lid.apply(false);
                }
            } else {
                if let Some(next) = start {
                    active = staged;
                    base = next;
                }
                if active.is_some() && lid.state != LidState::On {
                    lid.apply(true);
                }
            }
        }
        publish(&base, manual, &holds, lid.state, preference_error);
        let _ = reply.send(status.borrow().clone());
    }
}

fn confirm(lid: LidState, mac: Mac, armed_at: &mut Option<u64>) -> (LidState, bool) {
    if lid != LidState::On {
        *armed_at = None;
        return (lid, false);
    }
    let since = *armed_at.get_or_insert(mac.record);
    match mac.causes_sleep {
        None => (lid, false),
        Some(_) if mac.record == since => (lid, true),
        Some(true) => (LidState::Error, false),
        Some(false) => (lid, false),
    }
}

fn publish(
    status: &watch::Sender<Status>,
    base: &Status,
    manual: Option<bool>,
    deferred: bool,
    (lid, unconfirmed): (LidState, bool),
    preference_error: Option<&str>,
) {
    let mut next = base.clone();
    next.manual = manual;
    next.defer_hold = Some(deferred);
    next.lid = Some(lid);
    if let Some(message) = preference_error {
        next.state = State::Error;
        next.message = Some(message.into());
    }
    if next.message.is_none() {
        next.message = match lid {
            LidState::Held => Some("Lid control is held by another YCoding process.".into()),
            LidState::Error if next.state == State::On => Some(
                "macOS does not confirm lid-closed keep-awake; closing the lid may sleep this machine."
                    .into(),
            ),
            LidState::Error => Some(
                "Normal lid sleep could not be restored; check this machine's power state.".into(),
            ),
            LidState::On if unconfirmed && next.state == State::On => Some(NOT_CONFIRMED.into()),
            _ => None,
        };
    }
    let _ = status.send_replace(next);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn sleep_command() -> Command {
        let mut command = Command::new("/bin/sleep", ["3600"]);
        command.stdin = Input::Ignore;
        command.stdout = Output::Ignore;
        command.stderr = Output::Ignore;
        command
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn a_service_with_a_private_state_folder_never_takes_the_machine_flag() {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-keep-awake-private-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let service = Service::open(directory.join("keep-awake-lid.json")).await;
        assert_eq!(service.get().lid, Some(LidState::Unsupported));
        service.close().await;
    }

    #[compio::test]
    async fn hold_and_recover_start_without_sleeping_and_report_unexpected_exit() {
        let service = Service::with_command(true, Arc::new(sleep_command));
        let started = Instant::now();
        let held = service.hold("ses_fast").await;
        assert_eq!(held.state, State::On);
        assert!(started.elapsed() < Duration::from_millis(200));
        service.close().await;

        let directory = std::env::temp_dir().join(format!(
            "ycoding-keep-awake-fast-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let lid_file = directory.join("lid.json");
        std::fs::write(directory.join(manual::FILE), "true").unwrap();

        let recovered_service = Service::with_lid(
            true,
            Arc::new(|| {
                let mut command = Command::new("/bin/sh", ["-c", "sleep 0.05; exit 3"]);
                command.stdin = Input::Ignore;
                command.stdout = Output::Ignore;
                command.stderr = Output::Ignore;
                command
            }),
            lid_file,
            Box::new(|enabled| if enabled { LidState::On } else { LidState::Off }),
            Duration::from_secs(30),
        );
        let recover_started = Instant::now();
        let recovered = recovered_service.recover().await;
        assert_eq!(recovered.state, State::On);
        assert!(recover_started.elapsed() < Duration::from_millis(200));

        crate::exec::timeout(Duration::from_secs(5), async {
            while recovered_service.get().state != State::Error {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let failed = recovered_service.get();
        assert_eq!(failed.state, State::Error);
        assert_eq!(failed.lid, Some(LidState::Off));
        assert_eq!(
            failed.message.unwrap().as_str(),
            Some("The sleep inhibitor stopped unexpectedly (exit code 3).")
        );
        recovered_service.close().await;
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[compio::test]
    async fn a_power_event_sets_the_lid_flag_again_at_once() {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-keep-awake-event-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let armed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls = armed.clone();
        let (changed, events) = async_channel::bounded(1);
        let service = Service::with_events(
            true,
            Arc::new(sleep_command),
            directory.join("lid.json"),
            Box::new(move |enabled| {
                if !enabled {
                    LidState::Off
                } else if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    LidState::On
                } else {
                    LidState::Error
                }
            }),
            Duration::from_secs(3600),
            events,
        );
        assert_eq!(service.hold("ses_event").await.lid, Some(LidState::On));
        assert_eq!(armed.load(std::sync::atomic::Ordering::SeqCst), 1);
        changed.send(()).await.unwrap();
        crate::exec::timeout(Duration::from_secs(5), async {
            while service.get().lid != Some(LidState::Error) {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        service.close().await;
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn the_inhibitor_also_holds_system_sleep_on_external_power() {
        let command = macos_inhibitor(7);
        assert_eq!(command.args, ["-d", "-i", "-s", "-w", "7"]);
    }

    #[compio::test]
    async fn an_old_record_is_unconfirmed_and_a_fresh_one_can_contradict() {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-keep-awake-record-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let record = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let battery = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (changed, events) = async_channel::bounded(1);
        let service = Service::with_events(
            true,
            Arc::new(sleep_command),
            directory.join("lid.json"),
            Box::new(|enabled| if enabled { LidState::On } else { LidState::Off }),
            Duration::from_secs(3600),
            events,
        )
        .observing({
            let record = record.clone();
            let battery = battery.clone();
            Arc::new(move || Mac {
                record: record.load(std::sync::atomic::Ordering::SeqCst),
                causes_sleep: Some(true),
                on_battery: battery.load(std::sync::atomic::Ordering::SeqCst),
            })
        });
        let held = service.hold("ses_record").await;
        assert_eq!(held.lid, Some(LidState::On));
        assert_eq!(held.message.unwrap().as_str(), Some(NOT_CONFIRMED));
        battery.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(
            service
                .get()
                .message
                .unwrap()
                .as_str()
                .unwrap()
                .ends_with(ON_BATTERY)
        );
        battery.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(service.get().message.unwrap().as_str(), Some(NOT_CONFIRMED));
        record.store(1, std::sync::atomic::Ordering::SeqCst);
        changed.send(()).await.unwrap();
        crate::exec::timeout(Duration::from_secs(5), async {
            while service.get().lid != Some(LidState::Error) {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        service.close().await;
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[compio::test]
    async fn an_update_queued_behind_close_is_answered() {
        let (sender, requests) = async_channel::bounded(2);
        let (closing, closed) = oneshot::channel();
        let (late, answered) = oneshot::channel();
        for request in [
            Request::Close(closing),
            Request::Update(Change::Hold("ses_late".into()), late),
        ] {
            sender.try_send(request).ok().unwrap();
        }
        run(
            requests,
            watch::channel(initial(false)).0,
            Arc::new(sleep_command),
            false,
            lid::Controller::unsupported(),
            None,
            Duration::from_secs(30),
            async_channel::bounded(1).1,
            Arc::new(Mac::default),
        )
        .await;
        closed.await.unwrap();
        let answered = crate::exec::timeout(Duration::from_secs(5), answered)
            .await
            .expect("an update queued behind close waited forever");
        assert!(answered.is_err());
    }
}
