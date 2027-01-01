use super::{Changes, MAX_BYTES, MAX_DIMENSIONS, MAX_ENTRIES, MAX_KEY, Missing, Snapshot, Value};
use ring::digest::{Context, SHA256, digest};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

const MAGIC: &[u8; 8] = b"CUEVEC02";
const HEADER: usize = 8 + 4 + 32;
const CHECKSUM: usize = 32;
const MAX_FILE: u64 = 128 << 20;
const FRAME: usize = 512 << 10;
const DEADLINE: Duration = Duration::from_secs(60);
type Values = HashMap<Arc<str>, Value>;

pub(super) struct Journal {
    path: PathBuf,
    scoped: bool,
    dimensions: usize,
    header: [u8; HEADER],
    cursor: Option<Cursor>,
    recovered: bool,
}

struct Cursor {
    length: u64,
    modified: Option<SystemTime>,
    checksum: [u8; CHECKSUM],
    frames: usize,
}

pub(super) struct Report {
    pub written: u64,
    pub compacted: bool,
}

fn corrupt() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid vector journal")
}

fn sum(parts: &[&[u8]]) -> [u8; CHECKSUM] {
    let mut context = Context::new(&SHA256);
    for part in parts {
        context.update(part);
    }
    let mut bytes = [0; CHECKSUM];
    bytes.copy_from_slice(context.finish().as_ref());
    bytes
}

fn regular(path: &Path, write: bool, create: bool) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => return Err(corrupt()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.read(true).write(write).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(corrupt());
    }
    #[cfg(unix)]
    if write {
        use std::os::unix::fs::MetadataExt;
        if file.metadata()?.nlink() != 1 {
            return Err(corrupt());
        }
    }
    Ok(file)
}

fn frame(output: &mut impl Write, previous: &mut [u8; CHECKSUM], payload: &[u8]) -> io::Result<()> {
    let size = (payload.len() as u32).to_le_bytes();
    *previous = sum(&[previous, &size, payload]);
    output.write_all(&size)?;
    output.write_all(payload)?;
    output.write_all(previous)
}

fn encode(payload: &mut Vec<u8>, key: &str, value: Option<&Value>) {
    payload.push(key.len() as u8);
    payload.extend_from_slice(key.as_bytes());
    match value {
        None => payload.push(0),
        Some(Value::Missing(reason)) => payload.push(*reason as u8),
        Some(Value::Vector(vector)) => {
            payload.push(u8::MAX);
            for scalar in vector.iter() {
                payload.extend_from_slice(&scalar.to_le_bytes());
            }
        }
    }
}

fn apply(mut payload: &[u8], dimensions: usize, values: &mut Values) -> io::Result<()> {
    while let Some((&len, rest)) = payload.split_first() {
        let len = usize::from(len);
        if !(1..=MAX_KEY).contains(&len) || rest.len() <= len {
            return Err(corrupt());
        }
        let key = std::str::from_utf8(&rest[..len]).map_err(|_| corrupt())?;
        payload = &rest[len + 1..];
        let value = match rest[len] {
            0 => {
                values.remove(key);
                continue;
            }
            u8::MAX => {
                let (raw, next) = payload
                    .split_at_checked(dimensions * 4)
                    .ok_or_else(corrupt)?;
                payload = next;
                let vector = raw
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|x| f32::from_le_bytes(*x))
                    .collect::<Vec<_>>();
                let norm = vector.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
                if !norm.is_finite() || (norm - 1.0).abs() > 1e-4 {
                    return Err(corrupt());
                }
                Value::Vector(Arc::new(vector))
            }
            tag => Value::Missing(match tag {
                1 => Missing::Interrupted,
                2 => Missing::QueueBudget,
                3 => Missing::VectorBudget,
                4 => Missing::Evicted,
                5 => Missing::InputLimit,
                6 => Missing::Inference,
                7 => Missing::InvalidVector,
                8 => Missing::BatchLength,
                9 => Missing::Deadline,
                10 => Missing::ModelUnavailable,
                11 => Missing::WorkerUnavailable,
                _ => return Err(corrupt()),
            }),
        };
        values.insert(key.into(), value);
        if values.len() > MAX_ENTRIES * 2 {
            return Err(corrupt());
        }
    }
    Ok(())
}

impl Journal {
    pub fn new(path: PathBuf, revision: &str, dimensions: usize, scoped: bool) -> Self {
        let mut header = [0; HEADER];
        header[..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&(dimensions as u32).to_le_bytes());
        header[12..].copy_from_slice(digest(&SHA256, revision.as_bytes()).as_ref());
        Self {
            path,
            scoped,
            dimensions,
            header,
            cursor: None,
            recovered: false,
        }
    }

    pub fn recovered(&self) -> bool {
        self.recovered
    }

    fn read_from(&self, mut input: File) -> io::Result<(Values, Cursor, bool)> {
        let started = Instant::now();
        let meta = input.metadata()?;
        if meta.len() > MAX_FILE || !(1..=MAX_DIMENSIONS).contains(&self.dimensions) {
            return Err(corrupt());
        }
        let mut header = [0; HEADER];
        let mut checksum = [0; CHECKSUM];
        input.read_exact(&mut header)?;
        input.read_exact(&mut checksum)?;
        if self.header != header || checksum != sum(&[&header]) {
            return Err(corrupt());
        }
        let mut cursor = Cursor {
            length: (HEADER + CHECKSUM) as u64,
            modified: meta.modified().ok(),
            checksum,
            frames: 0,
        };
        let mut reader = BufReader::new(input.take(meta.len().saturating_sub(cursor.length)));
        let mut values = Values::new();
        let mut checkpoint = false;
        let mut payload = Vec::new();
        while cursor.length < meta.len() {
            if started.elapsed() > DEADLINE {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let mut size = [0; 4];
            if meta.len() - cursor.length < 4 {
                if !checkpoint {
                    return Err(corrupt());
                }
                return Ok((values, cursor, true));
            }
            reader.read_exact(&mut size)?;
            let len = u32::from_le_bytes(size) as usize;
            if len > FRAME || len == 0 && checkpoint {
                return Err(corrupt());
            }
            let length = (4 + len + CHECKSUM) as u64;
            if length > meta.len() - cursor.length {
                if !checkpoint {
                    return Err(corrupt());
                }
                return Ok((values, cursor, true));
            }
            payload.resize(len, 0);
            reader.read_exact(&mut payload)?;
            reader.read_exact(&mut checksum)?;
            if checksum != sum(&[&cursor.checksum, &size, &payload]) {
                return Err(corrupt());
            }
            if payload.is_empty() {
                checkpoint = true;
            } else {
                apply(&payload, self.dimensions, &mut values)?;
            }
            cursor.checksum = checksum;
            cursor.length += length;
            cursor.frames += 1;
        }
        if !checkpoint {
            return Err(corrupt());
        }
        Ok((values, cursor, false))
    }

    fn validate_parent(&self, create: bool) -> io::Result<()> {
        let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) else {
            return Ok(());
        };
        let base = if self.scoped {
            parent
                .parent()
                .and_then(Path::parent)
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
        } else {
            parent
        };
        if create {
            fs::create_dir_all(base)?;
        }
        if !fs::symlink_metadata(base)?.is_dir() {
            return Err(corrupt());
        }
        if self.scoped {
            for dir in [parent.parent().ok_or_else(corrupt)?, parent] {
                if create {
                    match fs::create_dir(dir) {
                        Ok(()) => {
                            #[cfg(unix)]
                            File::open(
                                dir.parent()
                                    .filter(|p| !p.as_os_str().is_empty())
                                    .unwrap_or(Path::new(".")),
                            )?
                            .sync_all()?;
                        }
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                }
                if !fs::symlink_metadata(dir)?.is_dir() {
                    return Err(corrupt());
                }
            }
        }
        Ok(())
    }

    pub(super) fn read_checkpoint(&self) -> io::Result<Values> {
        self.validate_parent(false)?;
        let (values, _, torn) = self.read_from(regular(&self.path, false, false)?)?;
        if torn {
            return Err(corrupt());
        }
        Ok(values)
    }

    pub fn read(&mut self) -> io::Result<Values> {
        if let Err(error) = self.validate_parent(false) {
            if error.kind() == io::ErrorKind::NotFound {
                return Ok(Values::new());
            }
            return Err(error);
        }
        for primary in [true, false] {
            let result = regular(&self.path, false, false).and_then(|input| self.read_from(input));
            match result {
                Ok((values, cursor, torn)) => {
                    self.cursor = (!torn).then_some(cursor);
                    self.recovered |= torn;
                    return Ok(values);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.cursor = None;
                    return Ok(Values::new());
                }
                Err(error)
                    if primary
                        && matches!(
                            error.kind(),
                            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                        ) =>
                {
                    self.recovered = true;
                    self.path = self
                        .path
                        .with_added_extension(super::super::provision::hex(&sum(&[&self.header])));
                }
                Err(error) => return Err(error),
            }
        }
        Err(corrupt())
    }

    fn append(&mut self, changes: &Changes, live_bytes: usize) -> io::Result<Option<Report>> {
        let Some(cursor) = self.cursor.as_mut() else {
            return Ok(None);
        };
        if cursor.frames > 1024
            || cursor.length
                > (live_bytes as u64)
                    .saturating_mul(3)
                    .saturating_add(2 << 20)
        {
            return Ok(None);
        }
        let mut payload = Vec::new();
        for (key, value) in changes {
            encode(
                &mut payload,
                key,
                value.as_ref().map(|record| &record.value),
            );
            if payload.len() > FRAME {
                return Ok(None);
            }
        }
        let written = (payload.len() + CHECKSUM + 4) as u64;
        if cursor.length + written > MAX_FILE {
            return Ok(None);
        }
        let mut file = match regular(&self.path, true, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        if cursor.length != metadata.len() || cursor.modified != metadata.modified().ok() {
            return Ok(None);
        }
        let mut header = [0; HEADER];
        file.read_exact(&mut header)?;
        let mut tail = [0; CHECKSUM];
        file.seek(SeekFrom::End(-(CHECKSUM as i64)))?;
        file.read_exact(&mut tail)?;
        if header != self.header || tail != cursor.checksum {
            return Ok(None);
        }
        frame(&mut file, &mut tail, &payload)?;
        file.sync_all()?;
        cursor.modified = file.metadata()?.modified().ok();
        cursor.checksum = tail;
        cursor.length += written;
        cursor.frames += 1;
        Ok(Some(Report {
            written,
            compacted: false,
        }))
    }

    pub fn commit(
        &mut self,
        changes: &Changes,
        rebuild: Option<&Snapshot>,
        live_bytes: usize,
    ) -> io::Result<Report> {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned();
        self.validate_parent(true)?;
        let lock = regular(&self.path.with_added_extension("lock"), true, true)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(io::ErrorKind::WouldBlock.into()),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
        if rebuild.is_none()
            && let Some(report) = self.append(changes, live_bytes)?
        {
            return Ok(report);
        }
        let mut values = match regular(&self.path, false, false) {
            Ok(file) => self.read_from(file)?.0,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Values::new(),
            Err(error) => return Err(error),
        };
        let compacted = !values.is_empty();
        if let Some(snapshot) = rebuild {
            values.clear();
            for shard in &snapshot.shards {
                values.extend(
                    shard
                        .iter()
                        .map(|(key, entry)| (key.clone(), entry.value.clone())),
                );
            }
        }
        for (key, change) in changes {
            match change {
                Some(record) => {
                    values.insert(key.clone(), record.value.clone());
                }
                None => {
                    values.remove(key);
                }
            }
        }
        let size = values
            .iter()
            .map(|(key, value)| {
                key.len()
                    + 2
                    + if matches!(value, Value::Vector(_)) {
                        self.dimensions * 4
                    } else {
                        0
                    }
            })
            .sum::<usize>();
        if size > MAX_BYTES || values.len() > 2 * MAX_ENTRIES {
            return Err(io::Error::other("vector journal capacity exceeded"));
        }
        let cursor = self.replace(&parent, values)?;
        let written = cursor.length;
        self.cursor = Some(cursor);
        Ok(Report { written, compacted })
    }

    fn replace(&self, parent: &Path, values: Values) -> io::Result<Cursor> {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let started = Instant::now();
        let staged = self.path.with_added_extension(format!(
            "{}.{}.tmp",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = BufWriter::new(options.open(&staged)?);
        let result: io::Result<Cursor> = (|| {
            let mut checksum = sum(&[&self.header]);
            output.write_all(&self.header)?;
            output.write_all(&checksum)?;
            let mut payload = Vec::with_capacity(FRAME);
            for (key, value) in values {
                if payload.len() + MAX_KEY + 2 + self.dimensions * 4 > FRAME {
                    if started.elapsed() > DEADLINE {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    frame(&mut output, &mut checksum, &payload)?;
                    payload.clear();
                }
                encode(&mut payload, &key, Some(&value));
            }
            if !payload.is_empty() {
                frame(&mut output, &mut checksum, &payload)?;
            }
            frame(&mut output, &mut checksum, &[])?;
            output.flush()?;
            output.get_ref().sync_all()?;
            drop(output);
            let (_, cursor, torn) = self.read_from(regular(&staged, false, false)?)?;
            if torn || checksum != cursor.checksum {
                return Err(corrupt());
            }
            if started.elapsed() > DEADLINE {
                return Err(io::ErrorKind::TimedOut.into());
            }
            fs::rename(&staged, &self.path)?;
            Ok(cursor)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&staged);
        }
        let cursor = result?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        #[cfg(not(unix))]
        let _ = parent;
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::recall::vectors::Record;
    use std::sync::atomic::AtomicU32;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-journal-test-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn record(x: f32, y: f32) -> Arc<Record> {
        let norm = (x * x + y * y).sqrt();
        Arc::new(Record {
            value: Value::Vector(Arc::new(vec![x / norm, y / norm])),
            frequency: AtomicU32::new(0),
            serial: 1,
            bytes: 8,
            _lease: None,
        })
    }

    #[test]
    fn journal_commits_appends_recovers_torn_tail_and_rejects_torn_checkpoint() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("vectors.journal");
        let mut journal = Journal::new(path.clone(), "rev-1", 2, false);

        let mut initial = Changes::new();
        initial.insert("k1".into(), Some(record(1.0, 0.0)));
        let report = journal.commit(&initial, None, 16).unwrap();
        assert!(!report.compacted);
        assert!(report.written > 0);

        let mut delta = Changes::new();
        delta.insert("k2".into(), Some(record(0.0, 1.0)));
        let appended = journal.commit(&delta, None, 32).unwrap();
        assert!(!appended.compacted);
        assert!(appended.written > 0);

        let mut reader = Journal::new(path.clone(), "rev-1", 2, false);
        let values = reader.read().unwrap();
        assert_eq!(values.len(), 2);
        assert!(!reader.recovered());
        assert_eq!(reader.read_checkpoint().unwrap().len(), 2);

        // Append a torn partial frame after the committed checkpoint.
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&[0x10, 0x00, 0x00, 0x00, 0xde, 0xad])
            .unwrap();
        file.sync_all().unwrap();
        drop(file);

        let mut torn_reader = Journal::new(path.clone(), "rev-1", 2, false);
        let recovered = torn_reader.read().unwrap();
        assert_eq!(recovered.len(), 2);
        assert!(torn_reader.recovered());
        assert!(matches!(
            torn_reader.read_checkpoint(),
            Err(error) if error.kind() == io::ErrorKind::InvalidData
        ));

        fs::remove_dir_all(&dir).unwrap();
    }
}
