use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

pub const FILE: &str = ".ycoding-update-record.json";
pub const SCHEMA: u32 = 1;
const LIMIT: u64 = 4096;
const STALE_AFTER_MS: u64 = 15 * 60 * 1000;

pub const LOCK_FILE: &str = ".ycoding-update-record.lock";
const LOCK_WAIT: Duration = Duration::from_secs(1);

thread_local! {
    static GAVE_UP: Cell<bool> = const { Cell::new(false) };
}

fn lock(directory: &Path) -> Option<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(directory.join(LOCK_FILE)).ok()?;
    let wait = if GAVE_UP.get() {
        Duration::ZERO
    } else {
        LOCK_WAIT
    };
    let deadline = Instant::now() + wait;
    loop {
        if file.try_lock().is_ok() {
            GAVE_UP.set(false);
            return Some(file);
        }
        if Instant::now() >= deadline {
            GAVE_UP.set(true);
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn directory(home: &Path) -> PathBuf {
    home.join(".ycoding/bin")
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Installed,
    Failed,
    RolledBack,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    pub schema: u32,
    pub last_checked_at: Option<u64>,
    pub available: Option<String>,
    pub stage: Option<String>,
    pub progress_percent: Option<u8>,
    pub progress_at: Option<u64>,
    pub result: Option<Outcome>,
    pub version: Option<String>,
    pub reason: Option<String>,
    pub result_at: Option<u64>,
}

impl Record {
    pub fn read(directory: &Path) -> Option<Self> {
        let path = directory.join(FILE);
        if !std::fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let mut text = String::new();
        std::fs::File::open(path)
            .ok()?
            .take(LIMIT)
            .read_to_string(&mut text)
            .ok()?;
        serde_json::from_str::<Self>(&text)
            .ok()
            .filter(|record| record.schema == SCHEMA)
    }

    pub fn change(directory: &Path, change: impl FnOnce(&mut Self)) {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let Some(_lock) = lock(directory) else {
            return;
        };
        let mut record = Self::read(directory).unwrap_or_default();
        record.schema = SCHEMA;
        change(&mut record);
        let temporary = directory.join(format!(
            "{FILE}.{}.{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let written = serde_json::to_vec(&record)
            .map_err(std::io::Error::other)
            .and_then(|bytes| options.open(&temporary)?.write_all(&bytes))
            .and_then(|()| std::fs::rename(&temporary, directory.join(FILE)));
        if written.is_err() {
            let _ = std::fs::remove_file(temporary);
        }
    }

    pub fn checked(directory: &Path, available: Option<&str>) {
        Self::change(directory, |record| {
            record.last_checked_at = Some(now_ms());
            record.available = available.map(str::to_owned);
        });
    }

    pub fn advanced(directory: &Path, stage: &str, percent: Option<u8>) {
        Self::change(directory, |record| {
            record.stage = Some(stage.to_owned());
            record.progress_percent = percent;
            record.progress_at = Some(now_ms());
        });
    }

    pub fn finished(directory: &Path, outcome: Outcome, version: &str) {
        let reason = match outcome {
            Outcome::Installed => None,
            Outcome::Failed => Some("The installer failed"),
            Outcome::RolledBack => Some("The installer failed and restored the previous release"),
        };
        Self::change(directory, |record| {
            record.result = Some(outcome);
            record.version = Some(version.to_owned());
            record.reason = reason.map(str::to_owned);
            record.result_at = Some(now_ms());
            record.stage = None;
            record.progress_percent = None;
            record.progress_at = None;
        });
    }

    pub fn progress(&self, now: u64) -> Option<u8> {
        if now.saturating_sub(self.progress_at?) > STALE_AFTER_MS {
            return None;
        }
        self.progress_percent.map(|percent| percent.min(100))
    }

    pub fn failure(&self) -> Option<&str> {
        match self.result {
            Some(Outcome::Failed | Outcome::RolledBack) => self.reason.as_deref(),
            _ => None,
        }
    }

    pub fn rolled_back(&self) -> Option<&str> {
        match self.result {
            Some(Outcome::RolledBack) => self.version.as_deref(),
            _ => None,
        }
    }
}
