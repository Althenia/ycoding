use super::{Control, KillOptions, KillSignal, Request, Teardown, Termination, tree};
use maitake_sync::WaitQueue;
use see::sync as watch;
use std::{
    io,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

#[derive(Debug)]
struct Quiet;

#[cfg(unix)]
#[compio::test]
async fn startup_recovery_does_not_claim_a_populated_group_without_a_birth_identity() {
    #[derive(Debug)]
    struct Unverified(u32);
    impl tree::GroupSystem for Unverified {
        fn read(&self, pid: u32, grouped: bool) -> tree::Members<'_> {
            assert_eq!((pid, grouped), (42, true));
            Box::pin(async move {
                Ok(vec![tree::Member {
                    pid: self.0,
                    pgid: 42,
                    started: "unknown".into(),
                }])
            })
        }
        fn signal(&self, _: i32, _: KillSignal) -> io::Result<()> {
            panic!("unverified group must not be signalled")
        }
    }
    for member in [42, 43] {
        let mut group = tree::Group::recorded(Arc::new(Unverified(member)), 42, None);
        assert!(matches!(
            group.escalate(KillOptions::default()).await,
            Err(tree::CleanupError::Observation(_))
        ));
    }
}

#[cfg(unix)]
#[compio::test]
async fn ownership_signal_esrch_closes_the_group_before_pid_reuse() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct Vanished(AtomicUsize);

    impl tree::GroupSystem for Vanished {
        fn read(&self, pid: u32, grouped: bool) -> tree::Members<'_> {
            Box::pin(async move {
                let member = tree::Member {
                    pid: if grouped { pid + 1 } else { pid },
                    pgid: pid,
                    started: "start".into(),
                };
                Ok(vec![member])
            })
        }
        fn signal(&self, target: i32, _: KillSignal) -> io::Result<()> {
            assert_eq!(target, -42);
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(io::Error::from_raw_os_error(libc::ESRCH))
        }
    }

    let system = Arc::new(Vanished::default());
    let mut group = tree::Group::new(system.clone(), 42, true).await.unwrap();
    group.signal(KillSignal::Term).await.unwrap();
    group.signal(KillSignal::Kill).await.unwrap();
    assert_eq!(system.0.load(Ordering::Relaxed), 1);
}

#[cfg(unix)]
#[compio::test]
async fn ownership_repair_slow_grace_read_requires_fresh_kill_verification() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct Slow {
        reads: AtomicUsize,
        denied: bool,
        signals: std::sync::Mutex<Vec<KillSignal>>,
    }
    impl tree::GroupSystem for Slow {
        fn read(&self, pid: u32, grouped: bool) -> tree::Members<'_> {
            assert!(grouped);
            let read = self.reads.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move {
                match read {
                    1 => crate::exec::sleep(Duration::from_secs(2)).await,
                    2 if self.denied => return Err(io::ErrorKind::PermissionDenied.into()),
                    3 => return Ok(Vec::new()),
                    0 | 2 => (),
                    _ => panic!("unexpected group read"),
                }
                Ok(vec![tree::Member {
                    pid,
                    pgid: pid,
                    started: "start".into(),
                }])
            })
        }
        fn signal(&self, target: i32, signal: KillSignal) -> io::Result<()> {
            assert_eq!(target, -42);
            self.signals.lock().unwrap().push(signal);
            Ok(())
        }
    }
    for denied in [false, true] {
        let system = Arc::new(Slow {
            denied,
            ..Default::default()
        });
        let mut group = tree::Group::recorded(system.clone(), 42, Some("start".into()));
        let result = group.sweep(Duration::from_millis(50)).await;
        let signals = system.signals.lock().unwrap();
        if denied {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(*signals, [KillSignal::Term]);
        } else {
            assert_eq!(*signals, [KillSignal::Term, KillSignal::Kill]);
            result.unwrap();
        }
    }
}

impl tree::GroupSystem for Quiet {
    fn read(&self, _: u32, _: bool) -> tree::Members<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn signal(&self, _target: i32, _signal: KillSignal) -> io::Result<()> {
        Err(io::Error::other("a synthetic group is never signalled"))
    }
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Terminate,
    Kill,
}

const OPERATIONS: [Operation; 2] = [Operation::Terminate, Operation::Kill];
const REFUSED: &str = "cleanup refused";

struct Harness {
    control: Control,
    requests: async_channel::Receiver<Request>,
    teardown: watch::Sender<Teardown>,
}

async fn harness() -> Harness {
    let (sender, requests) = async_channel::bounded(16);
    let (teardown_sender, teardown) = watch::channel(Teardown::default());
    let group = tree::Group::new(Arc::new(Quiet), 1, false).await.unwrap();
    Harness {
        control: Control {
            running: Arc::new(AtomicBool::new(true)),
            pid: 1,
            sender,
            group: Arc::new(maitake_sync::Mutex::new(group)),
            abandon: Arc::new(WaitQueue::new()),
            teardown,
            exited: watch::channel(None).1,
        },
        requests,
        teardown: teardown_sender,
    }
}

fn failed(attempt: u64) -> Teardown {
    Teardown {
        attempt,
        failure: Some((io::ErrorKind::PermissionDenied, REFUSED.into())),
    }
}

fn clean(attempt: u64) -> Teardown {
    Teardown {
        attempt,
        failure: None,
    }
}

async fn run(control: &Control, operation: Operation) -> io::Result<()> {
    crate::exec::timeout(Duration::from_secs(5), async {
        match operation {
            Operation::Terminate => control.terminate(Termination::Cancelled).await,
            Operation::Kill => control.kill(KillOptions::default()).await,
        }
    })
    .await
    .expect("a settled control operation must not wait for a missing supervisor")
}

async fn closed_sender(operation: Operation, states: Vec<Teardown>) -> io::Result<()> {
    let Harness {
        control,
        requests,
        teardown,
    } = harness().await;
    for state in states {
        teardown.send(state).unwrap();
    }
    drop(requests);
    run(&control, operation).await
}

async fn dropped_reply(operation: Operation, state: Option<Teardown>) -> io::Result<()> {
    let Harness {
        control,
        requests,
        teardown,
    } = harness().await;
    let supervisor = crate::exec::spawn(async move {
        let request = requests
            .recv()
            .await
            .expect("the operation sends a request");
        if let Some(state) = state {
            teardown.send(state).unwrap();
        }
        match request {
            Request::Terminate(_, reply) | Request::Kill(_, reply) => drop(reply),
            _ => unreachable!("only terminate and kill are issued"),
        }
    });
    let result = run(&control, operation).await;
    supervisor.await.unwrap();
    result
}

async fn replied(operation: Operation, error: Option<&'static str>) -> io::Result<()> {
    let Harness {
        control,
        requests,
        teardown: _teardown,
    } = harness().await;
    let supervisor = crate::exec::spawn(async move {
        let request = requests
            .recv()
            .await
            .expect("the operation sends a request");
        let outcome = match error {
            Some(message) => Err(io::Error::new(io::ErrorKind::PermissionDenied, message)),
            None => Ok(()),
        };
        match request {
            Request::Terminate(_, reply) | Request::Kill(_, reply) => {
                let _ = reply.send(outcome);
            }
            _ => unreachable!("only terminate and kill are issued"),
        }
    });
    let result = run(&control, operation).await;
    supervisor.await.unwrap();
    result
}

fn assert_cleanup_failure(result: io::Result<()>, operation: Operation) {
    let error = result.expect_err(&format!(
        "{operation:?} reported success while the teardown holds a failed cleanup"
    ));
    assert_eq!(
        error.kind(),
        io::ErrorKind::PermissionDenied,
        "{operation:?}"
    );
    assert!(
        error.to_string().contains(REFUSED),
        "{operation:?}: {error}"
    );
}

#[compio::test]
async fn a_closed_supervisor_channel_reports_the_failed_cleanup_held_by_the_teardown() {
    for operation in OPERATIONS {
        assert_cleanup_failure(closed_sender(operation, vec![failed(1)]).await, operation);
    }
}

#[compio::test]
async fn a_dropped_reply_reports_the_failed_cleanup_held_by_the_teardown() {
    for operation in OPERATIONS {
        assert_cleanup_failure(dropped_reply(operation, Some(failed(1))).await, operation);
    }
}

#[compio::test]
async fn a_closed_supervisor_channel_with_a_clean_teardown_is_success() {
    for operation in OPERATIONS {
        closed_sender(operation, vec![]).await.unwrap();
        closed_sender(operation, vec![failed(1), clean(2)])
            .await
            .unwrap();
    }
}

#[compio::test]
async fn a_dropped_reply_with_a_clean_teardown_is_success() {
    for operation in OPERATIONS {
        dropped_reply(operation, None).await.unwrap();
        dropped_reply(operation, Some(clean(1))).await.unwrap();
    }
}

#[compio::test]
async fn a_supervisor_reply_is_returned_unchanged() {
    for operation in OPERATIONS {
        replied(operation, None).await.unwrap();
        let error = replied(operation, Some(REFUSED)).await.unwrap_err();
        assert_eq!(
            error.kind(),
            io::ErrorKind::PermissionDenied,
            "{operation:?}"
        );
        assert!(
            error.to_string().contains(REFUSED),
            "{operation:?}: {error}"
        );
    }
}

#[cfg(target_os = "macos")]
#[compio::test]
async fn a_request_still_queued_when_the_child_exits_is_settled() {
    #[derive(Clone, Copy, Debug)]
    enum Late {
        Write,
        CloseInput,
        Signal,
        Terminate,
        Kill,
        Release,
        Shutdown,
        ShutdownGracefully,
    }
    for late in [
        Late::Write,
        Late::CloseInput,
        Late::Signal,
        Late::Terminate,
        Late::Kill,
        Late::Release,
        Late::Shutdown,
        Late::ShutdownGracefully,
    ] {
        let mut process = super::spawn(super::Command::new(
            "/bin/sh",
            ["-c", "exec >&- 2>&-; exec sleep 30"],
        ))
        .await
        .unwrap();
        let output = process.take_output().unwrap();
        assert!(output.recv().await.is_err(), "both output pipes are closed");
        let pid = process.pid();
        assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) }, 0);
        let mut observed: libc::siginfo_t = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid,
                    &raw mut observed,
                    libc::WEXITED | libc::WNOWAIT,
                )
            },
            0
        );
        process.set_timeout(Duration::ZERO).await.unwrap();
        let control = process.control();
        crate::exec::timeout(Duration::from_secs(5), async move {
            match late {
                Late::Write => assert_eq!(
                    control.write(b"late".to_vec()).await.unwrap_err().kind(),
                    io::ErrorKind::BrokenPipe
                ),
                Late::CloseInput => control.close_input().await.unwrap(),
                Late::Signal => control.signal(KillSignal::Term).await.unwrap(),
                Late::Terminate => control.terminate(Termination::Cancelled).await.unwrap(),
                Late::Kill => control.kill(KillOptions::default()).await.unwrap(),
                Late::Release => process.release().await.unwrap(),
                Late::Shutdown => assert_eq!(
                    process.shutdown(Duration::ZERO).await.unwrap().signal,
                    Some(libc::SIGKILL)
                ),
                Late::ShutdownGracefully => assert_eq!(
                    process
                        .shutdown_gracefully(Duration::from_secs(2))
                        .await
                        .unwrap()
                        .and_then(|exit| exit.signal),
                    Some(libc::SIGKILL)
                ),
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{late:?} waited forever for a process that had exited"));
    }
}

#[cfg(unix)]
#[derive(Debug)]
enum Refusal {
    Inspection(std::sync::atomic::AtomicUsize),
    Signal(std::sync::atomic::AtomicUsize),
    Held(Arc<AtomicBool>, Arc<std::sync::atomic::AtomicUsize>),
}

#[cfg(unix)]
impl tree::GroupSystem for Refusal {
    fn read(&self, pid: u32, grouped: bool) -> tree::Members<'_> {
        use std::sync::atomic::Ordering;
        let member = |pid, pgid| tree::Member {
            pid,
            pgid,
            started: "start".into(),
        };
        let denied = || Err(io::Error::from(io::ErrorKind::PermissionDenied));
        let members = match self {
            _ if !grouped => Ok(vec![member(pid, pid)]),
            Refusal::Inspection(reads) if reads.fetch_add(1, Ordering::Relaxed) < 3 => denied(),
            Refusal::Signal(reads) if reads.fetch_add(1, Ordering::Relaxed) == 0 => {
                Ok(vec![member(pid + 1, pid)])
            }
            Refusal::Held(held, reads) if held.load(Ordering::Acquire) => {
                reads.fetch_add(1, Ordering::AcqRel);
                denied()
            }
            _ => Ok(Vec::new()),
        };
        Box::pin(async move { members })
    }

    fn signal(&self, _: i32, _: KillSignal) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    }
}

#[cfg(unix)]
async fn exits_with_three(refusal: Refusal) -> super::Process {
    let mut command = super::Command::new("/bin/sh", ["-c", "exit 3"]);
    command.detached = true;
    command.group_cleanup = true;
    command.system = Arc::new(refusal);
    super::spawn(command).await.unwrap()
}

#[cfg(unix)]
async fn ended(process: &mut super::Process) -> Option<i32> {
    crate::exec::timeout(Duration::from_secs(20), process.wait())
        .await
        .expect("a command whose processes are gone must end")
        .unwrap()
        .code
}

#[cfg(unix)]
#[compio::test]
async fn a_command_whose_group_could_not_be_inspected_for_a_moment_ends_with_its_exit_code() {
    let mut process = exits_with_three(Refusal::Inspection(Default::default())).await;
    assert_eq!(ended(&mut process).await, Some(3));
}

#[cfg(unix)]
#[compio::test]
async fn a_command_whose_group_refused_a_signal_while_leaving_ends_with_its_exit_code() {
    let mut process = exits_with_three(Refusal::Signal(Default::default())).await;
    assert_eq!(ended(&mut process).await, Some(3));
}

#[cfg(unix)]
#[compio::test]
async fn a_command_with_a_process_that_cannot_be_cleared_ends_says_so_and_keeps_clearing() {
    use std::sync::atomic::Ordering;
    let held = Arc::new(AtomicBool::new(true));
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut process = exits_with_three(Refusal::Held(held.clone(), reads.clone())).await;
    let output = process.take_output().unwrap();
    assert_eq!(ended(&mut process).await, Some(3));
    let mut text = Vec::new();
    while let Ok(chunk) = output.recv().await {
        text.extend(chunk.bytes);
    }
    assert!(String::from_utf8_lossy(&text).contains("still running"));
    let before = reads.load(Ordering::Acquire);
    crate::exec::sleep(Duration::from_secs(5)).await;
    assert!(reads.load(Ordering::Acquire) > before);
    held.store(false, Ordering::Release);
}
