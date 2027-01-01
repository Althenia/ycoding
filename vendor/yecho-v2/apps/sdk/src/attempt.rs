use crate::{Error, Result};
use std::{
    net::{Shutdown, TcpStream},
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel, sync_channel},
    },
    thread,
    time::Duration,
};

const LIMIT: usize = 32;
const TICK: Duration = Duration::from_millis(10);
const CAPACITY: Error = Error::new(
    "worker_capacity",
    "Earlier connection attempts are still closing. Wait a moment before trying again.",
);
const FAILED: Error = Error::new("worker", "A connection worker stopped unexpectedly.");

static RUNNING: AtomicUsize = AtomicUsize::new(0);

struct Slot;
impl Slot {
    fn take() -> Result<Self> {
        let taken = RUNNING.fetch_add(1, Ordering::AcqRel);
        let slot = Self;
        if taken >= LIMIT {
            return Err(CAPACITY);
        }
        Ok(slot)
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) struct Attempt<T>(Receiver<thread::Result<T>>);

impl<T: Send + 'static> Attempt<T> {
    pub fn start(work: impl FnOnce() -> T + Send + 'static) -> Result<Self> {
        let slot = Slot::take()?;
        let (send, result) = sync_channel(1);
        thread::Builder::new()
            .name("yecho-attempt".into())
            .spawn(move || {
                let _slot = slot;
                let _ = send.send(catch_unwind(AssertUnwindSafe(work)));
            })
            .map_err(|_| FAILED)?;
        Ok(Self(result))
    }
    #[cfg(feature = "meet")]
    pub fn poll(&self) -> Result<Option<T>> {
        match self.0.try_recv() {
            Ok(Ok(value)) => Ok(Some(value)),
            Ok(Err(panic)) => resume_unwind(panic),
            Err(std::sync::mpsc::TryRecvError::Empty) => Ok(None),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(FAILED),
        }
    }
    pub fn wait(self, check: impl Fn() -> Result<()>) -> Result<T> {
        loop {
            let result = self.0.recv_timeout(TICK);
            check()?;
            match result {
                Ok(Ok(value)) => return Ok(value),
                Ok(Err(panic)) => resume_unwind(panic),
                Err(RecvTimeoutError::Timeout) => (),
                Err(RecvTimeoutError::Disconnected) => return Err(FAILED),
            }
        }
    }
}

pub(crate) fn run<T: Send + 'static>(
    check: impl Fn() -> Result<()>,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    check()?;
    Attempt::start(work)?.wait(check)
}

pub(crate) struct Guard(#[expect(dead_code)] Sender<()>);

impl Guard {
    pub fn new(
        socket: &TcpStream,
        check: impl Fn() -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let socket = socket.try_clone().map_err(|_| FAILED)?;
        let (alive, closed) = channel();
        thread::Builder::new()
            .name("yecho-socket-stop".into())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = closed.recv_timeout(TICK) {
                    if check().is_err() {
                        let _ = socket.shutdown(Shutdown::Both);
                        break;
                    }
                }
            })
            .map_err(|_| FAILED)?;
        Ok(Self(alive))
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
pub(crate) mod stall {
    use crate::Cancellation;
    use std::{
        io::ErrorKind,
        net::{SocketAddr, TcpListener, TcpStream},
        thread,
        time::{Duration, Instant},
    };

    pub(crate) struct Stall {
        pub address: SocketAddr,
        _socket: TcpListener,
        _backlog: Vec<TcpStream>,
    }

    #[cfg(target_os = "macos")]
    fn silent_socket() -> (TcpListener, Vec<TcpStream>) {
        use std::os::fd::{FromRawFd, RawFd};
        unsafe extern "C" {
            fn socket(domain: i32, kind: i32, protocol: i32) -> RawFd;
            fn bind(socket: RawFd, address: *const u8, length: u32) -> i32;
        }
        let address = [16u8, 2, 0, 0, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        let bound = unsafe {
            let descriptor = socket(2, 1, 0);
            assert!(descriptor >= 0);
            let bound = TcpListener::from_raw_fd(descriptor);
            assert_eq!(bind(descriptor, address.as_ptr(), 16), 0);
            bound
        };
        (bound, Vec::new())
    }

    #[cfg(target_os = "linux")]
    fn silent_socket() -> (TcpListener, Vec<TcpStream>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut backlog = Vec::new();
        while let Ok(stream) = TcpStream::connect_timeout(&address, Duration::from_millis(300)) {
            backlog.push(stream);
        }
        (listener, backlog)
    }

    pub(crate) fn address() -> Stall {
        let (socket, backlog) = silent_socket();
        let address = socket.local_addr().unwrap();
        let refused = TcpStream::connect_timeout(&address, Duration::from_millis(300));
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::TimedOut);
        Stall {
            address,
            _socket: socket,
            _backlog: backlog,
        }
    }

    pub(crate) fn cancelled_after(
        work: impl FnOnce(&Cancellation) -> &'static str,
    ) -> (Duration, &'static str) {
        let cancel = Cancellation::default();
        thread::scope(|scope| {
            let stop = scope.spawn(|| {
                thread::sleep(Duration::from_millis(200));
                cancel.cancel();
                Instant::now()
            });
            let code = work(&cancel);
            (stop.join().unwrap().elapsed(), code)
        })
    }
}
