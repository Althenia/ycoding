#[cfg(unix)]
pub mod signals;

use std::{
    collections::hash_map::RandomState,
    ffi::OsStr,
    fs::{self, OpenOptions},
    hash::{BuildHasher, Hasher},
    io::{self, Read, Write},
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, ThreadId},
    time::{SystemTime, UNIX_EPOCH},
};

pub const FILE: &str = "crash.log";
pub const LIMIT: usize = 16 * 1024;
const TOKEN: usize = 64;

static INSTALLED: OnceLock<Arc<Recorder>> = OnceLock::new();

pub fn install(component: &'static str, build: &str, channel: &str) -> bool {
    let environment = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let home = environment("HOME").or_else(|| environment("USERPROFILE"));
    let directory = log_directory(
        channel,
        environment("XDG_DATA_HOME").as_deref(),
        home.as_deref(),
    );
    install_recorder(Recorder::new(
        directory,
        component,
        build,
        channel,
        thread::current().id(),
    ))
}

pub fn correlate(run: &str) {
    if let Some(recorder) = INSTALLED.get() {
        recorder.correlate(run);
    }
}

pub fn log_directory(
    channel: &str,
    data_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    let beta = channel == "beta";
    if let Some(data) = data_home
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Some(
            data.join(if beta { "ycoding-beta" } else { "ycoding" })
                .join("log"),
        );
    }
    let home = home.map(PathBuf::from).filter(|path| path.is_absolute())?;
    Some(home.join(if beta {
        ".ycoding/beta/data/log"
    } else {
        ".ycoding/data/log"
    }))
}

#[cfg(unix)]
pub fn ensure_private_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(path)?;
    // SAFETY: geteuid has no arguments and queries the effective process identity.
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "log directory must be owned by the current user and inaccessible to group and other users",
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn ensure_private_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}

pub struct Recorder {
    directory: Option<PathBuf>,
    component: &'static str,
    build: String,
    channel: String,
    run: Mutex<String>,
    main: ThreadId,
    recorded: AtomicBool,
}

impl Recorder {
    pub fn new(
        directory: Option<PathBuf>,
        component: &'static str,
        build: &str,
        channel: &str,
        main: ThreadId,
    ) -> Self {
        Self {
            directory,
            component,
            build: token(build),
            channel: token(channel),
            run: Mutex::new(random_run()),
            main,
            recorded: AtomicBool::new(false),
        }
    }

    pub fn correlate(&self, run: &str) {
        *self.run.lock().unwrap_or_else(PoisonError::into_inner) = token(run);
    }

    pub fn record_panic(&self, thread: ThreadId, now: SystemTime) -> bool {
        if thread != self.main || self.recorded.swap(true, Ordering::AcqRel) {
            return false;
        }
        let Some(directory) = &self.directory else {
            return false;
        };
        let run = self.run.lock().unwrap_or_else(PoisonError::into_inner);
        let line = format!(
            "timestamp={} level=ERROR run={} message=\"fatal panic\" component={} category=panic channel={} build={} pid={}\n",
            timestamp(now),
            *run,
            token(self.component),
            self.channel,
            self.build,
            std::process::id(),
        );
        drop(run);
        append(directory, &line).is_ok()
    }
}

fn install_recorder(recorder: Recorder) -> bool {
    let recorder = Arc::new(recorder);
    if INSTALLED.set(recorder.clone()).is_err() {
        return false;
    }
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
            recorder.record_panic(thread::current().id(), SystemTime::now())
        }));
        previous(info);
    }));
    true
}

fn append(directory: &Path, line: &str) -> io::Result<()> {
    ensure_private_directory(directory)?;
    let path = directory.join(FILE);
    let existing = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => Some(metadata.len()),
        Ok(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "not a file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if existing.is_some_and(|length| length as usize + line.len() > LIMIT) {
        return rewrite(directory, &path, line);
    }
    let mut file = private_options().append(true).open(&path)?;
    set_private(&file)?;
    file.write_all(line.as_bytes())
}

fn rewrite(directory: &Path, path: &Path, line: &str) -> io::Result<()> {
    let mut previous = Vec::new();
    let mut read = OpenOptions::new();
    read.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        read.custom_flags(libc::O_NOFOLLOW);
    }
    read.open(path)?
        .take(LIMIT as u64 * 2 + 1)
        .read_to_end(&mut previous)?;
    let retained = retain(&previous, line);
    let temporary = directory.join(format!("{FILE}.{}.tmp", std::process::id()));
    let written = (|| {
        let mut file = private_options().truncate(true).open(&temporary)?;
        set_private(&file)?;
        file.write_all(retained.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

fn retain(previous: &[u8], line: &str) -> String {
    let previous = if previous.len() > LIMIT * 2 {
        ""
    } else {
        std::str::from_utf8(previous).unwrap_or("")
    };
    let mut kept = Vec::new();
    let mut size = line.len();
    for record in previous.split_inclusive('\n').rev() {
        if !record.ends_with('\n') || !record.starts_with("timestamp=") {
            continue;
        }
        if size + record.len() > LIMIT / 2 {
            break;
        }
        size += record.len();
        kept.push(record);
    }
    kept.reverse();
    kept.concat() + line
}

fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.create(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options
}

fn set_private(file: &fs::File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}

fn token(value: &str) -> String {
    if !value.is_empty()
        && value.len() <= TOKEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-'))
    {
        value.to_owned()
    } else {
        "unknown".to_owned()
    }
}

fn random_run() -> String {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u32(std::process::id());
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    format!("{:08x}", hasher.finish() as u32)
}

pub fn timestamp(time: SystemTime) -> String {
    let elapsed = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = elapsed.as_secs() as i64;
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60,
        elapsed.subsec_millis(),
    )
}
