//! Termination signal delivery through a self-pipe.
//!
//! The kernel may run a handler on a thread that `std` is still spawning.
//! `compio::signal` wakes a task from its handler, and that wake reads the
//! thread identity through `std::thread::current()`, which makes `std` abort
//! the process with "current thread handle already set during thread spawn".
//! The handler installed here only calls `write(2)`; a dedicated thread reads
//! the pipe and runs the notification outside signal context.

use std::{
    io::{self, Read as _},
    os::fd::IntoRawFd as _,
    sync::atomic::{AtomicI32, Ordering},
};

static WRITER: AtomicI32 = AtomicI32::new(-1);

extern "C" fn record(signal: libc::c_int) {
    let fd = WRITER.load(Ordering::Relaxed);
    if fd >= 0 {
        // A full pipe already holds a pending notification.
        let byte = u8::try_from(signal)
            .ok()
            .filter(|value| *value != 0)
            .unwrap_or(u8::MAX);
        let _ = unsafe { libc::write(fd, [byte].as_ptr().cast(), 1) };
    }
}

/// Restores default delivery of the installed signals when dropped, so a
/// second signal during shutdown still ends the process.
pub struct Handlers(Vec<libc::c_int>);

impl Drop for Handlers {
    fn drop(&mut self) {
        for signal in &self.0 {
            unsafe { libc::signal(*signal, libc::SIG_DFL) };
        }
        // The write end stays open: closing it could let a handler that
        // already loaded the descriptor write into a reused one.
        WRITER.store(-1, Ordering::Relaxed);
    }
}

/// Runs `notify` once, on a dedicated thread, after the first of `signals`
/// arrives. One installation may be live per process.
pub fn install(
    signals: &[libc::c_int],
    notify: impl FnOnce() + Send + 'static,
) -> io::Result<Handlers> {
    install_with_signal(signals, move |_| notify())
}

/// Runs `notify` once, on a dedicated thread, with the first received signal
/// number. One installation may be live per process.
pub fn install_with_signal(
    signals: &[libc::c_int],
    notify: impl FnOnce(libc::c_int) + Send + 'static,
) -> io::Result<Handlers> {
    let (mut reader, writer) = io::pipe()?;
    let writer = writer.into_raw_fd();
    let flags = unsafe { libc::fcntl(writer, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(writer, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        let error = io::Error::last_os_error();
        unsafe { libc::close(writer) };
        return Err(error);
    }
    std::thread::Builder::new()
        .name("ycoding-signals".into())
        .spawn(move || {
            loop {
                let mut byte = [0u8];
                match reader.read(&mut byte) {
                    Ok(1) => return notify(libc::c_int::from(byte[0])),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    _ => return,
                }
            }
        })
        .inspect_err(|_| unsafe {
            libc::close(writer);
        })?;
    WRITER.store(writer, Ordering::Relaxed);
    let handlers = Handlers(signals.to_vec());
    for signal in signals {
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = record as extern "C" fn(libc::c_int) as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        unsafe { libc::sigemptyset(&mut action.sa_mask) };
        if unsafe { libc::sigaction(*signal, &action, std::ptr::null_mut()) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(handlers)
}
