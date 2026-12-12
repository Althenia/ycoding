use chrono::{DateTime, NaiveDate, Utc};
use flate2::{Compression, write::GzEncoder};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime},
};

pub const DEFAULT_MAX_BYTES: u64 = 5 * 1024 * 1024;
pub const DEFAULT_RETENTION_DAYS: u64 = 7;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 128 * 1024 * 1024;

const GENERATION_WIDTH: usize = 20;

#[derive(Clone, Copy, Debug)]
pub struct Rotation {
    pub max_bytes: u64,
    pub max_age: Duration,
    pub max_total_bytes: u64,
}

impl Default for Rotation {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_BYTES,
            max_age: Duration::from_secs(DEFAULT_RETENTION_DAYS * 24 * 60 * 60),
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
        }
    }
}

pub(super) struct RotatingFile {
    path: PathBuf,
    stem: String,
    file: File,
    lock: File,
    generation: u64,
    bytes: u64,
    date: NaiveDate,
    policy: Rotation,
    closing: Arc<OnceLock<Instant>>,
}

struct Held<'a>(&'a File);

impl<'a> Held<'a> {
    fn shared(lock: &'a File) -> io::Result<Self> {
        lock.lock_shared()?;
        Ok(Self(lock))
    }

    fn exclusive(lock: &'a File) -> io::Result<Self> {
        lock.lock()?;
        Ok(Self(lock))
    }

    fn interruptible(
        lock: &'a File,
        closing: &OnceLock<Instant>,
        exclusive: bool,
    ) -> io::Result<Self> {
        loop {
            let attempt = if exclusive {
                lock.try_lock()
            } else {
                lock.try_lock_shared()
            };
            match attempt {
                Ok(()) => return Ok(Self(lock)),
                Err(fs::TryLockError::Error(error)) => return Err(error),
                Err(fs::TryLockError::WouldBlock)
                    if closing
                        .get()
                        .is_some_and(|deadline| Instant::now() >= *deadline) =>
                {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Err(fs::TryLockError::WouldBlock) => {
                    std::thread::park_timeout(Duration::from_millis(10));
                }
            }
        }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn read_generation(mut lock: &File) -> io::Result<u64> {
    lock.seek(SeekFrom::Start(0))?;
    let mut text = Vec::new();
    (&mut lock)
        .take(GENERATION_WIDTH as u64)
        .read_to_end(&mut text)?;
    Ok(std::str::from_utf8(&text)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0))
}

fn write_generation(mut lock: &File, generation: u64) -> io::Result<()> {
    lock.seek(SeekFrom::Start(0))?;
    lock.write_all(format!("{generation:0GENERATION_WIDTH$}").as_bytes())?;
    lock.sync_data()
}

fn date(time: SystemTime) -> NaiveDate {
    DateTime::<Utc>::from(time).date_naive()
}

fn open(path: &Path, new: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).append(true);
    if new {
        options.create_new(true);
    } else {
        options.create(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

fn open_lock(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

fn reopen(path: &Path, now: SystemTime) -> io::Result<(File, u64, NaiveDate)> {
    let file = open(path, false)?;
    let metadata = file.metadata()?;
    let bytes = metadata.len();
    let day = if bytes == 0 {
        date(now)
    } else {
        date(metadata.modified()?)
    };
    Ok((file, bytes, day))
}

fn parse(stem: &str, name: &OsStr, suffix: &str) -> Option<(NaiveDate, u64, String)> {
    let middle = name
        .to_str()?
        .strip_prefix(stem)?
        .strip_prefix('.')?
        .strip_suffix(suffix)?;
    let (day, seq) = middle.split_once('.')?;
    if day.len() != 10 || seq.len() < 3 || !seq.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((
        NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?,
        seq.parse().ok()?,
        middle.to_owned(),
    ))
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn compress(mut input: File, temporary: &Path, archive: &Path) -> io::Result<()> {
    let output = open(temporary, true)?;
    let mut encoder = GzEncoder::new(output, Compression::default());
    io::copy(&mut input, &mut encoder)?;
    let mut output = encoder.finish()?;
    output.flush()?;
    output.sync_all()?;
    fs::rename(temporary, archive)
}

fn valid_archive(path: &Path) -> bool {
    File::open(path)
        .and_then(|file| io::copy(&mut flate2::read::GzDecoder::new(file), &mut io::sink()))
        .is_ok_and(|bytes| bytes > 0)
}

impl RotatingFile {
    pub(super) fn open(path: PathBuf, policy: Rotation, now: SystemTime) -> io::Result<Self> {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid log filename"))?
            .to_owned();
        let lock = open_lock(&path.with_file_name(format!("{stem}.lock")))?;
        let (file, bytes, active_date, generation) = {
            let _held = Held::shared(&lock)?;
            let (file, bytes, active_date) = reopen(&path, now)?;
            (file, bytes, active_date, read_generation(&lock)?)
        };
        let mut this = Self {
            path,
            stem,
            file,
            lock,
            generation,
            bytes,
            date: active_date,
            policy,
            closing: Arc::default(),
        };
        this.recover()?;
        this.prune(now)?;
        if bytes > 0 && (bytes >= policy.max_bytes || active_date < date(now)) {
            this.rotate(now)?;
        }
        Ok(this)
    }

    pub(super) fn closing(&self) -> Arc<OnceLock<Instant>> {
        self.closing.clone()
    }

    pub(super) fn write_record(&mut self, record: &[u8], now: SystemTime) -> io::Result<()> {
        let record_date = date(now);
        loop {
            let held = Held::interruptible(&self.lock, &self.closing, false)?;
            let generation = read_generation(&self.lock)?;
            if generation != self.generation || !self.is_current()? {
                (self.file, self.bytes, self.date) = reopen(&self.path, now)?;
                self.generation = generation;
                continue;
            }
            self.bytes = self.file.metadata()?.len();
            if self.bytes > 0
                && (self.bytes.saturating_add(record.len() as u64) > self.policy.max_bytes
                    || self.date != record_date)
            {
                drop(held);
                self.rotate(now)?;
                continue;
            }
            if self.bytes == 0 {
                self.date = record_date;
            }
            self.file.write_all(record)?;
            self.bytes += record.len() as u64;
            return Ok(());
        }
    }

    pub(super) fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }

    fn is_current(&self) -> io::Result<bool> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let path = match fs::metadata(&self.path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error),
            };
            let file = self.file.metadata()?;
            Ok(path.dev() == file.dev() && path.ino() == file.ino())
        }
        #[cfg(not(unix))]
        Ok(true)
    }

    fn recover(&self) -> io::Result<()> {
        let directory = self
            .path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing log directory"))?;
        let _held = Held::exclusive(&self.lock)?;
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let Some((_, _, middle)) = parse(&self.stem, &entry.file_name(), ".log.stage") else {
                continue;
            };
            let name = format!("{}.{middle}.log", self.stem);
            let stage = entry.path();
            let archive = directory.join(format!("{name}.gz"));
            let temporary = directory.join(format!("{name}.gz.tmp"));
            let input = match File::open(&stage) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            remove(&temporary)?;
            if valid_archive(&archive) {
                remove(&stage)?;
                continue;
            }
            remove(&archive)?;
            if input.metadata()?.len() > 0 {
                compress(input, &temporary, &archive)?;
            }
            remove(&stage)?;
        }
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let Some((_, _, middle)) = parse(&self.stem, &entry.file_name(), ".log.gz.tmp") else {
                continue;
            };
            if !directory
                .join(format!("{}.{middle}.log.stage", self.stem))
                .exists()
            {
                remove(&entry.path())?;
            }
        }
        Ok(())
    }

    fn rotate(&mut self, now: SystemTime) -> io::Result<()> {
        let held = Held::interruptible(&self.lock, &self.closing, true)?;
        let generation = read_generation(&self.lock)?;
        if generation != self.generation || !self.is_current()? {
            (self.file, self.bytes, self.date) = reopen(&self.path, now)?;
            self.generation = generation;
            return Ok(());
        }
        self.file.flush()?;
        let directory = self
            .path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing log directory"))?;
        let mut latest = 0;
        for entry in fs::read_dir(directory)? {
            let filename = entry?.file_name();
            if let Some((_, sequence, _)) = [".log.gz", ".log.stage", ".log.gz.tmp"]
                .into_iter()
                .find_map(|suffix| parse(&self.stem, &filename, suffix))
                .filter(|(day, _, _)| *day == self.date)
            {
                latest = latest.max(sequence);
            }
        }
        let sequence = latest
            .checked_add(1)
            .ok_or_else(|| io::Error::other("log rotation sequence exhausted"))?;
        let name = format!("{}.{}.{sequence:03}.log", self.stem, self.date);
        let archive = directory.join(format!("{name}.gz"));
        let staging = directory.join(format!("{name}.stage"));
        let temporary = directory.join(format!("{name}.gz.tmp"));
        let next = generation.wrapping_add(1);
        write_generation(&self.lock, next)?;
        fs::rename(&self.path, &staging)?;
        (self.file, self.bytes, self.date) = reopen(&self.path, now)?;
        self.generation = next;
        compress(File::open(&staging)?, &temporary, &archive)?;
        fs::remove_file(staging)?;
        drop(held);
        self.prune(now)
    }

    fn prune(&self, now: SystemTime) -> io::Result<()> {
        let cutoff = now.checked_sub(self.policy.max_age);
        let mut kept = Vec::new();
        for entry in fs::read_dir(self.path.parent().unwrap())? {
            let entry = entry?;
            let Some((day, seq, _)) = parse(&self.stem, &entry.file_name(), ".log.gz") else {
                continue;
            };
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if !metadata.is_file() {
                continue;
            }
            let modified = metadata.modified()?;
            if cutoff.is_some_and(|cutoff| day < date(cutoff) || modified < cutoff) {
                remove(&entry.path())?;
                continue;
            }
            kept.push((day, seq, modified, metadata.len(), entry.path()));
        }
        kept.sort();
        let mut total = kept.iter().map(|entry| entry.3).sum::<u64>();
        for (_, _, _, length, path) in kept {
            if total <= self.policy.max_total_bytes {
                break;
            }
            remove(&path)?;
            total -= length;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Read,
        sync::atomic::{AtomicUsize, Ordering},
    };

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "ycoding-rotation-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    fn read_gzip(path: PathBuf) -> String {
        let mut result = String::new();
        flate2::read::GzDecoder::new(File::open(path).unwrap())
            .read_to_string(&mut result)
            .unwrap();
        result
    }
    fn archive(dir: &Directory, day: NaiveDate, seq: usize) -> PathBuf {
        dir.path(&format!("ycoding.{day}.{seq:03}.log.gz"))
    }
    #[test]
    fn size_rotation_preserves_records_and_permissions() {
        let dir = Directory::new();
        let now = SystemTime::now();
        let mut file = RotatingFile::open(
            dir.path("ycoding.log"),
            Rotation {
                max_bytes: 4,
                ..Rotation::default()
            },
            now,
        )
        .unwrap();
        for record in [b"aa\n", b"bb\n", b"cc\n"] {
            file.write_record(record, now).unwrap();
        }
        file.flush().unwrap();
        assert_eq!(read_gzip(archive(&dir, date(now), 1)), "aa\n");
        assert_eq!(read_gzip(archive(&dir, date(now), 2)), "bb\n");
        assert_eq!(fs::read_to_string(dir.path("ycoding.log")).unwrap(), "cc\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for entry in fs::read_dir(&dir.0).unwrap() {
                assert_eq!(
                    entry.unwrap().metadata().unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
    }
    #[test]
    fn daily_rotation_uses_previous_record_date() {
        let dir = Directory::new();
        let now = SystemTime::now();
        let next = now + Duration::from_secs(86400);
        let mut file =
            RotatingFile::open(dir.path("ycoding.log"), Rotation::default(), now).unwrap();
        file.write_record(b"first\n", now).unwrap();
        file.write_record(b"second\n", next).unwrap();
        assert_eq!(read_gzip(archive(&dir, date(now), 1)), "first\n");
        assert_eq!(
            fs::read_to_string(dir.path("ycoding.log")).unwrap(),
            "second\n"
        );
    }
    #[test]
    fn startup_prunes_only_expired_matching_archives_and_rotates_oversized() {
        let dir = Directory::new();
        let now = SystemTime::now();
        let old = date(now - Duration::from_secs(9 * 86400));
        let recent = date(now - Duration::from_secs(86400));
        for name in [
            format!("ycoding.{old}.001.log.gz"),
            format!("ycoding.{recent}.001.log.gz"),
            format!("ycoding-other.{old}.001.log.gz"),
            "crash.log".into(),
        ] {
            fs::write(dir.path(&name), "fixture").unwrap();
        }
        fs::write(dir.path("ycoding.log"), "oversized").unwrap();
        let policy = Rotation {
            max_bytes: 4,
            ..Rotation::default()
        };
        let mut file = RotatingFile::open(dir.path("ycoding.log"), policy, now).unwrap();
        assert!(!archive(&dir, old, 1).exists());
        assert!(archive(&dir, recent, 1).exists());
        assert!(
            dir.path(&format!("ycoding-other.{old}.001.log.gz"))
                .exists()
        );
        assert!(dir.path("crash.log").exists());
        assert_eq!(read_gzip(archive(&dir, date(now), 1)), "oversized");
        file.write_record(b"new", now).unwrap();
        drop(file);
        let mut file = RotatingFile::open(dir.path("ycoding.log"), policy, now).unwrap();
        file.write_record(b"!", now).unwrap();
        assert_eq!(fs::read_to_string(dir.path("ycoding.log")).unwrap(), "new!");
    }
    #[test]
    fn retention_uses_mtime_as_well_as_filename() {
        let dir = Directory::new();
        let now = SystemTime::now();
        let path = archive(&dir, date(now), 1);
        fs::write(&path, "fixture").unwrap();
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(now - Duration::from_secs(8 * 86400))
            .unwrap();
        RotatingFile::open(dir.path("ycoding.log"), Rotation::default(), now).unwrap();
        assert!(!path.exists());
    }
    fn stage(dir: &Directory, day: NaiveDate, seq: usize, extension: &str) -> PathBuf {
        dir.path(&format!("ycoding.{day}.{seq:03}.log.{extension}"))
    }
    fn mode(path: &Path) -> u32 {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(path).unwrap().permissions().mode() & 0o777
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            0o600
        }
    }
    #[test]
    fn interrupted_rotation_is_recovered_on_open() {
        let dir = Directory::new();
        let now = SystemTime::now();
        let day = date(now);
        fs::write(stage(&dir, day, 1, "stage"), "lost\n").unwrap();
        fs::write(stage(&dir, day, 2, "stage"), "committed\n").unwrap();
        fs::write(stage(&dir, day, 2, "gz"), "garbage").unwrap();
        let committed = stage(&dir, day, 7, "gz");
        let mut encoder = flate2::write::GzEncoder::new(
            File::create(&committed).unwrap(),
            Compression::default(),
        );
        encoder.write_all(b"kept\n").unwrap();
        encoder.finish().unwrap();
        fs::write(stage(&dir, day, 7, "stage"), "kept\n").unwrap();
        fs::write(stage(&dir, day, 3, "stage"), "half\n").unwrap();
        fs::write(stage(&dir, day, 3, "gz.tmp"), "partial").unwrap();
        fs::write(stage(&dir, day, 4, "stage"), "").unwrap();
        fs::write(stage(&dir, day, 4, "gz"), "").unwrap();
        fs::write(stage(&dir, day, 5, "stage"), "zero archive\n").unwrap();
        fs::write(stage(&dir, day, 5, "gz"), "").unwrap();
        fs::write(stage(&dir, day, 6, "gz.tmp"), "orphan").unwrap();
        RotatingFile::open(dir.path("ycoding.log"), Rotation::default(), now).unwrap();
        assert_eq!(read_gzip(archive(&dir, day, 1)), "lost\n");
        assert_eq!(mode(&archive(&dir, day, 1)), 0o600);
        assert_eq!(read_gzip(archive(&dir, day, 2)), "committed\n");
        assert_eq!(read_gzip(archive(&dir, day, 7)), "kept\n");
        assert_eq!(read_gzip(archive(&dir, day, 3)), "half\n");
        assert!(!archive(&dir, day, 4).exists());
        assert_eq!(read_gzip(archive(&dir, day, 5)), "zero archive\n");
        for seq in 1..=7 {
            assert!(!stage(&dir, day, seq, "stage").exists());
            assert!(!stage(&dir, day, seq, "gz.tmp").exists());
        }
    }
    #[test]
    fn stale_writer_follows_rotation_by_another_writer() {
        let dir = Directory::new();
        let now = SystemTime::now();
        let policy = Rotation {
            max_bytes: 8,
            ..Rotation::default()
        };
        let mut first = RotatingFile::open(dir.path("ycoding.log"), policy, now).unwrap();
        let mut second = RotatingFile::open(dir.path("ycoding.log"), policy, now).unwrap();
        first.write_record(b"one\n", now).unwrap();
        first.write_record(b"two\n", now).unwrap();
        first.write_record(b"three\n", now).unwrap();
        second.write_record(b"four\n", now).unwrap();
        first.write_record(b"five\n", now).unwrap();
        let mut content = read_gzip(archive(&dir, date(now), 1));
        content.push_str(&read_gzip(archive(&dir, date(now), 2)));
        content.push_str(&fs::read_to_string(dir.path("ycoding.log")).unwrap());
        for entry in fs::read_dir(&dir.0).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if name.ends_with(".log.gz")
                && !name.ends_with(".001.log.gz")
                && !name.ends_with(".002.log.gz")
            {
                content.push_str(&read_gzip(dir.path(&name)));
            }
        }
        let mut lines = content.lines().collect::<Vec<_>>();
        lines.sort();
        assert_eq!(lines, ["five", "four", "one", "three", "two"]);
    }
    #[test]
    fn total_budget_prunes_oldest_archives_first() {
        let dir = Directory::new();
        let now = SystemTime::now();
        let policy = Rotation {
            max_bytes: 64,
            max_total_bytes: 200,
            ..Rotation::default()
        };
        let mut file = RotatingFile::open(dir.path("ycoding.log"), policy, now).unwrap();
        for index in 0..40 {
            let record = format!("{index:02} {}\n", "x".repeat(60));
            file.write_record(record.as_bytes(), now).unwrap();
        }
        let mut archives = fs::read_dir(&dir.0)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".log.gz"))
            .map(|entry| (entry.file_name(), entry.metadata().unwrap().len()))
            .collect::<Vec<_>>();
        archives.sort();
        assert!(!archives.is_empty() && archives.len() < 39);
        assert!(archives.iter().map(|entry| entry.1).sum::<u64>() <= 200);
        assert!(!archive(&dir, date(now), 1).exists());
        assert!(archive(&dir, date(now), 39).exists());
    }
    #[test]
    #[ignore = "sustained same-day diagnostic rotation at the production disk budget"]
    fn sustained_rotation_stays_within_the_production_archive_budget() {
        let dir = Directory::new();
        let now = SystemTime::now();
        let path = dir.path("ycoding.log");
        let mut file = RotatingFile::open(path.clone(), Rotation::default(), now).unwrap();
        let mut state = 0xcab4_af03_1cab_2942u64;
        let mut record = vec![0; 16 * 1024];
        let last = record.len() - 1;
        let records_per_archive = DEFAULT_MAX_BYTES as usize / record.len();
        let mut unpruned = 0;
        for index in 0..40 * records_per_archive {
            for byte in &mut record[..last] {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *byte = 32 + (state % 95) as u8;
            }
            record[last] = b'\n';
            file.write_record(&record, now).unwrap();
            if index > 0 && index.is_multiple_of(records_per_archive) {
                unpruned += fs::metadata(archive(&dir, date(now), index / records_per_archive))
                    .unwrap()
                    .len();
            }
        }
        let retained = fs::read_dir(&dir.0)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "gz"))
            .map(|entry| entry.metadata().unwrap().len())
            .sum::<u64>();
        println!("same-day gzip archives: produced={unpruned} retained={retained}");
        assert!(unpruned > DEFAULT_MAX_TOTAL_BYTES);
        assert!(retained <= DEFAULT_MAX_TOTAL_BYTES);
        assert_eq!(fs::metadata(path).unwrap().len(), DEFAULT_MAX_BYTES);
    }

    #[test]
    fn record_larger_than_max_bytes_is_kept_whole() {
        let dir = Directory::new();
        let now = SystemTime::now();
        let policy = Rotation {
            max_bytes: 4,
            ..Rotation::default()
        };
        let mut file = RotatingFile::open(dir.path("ycoding.log"), policy, now).unwrap();
        file.write_record(b"oversized-one\n", now).unwrap();
        file.write_record(b"oversized-two\n", now).unwrap();
        assert_eq!(read_gzip(archive(&dir, date(now), 1)), "oversized-one\n");
        assert_eq!(
            fs::read_to_string(dir.path("ycoding.log")).unwrap(),
            "oversized-two\n"
        );
    }
}
