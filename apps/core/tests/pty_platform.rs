#![cfg(unix)]
use std::{path::PathBuf, time::Duration};
use ycoding_core::platform::pty::{Delivery, Event, Pty};
use ycoding_schema::{
    DomainDecode, JsonValue, parse_json,
    pty::{self, Access, Actor, ControlAction, CreateInput, Size},
    schema::PositiveInt,
    session_id::SessionId,
};
fn session(id: &str) -> SessionId {
    SessionId::new(id).unwrap()
}
fn create(command: &str, retained: u64) -> CreateInput {
    let mut value = match parse_json("{\"sessionID\":\"ses_pty_test\",\"command\":\"/bin/sh\",\"cwd\":\"/tmp\",\"maxRuntimeSeconds\":10}").unwrap() { JsonValue::Object(value) => value, _ => unreachable!() };
    value.insert(
        "args".into(),
        JsonValue::Array(vec![
            JsonValue::String("-c".into()),
            JsonValue::String(command.into()),
        ]),
    );
    value.insert(
        "maxRetainedBytes".into(),
        JsonValue::Number(retained as f64),
    );
    CreateInput::decode(&JsonValue::Object(value)).unwrap()
}
async fn until(attachment: &mut ycoding_core::platform::pty::Attachment, needle: &str) -> String {
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        let mut text = String::from_utf8_lossy(&attachment.replay.data).into_owned();
        while !text.contains(needle) {
            let delivery = attachment.recv().await.unwrap();
            let Delivery::Chunk(chunk) = delivery else {
                panic!("terminal ended before {needle}")
            };
            text.push_str(&String::from_utf8_lossy(&chunk.data));
        }
        text
    })
    .await
    .unwrap()
}

#[compio::test]
async fn ownership_repair_pty_exit_cleans_descendant_holding_slave_before_shutdown() {
    use ycoding_core::platform::process::is_alive;
    let pty = Pty::new(PathBuf::from("/tmp"));
    let command = r#"perl -e '$SIG{HUP}="IGNORE"; $|=1; print "$$ READY"; sleep 15' & read x; printf TAIL; exit 7"#;
    let info = pty.create(create(command, 4096), None).await.unwrap();
    let owner = session("ses_pty_test");
    let mut attachment = pty
        .attach(&info.id, &owner, Some(1), 0, Access::Inspect, None)
        .unwrap();
    attachment.activate();
    let text = until(&mut attachment, "READY").await;
    let child: i32 = text.split_whitespace().next().unwrap().parse().unwrap();
    let leader = info.pid.get() as i32;
    assert_eq!(unsafe { libc::getpgid(child) }, leader);
    pty.write(&info.id, &owner, 1, 1, Actor::Agent, "go\n")
        .await
        .unwrap();
    until(&mut attachment, "TAIL").await;
    ycoding_core::exec::timeout(Duration::from_secs(2), async {
        while is_alive(leader as u32).unwrap() {
            ycoding_core::exec::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let exit =
        ycoding_core::exec::timeout(Duration::from_secs(5), pty.wait(&info.id, &owner)).await;
    let result = ycoding_core::exec::timeout(Duration::from_secs(5), pty.shutdown()).await;
    let alive = is_alive(child as u32).unwrap();
    if alive
        && unsafe { libc::getpgid(child) } == leader
        && unsafe { libc::getsid(child) } == leader
    {
        unsafe {
            libc::kill(child, libc::SIGKILL);
        }
    }
    assert!(!alive, "PTY left the slave holder running");
    assert_eq!(exit.unwrap().unwrap().exit_code.unwrap().get(), 7);
    result
        .expect("PTY shutdown stalled after leader exit")
        .unwrap();
}

#[compio::test]
async fn ownership_retry_pty_denied_after_exit_keeps_slave_holder_for_removal() {
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };
    use ycoding_core::platform::process::{
        GroupSystem, KillSignal, Members, NativeGroupSystem, is_alive,
    };
    #[derive(Debug, Default)]
    struct Denied(AtomicU32);
    impl GroupSystem for Denied {
        fn read(&self, pid: u32, grouped: bool) -> Members<'_> {
            if grouped && self.0.load(Ordering::Acquire) == pid {
                return Box::pin(async { Err(std::io::Error::from_raw_os_error(libc::EACCES)) });
            }
            NativeGroupSystem.read(pid, grouped)
        }
        fn signal(&self, target: i32, signal: KillSignal) -> std::io::Result<()> {
            assert_ne!(target.unsigned_abs(), self.0.load(Ordering::Acquire));
            NativeGroupSystem.signal(target, signal)
        }
    }
    let system = Arc::new(Denied::default());
    let pty = Pty::new(PathBuf::from("/tmp")).with_process_system(system.clone());
    let owner = session("ses_pty_test");
    let command =
        r#"perl -e '$SIG{HUP}="IGNORE"; $|=1; print "$$ READY"; sleep 20' & read x; exit 7"#;
    let info = pty.create(create(command, 4096), None).await.unwrap();
    let mut attachment = pty
        .attach(&info.id, &owner, Some(1), 0, Access::Inspect, None)
        .unwrap();
    attachment.activate();
    let text = until(&mut attachment, "READY").await;
    let child: i32 = text.split_whitespace().next().unwrap().parse().unwrap();
    let leader = info.pid.get() as i32;
    assert_eq!(unsafe { libc::getpgid(child) }, leader);
    system.0.store(leader as u32, Ordering::Release);
    pty.write(&info.id, &owner, 1, 1, Actor::Agent, "go\n")
        .await
        .unwrap();
    let failed = ycoding_core::exec::timeout(Duration::from_secs(3), pty.wait(&info.id, &owner))
        .await
        .unwrap();
    assert!(failed.is_err());
    assert!(is_alive(child as u32).unwrap());
    async fn terminal_delivery(
        attachment: &mut ycoding_core::platform::pty::Attachment,
    ) -> std::io::Result<Delivery> {
        loop {
            match attachment.recv().await {
                Ok(Delivery::Chunk(_)) => {}
                result => return result,
            }
        }
    }
    let attachment_error =
        ycoding_core::exec::timeout(Duration::from_secs(1), terminal_delivery(&mut attachment))
            .await;
    let sibling = pty
        .create(create("exec sleep 20", 4096), None)
        .await
        .unwrap();
    let shutdown = ycoding_core::exec::timeout(Duration::from_secs(5), pty.shutdown()).await;
    let sibling_alive = is_alive(sibling.pid.get() as u32).unwrap();
    let retained = pty.get(&info.id, &owner).is_ok() && is_alive(child as u32).unwrap();
    system.0.store(0, Ordering::Release);
    let removed =
        ycoding_core::exec::timeout(Duration::from_secs(5), pty.remove(&info.id, &owner)).await;
    let alive = is_alive(child as u32).unwrap();
    if alive
        && unsafe { libc::getpgid(child) } == leader
        && unsafe { libc::getsid(child) } == leader
    {
        unsafe {
            libc::kill(child, libc::SIGKILL);
        }
    }
    if sibling_alive {
        let _ = pty.remove(&sibling.id, &owner).await;
    }
    assert!(shutdown.unwrap().is_err());
    assert!(retained);
    removed
        .expect("retry hung")
        .expect("retry lost the PTY cleanup owner");
    assert!(!alive && !sibling_alive);
    assert!(
        attachment_error
            .expect("attachment never woke on denial")
            .is_err()
    );
    assert!(matches!(
        ycoding_core::exec::timeout(Duration::from_secs(1), terminal_delivery(&mut attachment))
            .await,
        Ok(Ok(Delivery::End(_)))
    ));
    pty.shutdown().await.unwrap();
}

#[compio::test]
async fn native_pty_input_resize_exit_and_ownership_fences() {
    let pty = Pty::new(PathBuf::from("/tmp"));
    let info = pty
        .create(
            create(
                "printf READY; read x; stty size; printf '\\nVALUE:%s\\n' \"$x\"",
                2 * 1024 * 1024,
            ),
            None,
        )
        .await
        .unwrap();
    let owner = session("ses_pty_test");
    assert!(pty.get(&info.id, &session("ses_other")).is_err());
    let mut attachment = pty
        .attach(&info.id, &owner, Some(1), 0, Access::Inspect, None)
        .unwrap();
    attachment.activate();
    until(&mut attachment, "READY").await;
    let size = Size {
        rows: PositiveInt::new(31).unwrap(),
        cols: PositiveInt::new(97).unwrap(),
    };
    pty.update(
        &info.id,
        pty::UpdateInput {
            session_id: owner.clone(),
            generation: PositiveInt::new(1).unwrap(),
            expected_fence: PositiveInt::new(1).unwrap(),
            actor: Actor::Agent,
            title: None,
            size: Some(size),
        },
    )
    .await
    .unwrap();
    pty.write(&info.id, &owner, 1, 1, Actor::Agent, "input\n")
        .await
        .unwrap();
    let text = until(&mut attachment, "VALUE:input").await;
    assert!(text.contains("31 97"));
    let final_info =
        ycoding_core::exec::timeout(Duration::from_secs(5), pty.wait(&info.id, &owner))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(final_info.status, pty::Status::Exited);
    assert_eq!(final_info.exit_code.unwrap().get(), 0);
    pty.remove(&info.id, &owner).await.unwrap();
    pty.shutdown().await.unwrap();
}

#[compio::test]
async fn retained_replay_control_transitions_and_stale_writer_rejection() {
    let pty = Pty::new(PathBuf::from("/tmp"));
    let info = pty
        .create(
            create("printf 0123456789READY; read x; printf END; read x", 8),
            None,
        )
        .await
        .unwrap();
    let owner = session("ses_pty_test");
    let mut initial = pty
        .attach(&info.id, &owner, Some(1), 0, Access::Inspect, None)
        .unwrap();
    initial.activate();
    until(&mut initial, "READY").await;
    let current = pty.get(&info.id, &owner).unwrap();
    assert!(current.output.start_offset.get() > 0 && current.output.truncated);
    let replay = pty
        .attach(
            &info.id,
            &owner,
            Some(1),
            current.output.start_offset.get() as u64,
            Access::Inspect,
            None,
        )
        .unwrap();
    assert_eq!(replay.replay.data.len(), 8);
    let gap = pty
        .attach(&info.id, &owner, Some(1), 0, Access::Inspect, None)
        .unwrap();
    assert!(gap.replay.gap && gap.replay.data.is_empty());
    let input = |action, fence| pty::ControlInput {
        session_id: owner.clone(),
        generation: PositiveInt::new(1).unwrap(),
        expected_fence: PositiveInt::new(fence).unwrap(),
        action,
    };
    pty.control(&info.id, input(ControlAction::Take, 1))
        .unwrap();
    assert!(
        pty.write(&info.id, &owner, 1, 1, Actor::Agent, "forbidden")
            .await
            .is_err()
    );
    let mut writer = pty
        .attach(
            &info.id,
            &owner,
            Some(1),
            current.output.end_offset.get() as u64,
            Access::Control,
            Some(2),
        )
        .unwrap();
    writer.activate();
    assert!(writer.write("one\n").await.unwrap());
    until(&mut writer, "END").await;
    pty.control(&info.id, input(ControlAction::Pause, 2))
        .unwrap();
    assert!(!writer.write("forbidden").await.unwrap());
    pty.control(&info.id, input(ControlAction::Agent, 3))
        .unwrap();
    assert!(
        pty.control(&info.id, input(ControlAction::Agent, 4))
            .is_err()
    );
    assert!(
        pty.write(&info.id, &owner, 1, 4, Actor::Agent, &"x".repeat(65537))
            .await
            .is_err()
    );
    pty.remove(&info.id, &owner).await.unwrap();
    assert!(!ycoding_core::platform::process::is_alive(info.pid.get() as u32).unwrap());
    pty.shutdown().await.unwrap();
}

#[compio::test]
async fn pty_runtime_limit_can_interrupt_a_backpressured_input_write() {
    let pty = Pty::new(PathBuf::from("/tmp"));
    let mut input = create(
        "stty -icanon -echo; printf READY; exec tail -f /dev/null",
        65536,
    );
    input.max_runtime_seconds = Some(PositiveInt::new(5).unwrap());
    let info = pty.create(input, None).await.unwrap();
    let owner = session("ses_pty_test");
    let mut attachment = pty
        .attach(&info.id, &owner, Some(1), 0, Access::Inspect, None)
        .unwrap();
    attachment.activate();
    until(&mut attachment, "READY").await;
    let result = ycoding_core::exec::timeout(
        Duration::from_secs(8),
        pty.write(&info.id, &owner, 1, 1, Actor::Agent, &"x".repeat(65536)),
    )
    .await;
    let exited =
        ycoding_core::exec::timeout(Duration::from_secs(5), pty.wait(&info.id, &owner)).await;
    let shutdown = ycoding_core::exec::timeout(Duration::from_secs(5), pty.shutdown()).await;
    assert!(
        result.is_ok(),
        "PTY runtime limit must not wait behind an input write"
    );
    let final_info = exited
        .expect("PTY runtime limit must settle the owned process")
        .unwrap();
    assert_eq!(final_info.status, pty::Status::Exited);
    assert_eq!(final_info.exit_reason, Some(pty::ExitReason::Timeout));
    shutdown
        .expect("PTY shutdown must settle after backpressured input")
        .unwrap();
}

#[compio::test]
async fn removal_publishes_deleted_without_a_native_exit_notice() {
    let pty = Pty::new(PathBuf::from("/tmp"));
    let mut events = pty.subscribe();
    let info = pty
        .create(create("printf READY; exec tail -f /dev/null", 65536), None)
        .await
        .unwrap();
    let owner = session("ses_pty_test");
    let mut attachment = pty
        .attach(&info.id, &owner, Some(1), 0, Access::Inspect, None)
        .unwrap();
    attachment.activate();
    until(&mut attachment, "READY").await;
    pty.remove(&info.id, &owner).await.unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.unwrap();
            assert!(
                !matches!(event, Event::Exited(_)),
                "removal detaches native exit callbacks"
            );
            if matches!(event, Event::Deleted(_)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    pty.shutdown().await.unwrap();
}

#[compio::test]
async fn requests_queued_as_the_terminal_exits_are_all_answered() {
    use futures_util::FutureExt;
    use std::{pin::pin, sync::Arc};
    use ycoding_core::platform::process::{GroupSystem, KillSignal, Members, NativeGroupSystem};
    #[derive(Debug)]
    struct Held {
        entered: async_channel::Sender<()>,
        open: async_channel::Receiver<()>,
    }
    impl GroupSystem for Held {
        fn read(&self, pid: u32, grouped: bool) -> Members<'_> {
            Box::pin(async move {
                if grouped {
                    let _ = self.entered.try_send(());
                    let _ = self.open.recv().await;
                }
                NativeGroupSystem.read(pid, grouped).await
            })
        }
        fn signal(&self, target: i32, signal: KillSignal) -> std::io::Result<()> {
            NativeGroupSystem.signal(target, signal)
        }
    }
    let (entered, cleaning) = async_channel::bounded(1);
    let (release, open) = async_channel::bounded(1);
    let pty = Pty::new(PathBuf::from("/tmp")).with_process_system(Arc::new(Held { entered, open }));
    let owner = session("ses_pty_test");
    let info = pty
        .create(create("read x; exit 7", 4096), None)
        .await
        .unwrap();
    pty.write(&info.id, &owner, 1, 1, Actor::Agent, "go\n")
        .await
        .unwrap();
    ycoding_core::exec::timeout(Duration::from_secs(5), cleaning.recv())
        .await
        .unwrap()
        .unwrap();
    let mut removal = pin!(pty.remove(&info.id, &owner));
    assert!(removal.as_mut().now_or_never().is_none());
    let mut late = pin!(pty.write(&info.id, &owner, 1, 1, Actor::Agent, "late\n"));
    assert!(late.as_mut().now_or_never().is_none());
    let resize = pty::UpdateInput {
        session_id: owner.clone(),
        generation: PositiveInt::new(1).unwrap(),
        expected_fence: PositiveInt::new(1).unwrap(),
        actor: Actor::Agent,
        title: None,
        size: Some(Size {
            rows: PositiveInt::new(31).unwrap(),
            cols: PositiveInt::new(97).unwrap(),
        }),
    };
    let _ = pty
        .update(&info.id, resize)
        .now_or_never()
        .expect("a resize returns at once");
    drop(release);
    let late = ycoding_core::exec::timeout(Duration::from_secs(5), late)
        .await
        .expect("a write queued as the terminal exited waited forever");
    assert_eq!(late.unwrap_err().kind(), std::io::ErrorKind::BrokenPipe);
    ycoding_core::exec::timeout(Duration::from_secs(5), removal)
        .await
        .expect("a removal queued as the terminal exited waited forever")
        .unwrap();
    pty.shutdown().await.unwrap();
}
