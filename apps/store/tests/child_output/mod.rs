use std::{
    io::{self, Read},
    process::{Command, ExitStatus, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const KEPT: usize = 1024 * 1024;
const DRAIN: Duration = Duration::from_secs(5);

pub(super) fn status(command: &mut Command, limit: Option<Duration>) -> io::Result<ExitStatus> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let output = Stream::read(child.stdout.take().expect("piped stdout"));
    let errors = Stream::read(child.stderr.take().expect("piped stderr"));
    let started = Instant::now();
    let status = loop {
        let Some(limit) = limit else {
            break child.wait();
        };
        if let Some(status) = child.try_wait()? {
            break Ok(status);
        }
        if started.elapsed() >= limit {
            child.kill()?;
            child.wait()?;
            break Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    for line in output.lines() {
        println!("child| {line}");
    }
    for line in errors.lines() {
        eprintln!("child| {line}");
    }
    status
}

struct Stream {
    kept: Arc<Mutex<(Vec<u8>, bool)>>,
    finished: mpsc::Receiver<()>,
}

impl Stream {
    fn read(mut source: impl Read + Send + 'static) -> Self {
        let kept = Arc::new(Mutex::new((Vec::new(), false)));
        let shared = kept.clone();
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let mut chunk = [0; 8192];
            while let Ok(read @ 1..) = source.read(&mut chunk) {
                let (bytes, dropped) = &mut *shared.lock().expect("child output");
                bytes.extend_from_slice(&chunk[..read]);
                let excess = bytes.len().saturating_sub(KEPT);
                bytes.drain(..excess);
                *dropped |= excess > 0;
            }
            let _ = done.send(());
        });
        Self { kept, finished }
    }

    fn lines(self) -> Vec<String> {
        let _ = self.finished.recv_timeout(DRAIN);
        let (bytes, dropped) = &*self.kept.lock().expect("child output");
        let notice = dropped.then(|| "[earlier output dropped]".to_owned());
        notice
            .into_iter()
            .chain(
                String::from_utf8_lossy(bytes)
                    .split(['\n', '\r'])
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned),
            )
            .collect()
    }
}
