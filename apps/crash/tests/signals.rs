#![cfg(unix)]

use std::{
    sync::{Mutex, PoisonError, mpsc},
    thread,
    time::Duration,
};
use ycoding_crash::signals;

static INSTALLATION: Mutex<()> = Mutex::new(());

fn disposition(signal: libc::c_int) -> libc::sighandler_t {
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    assert_eq!(
        unsafe { libc::sigaction(signal, std::ptr::null(), &mut action) },
        0
    );
    action.sa_sigaction
}

#[test]
fn a_delivered_signal_wakes_the_listener_and_drop_restores_default_delivery() {
    let _guard = INSTALLATION.lock().unwrap_or_else(PoisonError::into_inner);
    let (sender, receiver) = mpsc::channel();
    let handlers = signals::install(&[libc::SIGUSR1, libc::SIGUSR2], move || {
        sender
            .send(thread::current().name().map(str::to_owned))
            .unwrap();
    })
    .unwrap();
    assert_ne!(disposition(libc::SIGUSR2), libc::SIG_DFL);

    assert_eq!(unsafe { libc::kill(libc::getpid(), libc::SIGUSR2) }, 0);
    let woken = receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("the signal did not reach the listener");
    assert_eq!(woken.as_deref(), Some("ycoding-signals"));

    for _ in 0..200 {
        assert_eq!(unsafe { libc::kill(libc::getpid(), libc::SIGUSR1) }, 0);
        thread::spawn(|| {}).join().unwrap();
    }
    assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());

    drop(handlers);
    assert_eq!(disposition(libc::SIGUSR1), libc::SIG_DFL);
    assert_eq!(disposition(libc::SIGUSR2), libc::SIG_DFL);
}

#[test]
fn install_with_signal_reports_the_delivered_signal_number() {
    let _guard = INSTALLATION.lock().unwrap_or_else(PoisonError::into_inner);
    let (sender, receiver) = mpsc::channel();
    let handlers = signals::install_with_signal(&[libc::SIGUSR1, libc::SIGUSR2], move |signal| {
        sender.send(signal).unwrap();
    })
    .unwrap();
    assert_eq!(unsafe { libc::kill(libc::getpid(), libc::SIGUSR2) }, 0);
    let received = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(received, libc::SIGUSR2);
    drop(handlers);
}
