mod child_output {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/child_output/mod.rs"
    ));
}

use super::{
    Config, DirectorySetup, Entry, FileCallback, IgnoreMatcher, Input, Kind, QUEUE_CAPACITY,
    Service, Subscribers, Subscription, UpdateKind, WatchSender, WatcherOwner, setup_directory,
    spawn_directory_watcher, start,
};
use notify::{Event, EventKind, PollWatcher, RecursiveMode, Watcher, event::Flag};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(5);
const START: Duration = Duration::from_millis(25);

struct Tree(PathBuf);

impl Tree {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("ycoding-watch-{label}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn directory(path: &Path) -> Input {
    Input {
        path: path.to_owned(),
        kind: Kind::Directory,
        ignore: vec!["ignored".into(), "build".into()],
    }
}

pub(super) fn polling(service: &Service, input: Input) -> Subscription {
    service
        .subscribe_with(input, |input| {
            start(
                input,
                WAIT,
                |_, _| Err(io::ErrorKind::PermissionDenied.into()),
                super::polling::initialize,
            )
        })
        .unwrap()
}

fn expect_change(subscription: &mut Subscription, target: &Path, kind: UpdateKind) {
    compio::runtime::Runtime::new().unwrap().block_on(async {
        crate::exec::timeout(WAIT, async {
            loop {
                let update = subscription.recv().await.unwrap();
                if update.path == target && update.kind == kind {
                    break;
                }
                assert!(
                    !matches!(
                        update.path.file_name().and_then(|name| name.to_str()),
                        Some("hidden" | "ignored" | "build" | "protected")
                    ),
                    "unexpected ignored event: {update:?}"
                );
            }
        })
        .await
        .unwrap();
    });
}

#[test]
fn permanent_stalls_bound_native_workers_and_handles_across_retries() {
    const CHILD: &str = "YCODING_TEST_WATCH_STALL_ROOT";
    let Some(root) = std::env::var_os(CHILD) else {
        let tree = Tree::new("stalled");
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
            .env(CHILD, &tree.0)
            .output()
            .unwrap();
        let diagnostics = String::from_utf8_lossy(&output.stderr);
        eprint!("{diagnostics}");
        assert!(
            output.status.success(),
            "stall fixture exited {}",
            output.status
        );
        assert!(diagnostics.contains("stalled native ownership checked"));
        return;
    };
    let (finished, watchdog) = mpsc::channel::<()>();
    let _watchdog = thread::spawn(move || {
        if watchdog.recv_timeout(Duration::from_secs(20)) == Err(mpsc::RecvTimeoutError::Timeout) {
            std::process::exit(124);
        }
    });
    let root = PathBuf::from(root);
    let marker = root.join("handle");
    fs::File::create_new(&marker).unwrap();
    let service = Service::new(true);
    let retained = Arc::new(());
    let (started, entered) = mpsc::channel();
    let mut sibling = service.subscribe(directory(&root)).unwrap();
    #[cfg(target_os = "macos")]
    sample_process("before_stalls");
    let mut held = Vec::new();
    for index in 0_usize..32 {
        let mut input = directory(&root.join(format!("stalled-{}", index.saturating_sub(7))));
        if index % 2 == 1 {
            input.path = input.path.join("alias/..");
            input.ignore = vec!["build".into(), "ignored".into(), "build".into()];
        }
        let subscription = service
            .subscribe_with(input, |input| {
                let identity = input.clone();
                let held = retained.clone();
                let file = fs::File::open(&marker)?;
                let started = started.clone();
                start(
                    input,
                    START,
                    move |_, _| {
                        let _resources = (held, file);
                        started.send(identity).unwrap();
                        loop {
                            thread::park();
                        }
                    },
                    |_, _| Ok(()),
                )?;
                Ok(Arc::new(Entry::new(Default::default(), None)))
            })
            .unwrap();
        if index == 0 {
            assert_eq!(
                entered.recv_timeout(WAIT).unwrap().path,
                root.join("stalled-0")
            );
        }
        if index >= 8 {
            held.push(subscription);
        }
    }
    #[cfg(target_os = "macos")]
    sample_process("stalled");
    let visible = root.join("visible");
    fs::write(&visible, b"visible").unwrap();
    expect_change(&mut sibling, &visible, UpdateKind::Create);
    let independent = root.join("independent");
    fs::create_dir(&independent).unwrap();
    let mut late = service.subscribe(directory(&independent)).unwrap();
    let file = independent.join("visible");
    fs::write(&file, b"late").unwrap();
    expect_change(&mut late, &file, UpdateKind::Create);
    drop((held, sibling, late));
    assert_eq!(service.active_count().unwrap(), 0);
    let starts = entered.try_iter().collect::<Vec<_>>();
    let repeated = 1 + starts
        .iter()
        .filter(|id| id.path == root.join("stalled-0"))
        .count();
    let outstanding = Arc::strong_count(&retained) - 1;
    eprintln!(
        "stalled native ownership checked: repeated={repeated} started={} retained={outstanding}",
        starts.len() + 1
    );
    assert!(
        (1..=4).contains(&outstanding),
        "retained {outstanding} native jobs and open files"
    );
    assert_eq!(
        repeated, 1,
        "compatible retries restarted a stalled native operation"
    );
    assert_eq!(
        starts.len() + 1,
        outstanding,
        "startup work queued behind a permanent stall"
    );
    drop(finished);
}

#[test]
fn active_count_does_not_wait_for_an_unrelated_startup() {
    let tree = Tree::new("count");
    let service = Arc::new(Service::new(true));
    let live = service.subscribe(directory(&tree.0)).unwrap();
    let (entered, started) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let opening = service.clone();
    let input = directory(&tree.0.join("other"));
    let worker = thread::spawn(move || {
        opening.subscribe_with(input, |_| {
            entered.send(()).unwrap();
            gate.recv_timeout(WAIT).unwrap();
            Err(io::ErrorKind::NotFound.into())
        })
    });
    started.recv_timeout(WAIT).unwrap();
    let (count, result) = mpsc::channel();
    let reader = service.clone();
    let query = thread::spawn(move || count.send(reader.active_count().unwrap()).unwrap());
    let before_release = result.recv_timeout(Duration::from_secs(1));
    release.send(()).unwrap();
    assert!(
        worker
            .join()
            .unwrap()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    );
    query.join().unwrap();
    drop(live);
    assert_eq!(service.active_count().unwrap(), 0);
    assert_eq!(before_release, Ok(1));
}

#[test]
fn compatible_active_watches_share_but_ignore_sets_stay_independent() {
    let tree = Tree::new("compatible");
    let service = Service::new(true);
    let input = directory(&tree.0);
    let mut first = polling(&service, input.clone());
    let mut alias = directory(&tree.0.join("alias/.."));
    alias.ignore = vec!["build".into(), "ignored".into(), "ignored".into()];
    let mut second = service
        .subscribe_with(alias, |_| panic!("duplicate watch"))
        .unwrap();
    let mut distinct = input.clone();
    distinct.ignore.clear();
    let mut independent = polling(&service, distinct);
    assert_eq!(service.active_count().unwrap(), 2);
    let hidden = tree.0.join("ignored");
    fs::create_dir(&hidden).unwrap();
    let visible = tree.0.join("visible");
    fs::write(&visible, b"one").unwrap();
    expect_change(&mut independent, &hidden, UpdateKind::Create);
    expect_change(&mut first, &visible, UpdateKind::Create);
    expect_change(&mut second, &visible, UpdateKind::Create);
    drop((first, independent));
    assert_eq!(service.active_count().unwrap(), 1);
    fs::remove_file(&visible).unwrap();
    expect_change(&mut second, &visible, UpdateKind::Delete);
    drop(second);
    assert_eq!(service.active_count().unwrap(), 0);
}

#[test]
fn late_success_and_error_retire_once_without_displacing_fallback() {
    struct Resource(&'static str, mpsc::Sender<&'static str>);
    impl Drop for Resource {
        fn drop(&mut self) {
            let _ = self.1.send(self.0);
        }
    }
    for success in [true, false] {
        let (dropped, releases) = mpsc::channel();
        let (resume, stalled) = mpsc::channel();
        let (entered, started) = mpsc::channel();
        let native = Resource("native", dropped.clone());
        let released = dropped.clone();
        let fallback = start(
            &directory(Path::new(if success { "success" } else { "error" })),
            START,
            move |_, _| {
                entered.send(()).unwrap();
                stalled.recv_timeout(WAIT).unwrap();
                if success {
                    Ok(native)
                } else {
                    Err(io::ErrorKind::PermissionDenied.into())
                }
            },
            move |_, _| Ok(Resource("fallback", released)),
        )
        .unwrap();
        started.recv_timeout(WAIT).unwrap();
        assert_eq!(fallback.0, "fallback");
        assert_eq!(releases.try_recv(), Err(mpsc::TryRecvError::Empty));
        resume.send(()).unwrap();
        assert_eq!(releases.recv_timeout(WAIT).unwrap(), "native");
        assert_eq!(releases.try_recv(), Err(mpsc::TryRecvError::Empty));
        drop(fallback);
        assert_eq!(releases.recv_timeout(WAIT).unwrap(), "fallback");
        drop(dropped);
        assert_eq!(
            releases.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }
}

#[test]
fn stalled_fallback_does_not_trap_the_subscriber() {
    let (release, gate) = mpsc::channel();
    let (entered, started) = mpsc::channel();
    let (done, result) = mpsc::channel();
    let caller = thread::spawn(move || {
        let outcome = start(
            &directory(Path::new("fallback-timeout")),
            START,
            |_, _| Err(io::ErrorKind::PermissionDenied.into()),
            move |_, _| {
                entered.send(()).unwrap();
                gate.recv_timeout(WAIT).unwrap();
                Ok(())
            },
        );
        done.send(outcome.map_err(|error| error.kind())).unwrap();
    });
    started.recv_timeout(WAIT).unwrap();
    let before_release = result.recv_timeout(Duration::from_secs(1));
    release.send(()).unwrap();
    caller.join().unwrap();
    assert_eq!(before_release, Ok(Err(io::ErrorKind::TimedOut)));
}

#[test]
fn stalled_fallback_retries_are_bounded_and_release_all_permits() {
    const CHILD: &str = "YCODING_TEST_WATCH_FALLBACK_STALL";
    if std::env::var_os(CHILD).is_none() {
        let status = child_output::status(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
                .env(CHILD, "1"),
            None,
        )
        .unwrap();
        assert!(status.success(), "fallback fixture exited {status}");
        return;
    }
    let tree = Tree::new("fallback-stalls");
    let service = Service::new(true);
    let (entered, started) = mpsc::channel();
    let (retired, done) = mpsc::channel();
    let mut release = Vec::new();
    let mut errors = Vec::new();
    for i in 0_usize..16 {
        let mut input = directory(&tree.0.join(i.saturating_sub(3).to_string()));
        if i % 2 == 0 {
            input.path.push("alias/..");
            input.ignore.reverse();
        }
        let result = service.subscribe_with(input, |input| {
            let path = input.path.clone();
            let entered = entered.clone();
            let retired = retired.clone();
            let (resume, gate) = mpsc::channel::<()>();
            release.push(resume);
            start(
                input,
                START,
                |_, _| Err(io::ErrorKind::PermissionDenied.into()),
                move |_, _| {
                    entered.send(path.clone()).unwrap();
                    let _ = gate.recv_timeout(WAIT);
                    retired.send(path).unwrap();
                    Err(io::ErrorKind::Interrupted.into())
                },
            )
        });
        errors.push(result.err().unwrap().kind());
    }
    let opened = started.try_iter().collect::<Vec<_>>();
    let mut sibling = service.subscribe(directory(&tree.0)).unwrap();
    let visible = tree.0.join("visible");
    fs::write(&visible, b"visible").unwrap();
    expect_change(&mut sibling, &visible, UpdateKind::Create);
    drop(sibling);
    drop(release);
    drop(retired);
    let mut closed = Vec::new();
    while let Ok(path) = done.recv_timeout(WAIT) {
        closed.push(path);
    }
    assert!((1..=4).contains(&opened.len()), "{opened:?}");
    assert_eq!(opened.iter().filter(|p| **p == tree.0.join("0")).count(), 1);
    assert_eq!(closed.len(), opened.len());
    assert_eq!(errors[0], io::ErrorKind::TimedOut);
    assert!(
        errors
            .iter()
            .all(|kind| matches!(kind, io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock))
    );
    let resumed = polling(&service, directory(&tree.0));
    drop(resumed);
    assert_eq!(service.active_count().unwrap(), 0);
}

#[test]
fn fallback_observes_only_the_exact_file_including_replacement_and_removal() {
    let tree = Tree::new("file-poll");
    let path = tree.0.join("settings");
    let service = Service::new(true);
    let mut subscription = polling(
        &service,
        Input {
            path: path.clone(),
            kind: Kind::File,
            ignore: vec![],
        },
    );
    let sibling = tree.0.join("sibling");
    fs::write(&sibling, b"sibling").unwrap();
    fs::write(&path, b"created").unwrap();
    expect_change(&mut subscription, &path, UpdateKind::Update);
    fs::rename(sibling, &path).unwrap();
    expect_change(&mut subscription, &path, UpdateKind::Update);
    fs::remove_file(&path).unwrap();
    expect_change(&mut subscription, &path, UpdateKind::Update);
    assert!(subscription.receiver.is_empty());
}

#[test]
fn timed_out_initialization_signals_cancellation_and_releases_identity() {
    let tree = Tree::new("cooperative");
    let input = directory(&tree.0);
    let (done, cancelled) = mpsc::channel();
    let result = start(
        &input,
        START,
        move |_, stop| {
            let reason = stop.recv_timeout(WAIT);
            done.send(reason).unwrap();
            Ok(1)
        },
        |_, _| Ok(2),
    );
    assert_eq!(result.unwrap(), 2);
    assert_eq!(
        cancelled.recv_timeout(WAIT).unwrap(),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    assert_eq!(
        cancelled.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    let deadline = Instant::now() + WAIT;
    while super::startup::running(&input) {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    assert_eq!(
        start(
            &input,
            WAIT,
            |_, _| Ok(3),
            |_, _| panic!("unexpected fallback")
        )
        .unwrap(),
        3
    );
}

struct Backend {
    gate: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    calls: usize,
    retired: mpsc::Sender<usize>,
}

impl Backend {
    fn block(&mut self) {
        if let Some((entered, release)) = self.gate.take() {
            let _ = entered.send(());
            let _ = release.recv_timeout(WAIT);
        }
    }
}

impl Watcher for Backend {
    fn new<F: notify::EventHandler>(_: F, _: Config) -> notify::Result<Self> {
        unreachable!()
    }

    fn watch(&mut self, _: &Path, _: RecursiveMode) -> notify::Result<()> {
        self.calls += 1;
        self.block();
        Ok(())
    }

    fn unwatch(&mut self, _: &Path) -> notify::Result<()> {
        Ok(())
    }

    fn kind() -> notify::WatcherKind {
        notify::WatcherKind::NullWatcher
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.block();
        let _ = self.retired.send(self.calls);
    }
}

fn check_retirement(kind: Kind) {
    let tree = Tree::new(if kind == Kind::File {
        "file-drop"
    } else {
        "subtree-drop"
    });
    let mut input = directory(&tree.0);
    input.kind = kind;
    let (entered, started) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    let (retired, calls) = mpsc::channel();
    let backend = Box::new(Backend {
        gate: Some((entered, release)),
        calls: 0,
        retired,
    });
    let (mut sender, events) = WatchSender::channel();
    let service = Service::new(true);
    let subscription = service
        .subscribe_with(input, |input| {
            let subscribers = Arc::new(Mutex::new(Subscribers::default()));
            let owner = match kind {
                Kind::File => WatcherOwner::file(backend)?,
                Kind::Directory => {
                    let setup = DirectorySetup {
                        watcher: backend,
                        events,
                        known: Default::default(),
                        watched: Default::default(),
                        recursive: false,
                        matcher: IgnoreMatcher::compile(&input.ignore)?,
                        inventory_pending: false,
                        registered_at: None,
                    };
                    spawn_directory_watcher(input, subscribers.clone(), setup)?
                }
            };
            Ok(Arc::new(Entry::new(subscribers, Some(owner))))
        })
        .unwrap();
    if kind == Kind::Directory {
        let moved = tree.0.join("moved");
        for i in 0..128 {
            fs::create_dir_all(moved.join(i.to_string())).unwrap();
        }
        sender
            .send(Ok(Event::new(EventKind::Create(
                notify::event::CreateKind::Folder,
            ))
            .add_path(moved)))
            .unwrap();
        started.recv_timeout(WAIT).unwrap();
    }
    let (done, returned) = mpsc::channel();
    let caller = thread::spawn(move || {
        drop(subscription);
        done.send(()).unwrap();
    });
    if kind == Kind::File {
        started.recv_timeout(WAIT).unwrap();
    }
    let before_release = returned.recv_timeout(Duration::from_secs(1));
    resume.send(()).unwrap();
    caller.join().unwrap();
    let registrations = calls.recv_timeout(WAIT).unwrap();
    assert_eq!(
        calls.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    assert_eq!(service.active_count().unwrap(), 0);
    assert_eq!(
        before_release,
        Ok(()),
        "last drop waited on {kind:?}; registrations={registrations}"
    );
    assert_eq!(registrations, usize::from(kind == Kind::Directory));
}

#[test]
fn shutdown_during_subtree_registration_stops_before_the_next_directory() {
    check_retirement(Kind::Directory);
}

#[test]
fn final_file_drop_does_not_join_a_blocked_native_backend() {
    check_retirement(Kind::File);
}

#[test]
fn pathless_rescan_terminates_file_subscription_after_the_prefix() {
    let tree = Tree::new("file-rescan");
    let target = tree.0.join("visible");
    let rescan = Event::new(EventKind::Other).set_flag(Flag::Rescan);
    let prefix = Event::default().add_path(target.clone());
    let subscribers = Arc::new(Mutex::new(Subscribers::default()));
    let receiver = subscribers.lock().unwrap().subscribe();
    let callback = FileCallback {
        subscribers,
        target: target.clone(),
    };
    callback.receive(Ok(prefix));
    callback.receive(Ok(rescan));
    assert_eq!(receiver.try_recv().unwrap().unwrap().path, target);
    assert!(
        matches!(receiver.try_recv(), Ok(Err(error)) if error.to_string().contains("rescan")),
        "file backend ignored a rescan"
    );
    assert!(receiver.is_closed());
}

#[test]
fn pathless_rescan_terminates_directory_subscription_after_the_prefix() {
    let tree = Tree::new("directory-rescan");
    let input = directory(&tree.0);
    let target = tree.0.join("visible");
    let mut setup = setup_directory::<PollWatcher>(&input, Config::default(), false, None).unwrap();
    let (mut backend, events) = WatchSender::channel();
    setup.events = events;
    let subscribers = Arc::new(Mutex::new(Subscribers::default()));
    let receiver = subscribers.lock().unwrap().subscribe();
    let _worker = spawn_directory_watcher(&input, subscribers, setup).unwrap();
    backend
        .send(Ok(Event::default().add_path(target.clone())))
        .unwrap();
    backend
        .send(Ok(Event::new(EventKind::Other).set_flag(Flag::Rescan)))
        .unwrap();
    drop(backend);
    compio::runtime::Runtime::new().unwrap().block_on(async {
        crate::exec::timeout(WAIT, async {
            assert_eq!(receiver.recv().await.unwrap().unwrap().path, target);
            let error = receiver.recv().await.unwrap().unwrap_err();
            assert!(
                error.to_string().contains("rescan"),
                "directory backend ignored a rescan: {error}"
            );
            assert!(receiver.recv().await.is_err());
        })
        .await
        .unwrap();
    });
}

#[test]
fn fallback_detects_same_stamp_rewrites_and_recovers_after_subtree_overflow() {
    let tree = Tree::new("fallback-churn");
    let root = tree.0.join("root");
    let staging = tree.0.join("staging");
    for path in [
        root.join("ignored"),
        root.join("protected"),
        root.join("nested/build"),
        staging.clone(),
    ] {
        fs::create_dir_all(path).unwrap();
    }
    for i in 0..=QUEUE_CAPACITY {
        fs::write(staging.join(i.to_string()), b"payload").unwrap();
    }
    let mut input = directory(&root);
    input
        .ignore
        .push(root.join("protected").to_str().unwrap().to_owned());
    let file = root.join("nested/visible");
    fs::write(&file, b"before").unwrap();
    let stamp = fs::metadata(&file).unwrap().modified().unwrap();
    let service = Service::new(true);
    let mut watch = polling(&service, input.clone());
    for path in ["ignored/hidden", "protected/hidden", "nested/build/hidden"] {
        fs::write(root.join(path), b"ignored").unwrap();
    }
    fs::write(&file, b"after!").unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    expect_change(&mut watch, &file, UpdateKind::Update);
    let sender = watch
        .entry
        .as_ref()
        .unwrap()
        .subscribers
        .lock()
        .unwrap()
        .senders[0]
        .0
        .clone();
    let moved = root.join("moved");
    fs::rename(staging, &moved).unwrap();
    compio::runtime::Runtime::new().unwrap().block_on(async {
        crate::exec::timeout(WAIT, async {
            sender.closed().await;
            let mut count = 0;
            loop {
                match watch.recv().await {
                    Ok(event) => {
                        assert!(
                            event.path.starts_with(&moved) || event.path == root.join("nested")
                        );
                        count += 1;
                    }
                    Err(error) => {
                        assert!(error.to_string().contains("rescan"));
                        break;
                    }
                }
            }
            assert_eq!(count, QUEUE_CAPACITY);
            assert_eq!(
                watch.recv().await.unwrap_err().kind(),
                io::ErrorKind::NotConnected
            );
        })
        .await
        .unwrap();
    });
    drop(watch);
    let mut replacement = polling(&service, input);
    let target = moved.join("0");
    fs::remove_file(&target).unwrap();
    expect_change(&mut replacement, &target, UpdateKind::Delete);
    drop(replacement);
    assert_eq!(service.active_count().unwrap(), 0);
}

#[cfg(target_os = "macos")]
fn sample_process(phase: &str) {
    let pid = std::process::id() as i32;
    let mut task = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    let mut fds = [libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    }; 1024];
    let size = size_of::<libc::proc_taskinfo>() as i32;
    let bytes = size_of_val(&fds) as i32;
    let (task, info, usage, descriptors) = unsafe {
        assert_eq!(
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTASKINFO,
                0,
                task.as_mut_ptr().cast(),
                size
            ),
            size
        );
        assert_eq!(
            libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, info.as_mut_ptr().cast()),
            0
        );
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        let read = libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            bytes,
        );
        assert!(read > 0 && read < bytes && read % libc::PROC_PIDLISTFD_SIZE == 0);
        (
            task.assume_init(),
            info.assume_init(),
            usage.assume_init(),
            read / libc::PROC_PIDLISTFD_SIZE,
        )
    };
    let micros = |time: libc::timeval| time.tv_sec * 1_000_000 + i64::from(time.tv_usec);
    eprintln!(
        "watch_process pid={pid} phase={phase} threads={} fds={descriptors} rss={} cpu_us={} idle_wakes={} interrupt_wakes={} disk_read_bytes={} disk_write_bytes={} unix_syscalls={}",
        task.pti_threadnum,
        task.pti_resident_size,
        micros(usage.ru_utime) + micros(usage.ru_stime),
        info.ri_pkg_idle_wkups,
        info.ri_interrupt_wkups,
        info.ri_diskio_bytesread,
        info.ri_diskio_byteswritten,
        task.pti_syscalls_unix
    );
}

#[test]
#[ignore = "release-mode isolated large-tree sampling"]
fn large_tree_fallback_profile() {
    let tree = Tree::new("profile");
    for i in 0..160 {
        let parent = if i < 128 {
            tree.0.clone()
        } else {
            tree.0.join("ignored")
        };
        let path = parent.join(i.to_string());
        fs::create_dir_all(&path).unwrap();
        for j in 0..128 {
            fs::write(path.join(j.to_string()), [b'a'; 4096]).unwrap();
        }
    }
    let service = Service::new(true);
    let epoch = Instant::now();
    let mark = |phase: &str| {
        #[cfg(target_os = "macos")]
        sample_process(phase);
        eprintln!(
            "watch_profile pid={} phase={phase} elapsed_ms={} active={}",
            std::process::id(),
            epoch.elapsed().as_millis(),
            service.active_count().unwrap()
        );
    };
    let (hold, timer) = mpsc::channel::<()>();
    mark("baseline");
    let mut watch = polling(&service, directory(&tree.0));
    mark("warmup");
    assert_eq!(
        timer.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    mark("idle");
    let idle = std::time::SystemTime::now();
    assert_eq!(
        timer.recv_timeout(Duration::from_secs(30)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    mark("active");
    assert!(watch.receiver.is_empty());
    for parent in [tree.0.clone(), tree.0.join("ignored")] {
        let mut total = 0;
        let mut accessed = 0;
        for directory in fs::read_dir(&parent).unwrap() {
            let directory = directory.unwrap();
            if directory.file_name() == "ignored" {
                continue;
            }
            for child in fs::read_dir(directory.path()).unwrap() {
                total += 1;
                let metadata = child.unwrap().metadata().unwrap();
                if metadata.accessed().is_ok_and(|time| time >= idle) {
                    accessed += 1;
                }
            }
        }
        eprintln!(
            "watch_files ignored={} total={total} accessed={accessed}",
            parent != tree.0
        );
    }
    let target = tree.0.join("0/0");
    for i in 0..10 {
        let start = Instant::now();
        fs::write(&target, [i; 4096]).unwrap();
        expect_change(&mut watch, &target, UpdateKind::Update);
        eprintln!(
            "watch_detection sample={i} elapsed_us={}",
            start.elapsed().as_micros()
        );
    }
    mark("drained");
    drop(watch);
    mark("retired");
    assert_eq!(
        timer.recv_timeout(Duration::from_secs(10)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    mark("settled");
    assert_eq!(service.active_count().unwrap(), 0);
    drop(hold);
}
