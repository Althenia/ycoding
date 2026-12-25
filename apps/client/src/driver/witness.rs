use std::{
    cell::Cell,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const VARIABLE: &str = "YCODING_SEND_WITNESS";
const LINES: usize = 8192;
const BYTES: usize = 1024 * 1024;
const TICK: Duration = Duration::from_millis(200);

#[derive(Default)]
struct Gate {
    lines: usize,
    bytes: usize,
    overflow: Option<&'static str>,
}

fn lock(gate: &Mutex<Gate>) -> MutexGuard<'_, Gate> {
    gate.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_micros())
}

#[derive(Clone)]
struct Lines {
    gate: Arc<Mutex<Gate>>,
    queue: mpsc::Sender<String>,
}

impl Lines {
    fn push(&self, connection: u64, event: &str) {
        let mut gate = lock(&self.gate);
        if gate.overflow.is_some() {
            return;
        }
        let line = format!("{}\t{}\t{connection}\t{event}\n", now(), std::process::id());
        if gate.lines == LINES {
            gate.overflow = Some("lines");
        } else if gate.bytes + line.len() > BYTES {
            gate.overflow = Some("bytes");
        } else {
            gate.lines += 1;
            gate.bytes += line.len();
            let _ = self.queue.send(line);
        }
    }
}

pub(super) struct Witness {
    lines: Lines,
    connection: u64,
    opened: Cell<bool>,
}

impl Witness {
    fn new(lines: Lines) -> Self {
        static CONNECTIONS: AtomicU64 = AtomicU64::new(1);
        Self {
            lines,
            connection: CONNECTIONS.fetch_add(1, Ordering::Relaxed),
            opened: Cell::new(false),
        }
    }

    pub(super) fn opened(&self) {
        self.opened.set(true);
        self.lines.push(self.connection, "opened");
    }

    pub(super) fn sent(&self, request: &str, list_read: bool) {
        let kind = if list_read { "list" } else { "other" };
        self.lines
            .push(self.connection, &format!("sent\t{request}\t{kind}"));
    }

    pub(super) fn closed(&self) {
        if self.opened.get() {
            self.lines.push(self.connection, "closed");
        }
    }
}

pub(super) fn from_environment() -> Option<Witness> {
    static WRITER: OnceLock<Option<Lines>> = OnceLock::new();
    WRITER
        .get_or_init(|| writer(std::env::var_os(VARIABLE)).map(|(lines, _)| lines))
        .clone()
        .map(Witness::new)
}

fn writer(path: Option<OsString>) -> Option<(Lines, JoinHandle<()>)> {
    let path = path?;
    let (queue, received) = mpsc::channel();
    let lines = Lines {
        gate: Arc::default(),
        queue,
    };
    let gate = Arc::clone(&lines.gate);
    let thread = thread::Builder::new()
        .name("ycoding-witness".into())
        .spawn(move || write(Path::new(&path), &received, &gate))
        .ok()?;
    Some((lines, thread))
}

trait Evidence: Write {
    fn wipe(&mut self);
}

impl Evidence for File {
    fn wipe(&mut self) {
        let _ = self.set_len(0);
    }
}

#[cfg(unix)]
fn identity(metadata: &fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!("{}:{}", metadata.dev(), metadata.ino())
}

#[cfg(not(unix))]
fn identity(_: &fs::Metadata) -> String {
    "0:0".into()
}

fn write(path: &Path, lines: &mpsc::Receiver<String>, gate: &Mutex<Gate>) {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let opened = options
        .open(path)
        .and_then(|file| file.metadata().map(|metadata| (identity(&metadata), file)));
    let (own, mut file) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            eprintln!("{VARIABLE}: not written: {}", error.kind());
            return;
        }
    };
    let replaced = || !fs::symlink_metadata(path).is_ok_and(|metadata| identity(&metadata) == own);
    if let Err(reason) = record(&mut file, &own, lines, gate, replaced) {
        let mark = format!(
            "\n{}\t{}\t0\tinvalid\t{reason}\n",
            now(),
            std::process::id()
        );
        if append(&mut file, &mark).is_err() {
            file.wipe();
        }
        eprintln!("{VARIABLE}: invalid: {reason}");
    }
}

fn append(out: &mut impl Write, text: &str) -> io::Result<()> {
    out.write_all(text.as_bytes())?;
    out.flush()
}

fn record(
    out: &mut impl Evidence,
    own: &str,
    lines: &mpsc::Receiver<String>,
    gate: &Mutex<Gate>,
    replaced: impl Fn() -> bool,
) -> Result<(), &'static str> {
    let pid = std::process::id();
    append(out, &format!("{}\t{pid}\t0\tcreated\t{own}\n", now())).map_err(|_| "write")?;
    let mut sent = 0;
    loop {
        let mut batch = String::new();
        let (at, overflow, closed) = {
            let gate = lock(gate);
            let closed = loop {
                match lines.try_recv() {
                    Ok(line) => {
                        sent += usize::from(line.contains("\tsent\t"));
                        batch.push_str(&line);
                    }
                    Err(mpsc::TryRecvError::Empty) => break false,
                    Err(mpsc::TryRecvError::Disconnected) => break true,
                }
            };
            (now(), gate.overflow, closed)
        };
        out.write_all(batch.as_bytes()).map_err(|_| "write")?;
        out.flush().map_err(|_| "flush")?;
        if let Some(reason) = overflow {
            return Err(reason);
        }
        if replaced() {
            return Err("replaced");
        }
        append(out, &format!("{at}\t{pid}\t0\tflushed\t{sent}\n")).map_err(|_| "write")?;
        if closed {
            return Ok(());
        }
        thread::sleep(TICK);
    }
}

#[cfg(test)]
pub(super) fn to_file(path: &Path) -> (Witness, JoinHandle<()>) {
    let (lines, thread) = writer(Some(path.into())).expect("witness writer");
    (Witness::new(lines), thread)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(written: &str) -> Vec<(&str, &str)> {
        written
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t').skip(3);
                Some((fields.next()?, fields.next().unwrap_or_default()))
            })
            .collect()
    }

    fn run(act: impl FnOnce(&Witness)) -> String {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("witness");
        let (witness, thread) = to_file(&path);
        act(&witness);
        drop(witness);
        thread.join().unwrap();
        fs::read_to_string(&path).unwrap()
    }

    #[test]
    fn witness_unset_makes_no_writer_and_an_existing_path_is_left_as_it_is() {
        assert!(writer(None).is_none());
        let folder = tempfile::tempdir().unwrap();
        let existing = folder.path().join("existing");
        fs::write(&existing, "theirs").unwrap();
        let (witness, thread) = to_file(&existing);
        witness.opened();
        drop(witness);
        thread.join().unwrap();
        assert_eq!(fs::read_to_string(&existing).unwrap(), "theirs");
    }

    #[test]
    fn a_complete_witness_names_its_file_and_counts_what_it_flushed() {
        let written = run(|witness| {
            witness.opened();
            witness.sent("1", true);
            witness.sent("2", false);
        });
        let events = events(&written);
        assert_eq!(events[0].0, "created");
        assert_eq!(events.last(), Some(&("flushed", "2")), "{written}");
    }

    #[test]
    fn too_many_lines_or_bytes_stay_invalid() {
        for (size, count, reason) in [(1, LINES + 2, "lines"), (BYTES / 4, 8, "bytes")] {
            let written = run(|witness| {
                let request = "7".repeat(size);
                for _ in 0..count {
                    witness.sent(&request, false);
                }
                witness.sent("1", false);
            });
            assert_eq!(events(&written).last(), Some(&("invalid", reason)));
            assert!(written.len() < BYTES + 1024);
        }
    }

    #[test]
    fn a_replaced_file_keeps_its_bytes_and_ours_is_invalid() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("witness");
        let moved = folder.path().join("moved");
        let (witness, thread) = to_file(&path);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while fs::metadata(&path).map_or(0, |metadata| metadata.len()) == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "the witness file was never written"
            );
            thread::sleep(TICK);
        }
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, "theirs").unwrap();
        witness.sent("1", false);
        drop(witness);
        thread.join().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");
        assert_eq!(
            events(&fs::read_to_string(&moved).unwrap()).last(),
            Some(&("invalid", "replaced"))
        );
    }

    struct Broken {
        flush: bool,
        writes: usize,
    }

    impl Write for Broken {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            if !self.flush && self.writes > 1 {
                return Err(io::Error::other("made up"));
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            if self.flush && self.writes > 1 {
                return Err(io::Error::other("made up"));
            }
            Ok(())
        }
    }

    impl Evidence for Broken {
        fn wipe(&mut self) {}
    }

    #[test]
    fn a_failed_write_or_flush_ends_the_witness_as_invalid() {
        for (flush, reason) in [(false, "write"), (true, "flush")] {
            let (queue, received) = mpsc::channel();
            queue.send("1\t1\t1\tsent\t1\n".to_owned()).unwrap();
            let mut broken = Broken { flush, writes: 0 };
            let ended = record(&mut broken, "0:0", &received, &Mutex::default(), || false);
            assert_eq!(ended, Err(reason));
        }
    }
}
