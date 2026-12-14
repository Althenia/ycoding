use super::{HashSet, Input, Mutex, WorkerThread, io, mpsc};
use std::{sync::LazyLock, time::Duration};

type Starts = LazyLock<Mutex<HashSet<Input>>>;
static NATIVE: Starts = LazyLock::new(Default::default);
static FALLBACK: Starts = LazyLock::new(Default::default);

#[cfg(test)]
pub(super) fn running(input: &Input) -> bool {
    NATIVE.lock().unwrap().contains(input) || FALLBACK.lock().unwrap().contains(input)
}

struct Attempt {
    starts: &'static Starts,
    input: Input,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.input);
    }
}

fn attempt<T: Send + 'static>(
    starts: &'static Starts,
    input: &Input,
    timeout: Duration,
    open: impl FnOnce(&Input, &mpsc::Receiver<()>) -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    {
        let mut active = starts
            .lock()
            .map_err(|_| io::Error::other("Watcher startup lock poisoned"))?;
        if active.len() >= 4 || !active.insert(input.clone()) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
    }
    let owner = Attempt {
        starts,
        input: input.clone(),
    };
    let (sender, receiver) = mpsc::sync_channel(0);
    let (cancel, stop) = mpsc::sync_channel(0);
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    WorkerThread::spawn(
        std::thread::Builder::new().name("ycoding-watch-start".into()),
        move || {
            tracing::dispatcher::with_default(&dispatch, || {
                if !super::stop_requested(&stop) {
                    let result = open(&owner.input, &stop);
                    drop(sender.send((result, owner)));
                }
            });
        },
    )?;
    let outcome = receiver.recv_timeout(timeout);
    drop(cancel);
    let (result, _owner) = outcome.map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
        mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
    })?;
    result
}

pub(super) fn start<T: Send + 'static>(
    input: &Input,
    timeout: Duration,
    native: impl FnOnce(&Input, &mpsc::Receiver<()>) -> io::Result<T> + Send + 'static,
    fallback: impl FnOnce(&Input, &mpsc::Receiver<()>) -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    match attempt(&NATIVE, input, timeout, native) {
        Ok(value) => Ok(value),
        Err(error) => {
            tracing::warn!(component = "watcher", error_kind = ?error.kind(), "native watcher startup failed; using polling fallback");
            attempt(&FALLBACK, input, timeout, fallback)
        }
    }
}
