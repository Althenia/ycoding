use super::{
    Error, Limits, Scope, State,
    bundle::scan,
    canonical,
    format::sha256,
    list_trash,
    reset::{Locations, children, copy, kind},
};
use chrono::{DateTime, Utc};
use ring::{
    digest::{Context, SHA1_FOR_LEGACY_USE_ONLY, SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

const CONTROL: &str = ".cutover";
const POINTER: &str = "pointer";
const ROLLBACK: &str = "memory-rollback";
const LOCKS: &str = ".locks";
const BUN_STALE: Duration = Duration::from_secs(60);
const MEETING_STALE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(25);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Backup,
    Staging,
    Intent,
    Swapped,
    BeforePublish,
    AfterPublish,
}

#[derive(Debug)]
pub struct Interrupted;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    NativeWriterActive,
    BunLeaseHeld,
    BunLeaseOwnerAlive,
    BunLeaseUnverifiable,
    MeetingWriterActive,
    LegacyWriterMayReopen,
    ForeignEntry(String),
    FenceUnavailable(String),
    CutoverRunning,
    SourceChanged,
    BackupMismatch(String),
    StagingMismatch(String),
    Unsupported(String),
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NativeWriterActive => f.write_str("a native writer holds the collection lock"),
            Self::BunLeaseHeld => f.write_str("a Bun writer holds a current lease"),
            Self::BunLeaseOwnerAlive => {
                f.write_str("the owner of an expired Bun lease is still running")
            }
            Self::BunLeaseUnverifiable => {
                f.write_str("the owner of a Bun lease cannot be verified on this host")
            }
            Self::MeetingWriterActive => f.write_str("a Meeting writer holds its write lock"),
            Self::LegacyWriterMayReopen => f.write_str(
                "writers that ship before the cutover contract can reopen this root and no supported lock or marker keeps them out",
            ),
            Self::ForeignEntry(name) => write!(f, "{name} exists and is not owned by this cutover"),
            Self::FenceUnavailable(detail) => write!(f, "the old root cannot be fenced: {detail}"),
            Self::CutoverRunning => f.write_str("another cutover is running"),
            Self::SourceChanged => f.write_str("the source changed during cutover"),
            Self::BackupMismatch(identity) => {
                write!(f, "the rollback copy differs from the source at {identity}")
            }
            Self::StagingMismatch(identity) => {
                write!(
                    f,
                    "the staged generation differs from the source at {identity}"
                )
            }
            Self::Unsupported(entry) => write!(f, "{entry} cannot be migrated"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub root: String,
    pub reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    NothingToMigrate,
    Published { generation: String, digest: String },
    Verified { generation: String, digest: String },
    Refused(Refusal),
}

#[derive(Clone, Debug)]
pub struct Cutover {
    pub locations: Locations,
    pub limits: Limits,
    pub drain: Duration,
    pub now: DateTime<Utc>,
    pub swap: Swap,
}

pub type Swap = fn(&Path, &Path) -> io::Result<()>;

#[cfg(target_os = "macos")]
pub fn exchange(first: &Path, second: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let first = CString::new(first.as_os_str().as_bytes())?;
    let second = CString::new(second.as_os_str().as_bytes())?;
    match unsafe { libc::renamex_np(first.as_ptr(), second.as_ptr(), libc::RENAME_SWAP) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(target_os = "linux")]
pub fn exchange(first: &Path, second: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let first = CString::new(first.as_os_str().as_bytes())?;
    let second = CString::new(second.as_os_str().as_bytes())?;
    let status = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            first.as_ptr(),
            libc::AT_FDCWD,
            second.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    match status {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn exchange(_first: &Path, _second: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub outcome: Outcome,
    pub recovered: Vec<String>,
    pub foreign: Vec<String>,
}

enum Stop {
    Refuse(Refusal),
    Fail(Error),
}

impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Fail(error)
    }
}

impl From<io::Error> for Stop {
    fn from(error: io::Error) -> Self {
        Self::Fail(error.into())
    }
}

fn refuse<T>(root: &str, reason: Reason) -> Result<T, Stop> {
    Err(Stop::Refuse(Refusal {
        root: root.to_owned(),
        reason,
    }))
}

struct Root {
    label: String,
    path: PathBuf,
    scope: Scope,
}

#[derive(Debug)]
struct Pointer {
    generation: String,
    digest: String,
    roots: Vec<String>,
}

fn control(base: &Path) -> PathBuf {
    base.join(CONTROL)
}

fn generation_directory(base: &Path, generation: &str) -> PathBuf {
    control(base).join(format!("gen-{generation}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn read_pointer(base: &Path) -> Result<Option<Pointer>, Error> {
    let bytes = match fs::read(control(base).join(POINTER)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| Error::Unavailable)?;
    let field = |name: &str| value[name].as_str().map(str::to_owned);
    let pointer = Pointer {
        generation: field("generation").ok_or(Error::Unavailable)?,
        digest: field("digest").ok_or(Error::Unavailable)?,
        roots: value["roots"]
            .as_array()
            .ok_or(Error::Unavailable)?
            .iter()
            .map(|root| root.as_str().map(str::to_owned).ok_or(Error::Unavailable))
            .collect::<Result<_, _>>()?,
    };
    if !is_hex(&pointer.generation, 16) || !is_hex(&pointer.digest, 64) {
        return Err(Error::Unavailable);
    }
    Ok(Some(pointer))
}

fn verified_pointer(base: &Path) -> Result<Option<(Pointer, PathBuf)>, Error> {
    let Some(pointer) = read_pointer(base)? else {
        return Ok(None);
    };
    let directory = generation_directory(base, &pointer.generation);
    for path in std::iter::once(directory.clone())
        .chain(pointer.roots.iter().map(|root| directory.join(root)))
    {
        if !fs::symlink_metadata(&path)?.is_dir() {
            return Err(Error::Unavailable);
        }
    }
    Ok(Some((pointer, directory)))
}

pub fn published(base: &Path) -> Result<Option<PathBuf>, Error> {
    Ok(verified_pointer(base)?.map(|(_, directory)| directory))
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    fs::File::open(path)?.sync_all()?;
    // Windows cannot open a directory as a flushable file; NTFS journals the rename metadata.
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn sync_tree(path: &Path) -> Result<(), Error> {
    if fs::symlink_metadata(path)?.is_dir() {
        for child in children(path)? {
            sync_tree(&child)?;
        }
        sync_directory(path)?;
    }
    Ok(())
}

fn writable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = fs::symlink_metadata(path) else {
            return;
        };
        if meta.is_symlink() {
            return;
        }
        let _ = fs::set_permissions(
            path,
            fs::Permissions::from_mode(meta.permissions().mode() | 0o700),
        );
        if meta.is_dir() {
            for child in children(path).unwrap_or_default() {
                writable(&child);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn remove_tree(path: &Path) -> Result<(), Error> {
    if kind(path)?.is_some() {
        writable(path);
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn seal(path: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::symlink_metadata(path)?;
        if meta.is_dir() {
            for child in children(path)? {
                seal(&child)?;
            }
        }
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(sealed_mode(meta.permissions().mode())),
        )?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn sealed_mode(mode: u32) -> u32 {
    mode & !0o222
}

fn sealed_entry(value: &str) -> String {
    let mut parts = value.splitn(3, ' ');
    let kind = parts.next().unwrap_or_default();
    let mode = parts
        .next()
        .and_then(|mode| u32::from_str_radix(mode, 8).ok())
        .map(sealed_mode)
        .unwrap_or_default();
    match parts.next() {
        Some(digest) => format!("{kind} {mode:o} {digest}"),
        None => format!("{kind} {mode:o}"),
    }
}

fn mode(meta: &fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

fn file_digest(path: &Path) -> Result<String, Error> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::UnsafePath);
    }
    let mut context = Context::new(&SHA256);
    let mut buffer = [0u8; 65536];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hex(context.finish().as_ref()));
        }
        context.update(&buffer[..count]);
    }
}

fn walk(root: &Path, directory: &Path, files: &mut BTreeMap<String, String>) -> Result<(), Error> {
    for child in children(directory)? {
        if directory == root && child.file_name().is_some_and(|name| name == LOCKS) {
            continue;
        }
        let meta = fs::symlink_metadata(&child)?;
        let relative = child
            .strip_prefix(root)
            .map_err(|_| Error::UnsafePath)?
            .to_string_lossy()
            .into_owned();
        if meta.is_dir() {
            files.insert(relative, format!("dir {:o}", mode(&meta)));
            walk(root, &child, files)?;
        } else if meta.is_file() {
            files.insert(
                relative,
                format!("file {:o} {}", mode(&meta), file_digest(&child)?),
            );
        } else {
            return Err(Error::UnsafePath);
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct RootManifest {
    files: BTreeMap<String, String>,
    concepts: BTreeMap<String, String>,
    exceptions: BTreeMap<String, String>,
    edges: BTreeSet<String>,
    receipts: BTreeSet<String>,
}

fn manifest(
    root: &Root,
    directory: &Path,
    limits: &Limits,
    now: DateTime<Utc>,
) -> Result<RootManifest, Error> {
    let mut files = BTreeMap::new();
    walk(directory, directory, &mut files)?;
    let state = State {
        enabled: true,
        scope: root.scope,
        directory: directory.to_path_buf(),
        base: directory.to_path_buf(),
        root: directory.to_path_buf(),
        knowledge_root: directory.to_path_buf(),
        repository: None,
        limits: limits.clone(),
    };
    let bundle = scan(&state, now)?;
    let concepts = bundle
        .concepts
        .iter()
        .map(|concept| (concept.summary.id.clone(), concept.summary.digest.clone()))
        .collect();
    let mut exceptions = BTreeMap::new();
    for warning in &bundle.warnings {
        if warning.code == "unterminated-frontmatter" {
            exceptions.insert(
                warning.id.clone(),
                file_digest(&directory.join(format!("{}.md", warning.id)))?,
            );
        }
    }
    let edges = bundle
        .edges
        .iter()
        .flat_map(|(from, targets)| targets.iter().map(move |to| format!("{from}->{to}")))
        .collect();
    let receipts = list_trash(&state)?
        .entries
        .into_iter()
        .map(|entry| format!("{}:{}:{}", entry.id, entry.trash_id, entry.digest))
        .collect();
    Ok(RootManifest {
        files,
        concepts,
        exceptions,
        edges,
        receipts,
    })
}

fn difference(expected: &RootManifest, actual: &RootManifest) -> Option<String> {
    let keys = expected
        .files
        .keys()
        .chain(actual.files.keys())
        .collect::<BTreeSet<_>>();
    if let Some(key) = keys
        .into_iter()
        .find(|key| expected.files.get(*key) != actual.files.get(*key))
    {
        return Some(key.clone());
    }
    for (left, right) in [
        (&expected.concepts, &actual.concepts),
        (&expected.exceptions, &actual.exceptions),
    ] {
        let keys = left.keys().chain(right.keys()).collect::<BTreeSet<_>>();
        if let Some(key) = keys
            .into_iter()
            .find(|key| left.get(*key) != right.get(*key))
        {
            return Some(key.clone());
        }
    }
    for (left, right) in [
        (&expected.edges, &actual.edges),
        (&expected.receipts, &actual.receipts),
    ] {
        if let Some(entry) = left.symmetric_difference(right).next() {
            return Some(entry.clone());
        }
    }
    None
}

struct Snapshot {
    roots: BTreeMap<String, RootManifest>,
}

impl Snapshot {
    fn read(
        roots: &[Root],
        directory: impl Fn(&Root) -> PathBuf,
        limits: &Limits,
        now: DateTime<Utc>,
    ) -> Result<Self, Stop> {
        let mut found = BTreeMap::new();
        for root in roots {
            let item =
                manifest(root, &directory(root), limits, now).map_err(|error| match error {
                    Error::UnsafePath | Error::TooLarge => Stop::Refuse(Refusal {
                        root: root.label.clone(),
                        reason: Reason::Unsupported(root.label.clone()),
                    }),
                    other => Stop::Fail(other),
                })?;
            found.insert(root.label.clone(), item);
        }
        Ok(Self { roots: found })
    }

    fn sealed(&self) -> Self {
        Self {
            roots: self
                .roots
                .iter()
                .map(|(label, root)| {
                    (
                        label.clone(),
                        RootManifest {
                            files: root
                                .files
                                .iter()
                                .map(|(path, value)| (path.clone(), sealed_entry(value)))
                                .collect(),
                            concepts: root.concepts.clone(),
                            exceptions: root.exceptions.clone(),
                            edges: root.edges.clone(),
                            receipts: root.receipts.clone(),
                        },
                    )
                })
                .collect(),
        }
    }

    fn digest(&self) -> String {
        let mut text = Vec::new();
        for (label, root) in &self.roots {
            text.extend_from_slice(label.as_bytes());
            text.push(0);
            for (path, value) in &root.files {
                text.extend_from_slice(path.as_bytes());
                text.push(0);
                text.extend_from_slice(value.as_bytes());
                text.push(b'\n');
            }
        }
        sha256(text)
    }

    fn compare(&self, other: &Self) -> Option<(String, String)> {
        for (label, expected) in &self.roots {
            match other.roots.get(label) {
                None => return Some((label.clone(), label.clone())),
                Some(actual) => {
                    if let Some(identity) = difference(expected, actual) {
                        return Some((label.clone(), identity));
                    }
                }
            }
        }
        other
            .roots
            .keys()
            .find(|label| !self.roots.contains_key(*label))
            .map(|label| (label.clone(), label.clone()))
    }
}

fn discover(base: &Path) -> Result<Vec<Root>, Stop> {
    let mut roots = Vec::new();
    let knowledge = base.join("knowledge");
    match kind(&knowledge)? {
        None => {}
        Some(meta) if meta.is_dir() => roots.push(Root {
            label: "knowledge".into(),
            path: knowledge,
            scope: Scope::Knowledge,
        }),
        Some(_) => return refuse("knowledge", Reason::Unsupported("knowledge".into())),
    }
    let repositories = base.join("repository");
    match kind(&repositories)? {
        None => {}
        Some(meta) if meta.is_dir() => {
            for entry in children(&repositories)? {
                let name = entry
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or(Error::UnsafePath)?
                    .to_owned();
                let label = format!("repository/{name}");
                let valid = name
                    .strip_prefix("repo_")
                    .is_some_and(|hash| is_hex(hash, 64))
                    && kind(&entry)?.is_some_and(|meta| meta.is_dir());
                if !valid {
                    return refuse(&label, Reason::Unsupported(label.clone()));
                }
                roots.push(Root {
                    label,
                    path: entry,
                    scope: Scope::Repository,
                });
            }
        }
        Some(_) => return refuse("repository", Reason::Unsupported("repository".into())),
    }
    Ok(roots)
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    unsafe {
        libc::kill(pid, 0) == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{ERROR_ACCESS_DENIED, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    if pid == 0 {
        return false;
    }
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        // Like EPERM from kill(pid, 0), a denied handle means another user's process exists.
        return io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32);
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) != WAIT_OBJECT_0 }
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut buffer = [0u8; 256];
    if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0 {
        return None;
    }
    let end = buffer.iter().position(|byte| *byte == 0)?;
    String::from_utf8(buffer[..end].to_vec()).ok()
}

#[cfg(not(unix))]
fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

fn age(path: &Path) -> Option<Duration> {
    fs::symlink_metadata(path)
        .ok()?
        .modified()
        .ok()
        .map(|modified| {
            SystemTime::now()
                .duration_since(modified)
                .unwrap_or_default()
        })
}

fn token() -> Result<String, Error> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Unavailable)?;
    Ok(hex(&bytes))
}

fn private_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn private_file(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

enum Held {
    Native(fs::File),
    Bun { directory: PathBuf, token: String },
    Meeting { path: PathBuf, owner: String },
}

impl Drop for Held {
    fn drop(&mut self) {
        match self {
            Self::Native(file) => {
                let _ = file.unlock();
            }
            Self::Bun { directory, token } => {
                let owned = fs::read(directory.join("meta.json"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .is_some_and(|meta| meta["token"].as_str() == Some(token.as_str()));
                if owned {
                    let _ = fs::remove_dir_all(directory);
                }
            }
            Self::Meeting { path, owner } => {
                if fs::read_to_string(&path).is_ok_and(|text| text.trim() == owner.as_str()) {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}

impl Held {
    fn relocate(&mut self, from: &Path, to: &Path) {
        let path = match self {
            Self::Native(_) => return,
            Self::Bun { directory, .. } => directory,
            Self::Meeting { path, .. } => path,
        };
        if let Ok(rest) = path.strip_prefix(from) {
            *path = to.join(rest);
        }
    }
}

enum Attempt {
    Held(Held),
    Blocked(Reason, bool),
}

fn hold_native(root: &Path) -> Result<Attempt, Error> {
    private_directory(&root.join(LOCKS))?;
    let target = root.join(LOCKS).join("collection.lock");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(&target)?;
    if !file.metadata()?.is_file() {
        return Err(Error::UnsafePath);
    }
    match file.try_lock() {
        Ok(()) => Ok(Attempt::Held(Held::Native(file))),
        Err(fs::TryLockError::WouldBlock) => Ok(Attempt::Blocked(Reason::NativeWriterActive, true)),
        Err(fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

fn hold_bun(root: &Path) -> Result<Attempt, Error> {
    let locks = root.join(LOCKS);
    let name = hex(digest(
        &SHA1_FOR_LEGACY_USE_ONLY,
        root.to_str().ok_or(Error::UnsafePath)?.as_bytes(),
    )
    .as_ref());
    let ours = locks.join(format!("{name}.lock"));
    for lease in children(&locks)? {
        let is_lease = lease
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".lock"))
            && kind(&lease)?.is_some_and(|meta| meta.is_dir());
        if !is_lease {
            continue;
        }
        let heartbeat = ["heartbeat", "meta.json"]
            .iter()
            .find_map(|file| age(&lease.join(file)))
            .or_else(|| age(&lease));
        let meta = fs::read(lease.join("meta.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        let owner = meta
            .as_ref()
            .and_then(|meta| Some((meta["pid"].as_u64()?, meta["hostname"].as_str()?.to_owned())));
        let local = hostname();
        match owner {
            Some((pid, host)) if Some(&host) == local.as_ref() => {
                if alive(u32::try_from(pid).unwrap_or(0)) {
                    let reason = if heartbeat.is_some_and(|age| age <= BUN_STALE) {
                        Reason::BunLeaseHeld
                    } else {
                        Reason::BunLeaseOwnerAlive
                    };
                    return Ok(Attempt::Blocked(
                        reason,
                        heartbeat.is_some_and(|age| age <= BUN_STALE),
                    ));
                }
            }
            _ => return Ok(Attempt::Blocked(Reason::BunLeaseUnverifiable, false)),
        }
        fs::remove_dir_all(&lease)?;
    }
    match fs::DirBuilder::new().create(&ours) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Ok(Attempt::Blocked(Reason::BunLeaseHeld, true));
        }
        Err(error) => return Err(error.into()),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ours, fs::Permissions::from_mode(0o700))?;
    }
    let token = token()?;
    private_file(&ours.join("heartbeat"))?;
    let meta = serde_json::json!({
        "token": token,
        "pid": std::process::id(),
        "hostname": hostname().unwrap_or_default(),
        "createdAt": Utc::now().to_rfc3339(),
    });
    private_file(&ours.join("meta.json"))?.write_all(meta.to_string().as_bytes())?;
    Ok(Attempt::Held(Held::Bun {
        directory: ours,
        token,
    }))
}

fn hold_meeting(root: &Path) -> Result<Attempt, Error> {
    let path = root.join(LOCKS).join("meeting-write.lock");
    let owner = std::process::id().to_string();
    loop {
        match private_file(&path) {
            Ok(mut file) => {
                file.write_all(format!("{owner}\n").as_bytes())?;
                return Ok(Attempt::Held(Held::Meeting { path, owner }));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let holder = fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| text.trim().parse::<u32>().ok());
                let settled = age(&path).is_some_and(|age| age >= MEETING_STALE);
                if holder.is_some_and(alive) || !settled {
                    return Ok(Attempt::Blocked(Reason::MeetingWriterActive, true));
                }
                match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
}

struct Fence {
    held: Vec<Held>,
    _guard: fs::File,
}

impl Fence {
    fn touch(&self) {
        let now = SystemTime::now();
        for held in &self.held {
            if let Held::Bun { directory, .. } = held
                && let Ok(file) = fs::OpenOptions::new()
                    .write(true)
                    .open(directory.join("heartbeat"))
            {
                let _ = file.set_modified(now);
            }
        }
    }
}

fn acquire(roots: &[Root], drain: Duration, fence: &mut Fence) -> Result<(), Stop> {
    for root in roots {
        for hold in [hold_native, hold_bun, hold_meeting] {
            let started = Instant::now();
            loop {
                match hold(&root.path)? {
                    Attempt::Held(held) => {
                        fence.held.push(held);
                        break;
                    }
                    Attempt::Blocked(reason, retry) => {
                        if !retry || started.elapsed() >= drain {
                            return refuse(&root.label, reason);
                        }
                        std::thread::sleep(POLL);
                    }
                }
            }
        }
    }
    Ok(())
}

fn rollback_directory(locations: &Locations) -> Result<PathBuf, Error> {
    let directory = locations.data.join(ROLLBACK);
    if directory.starts_with(&locations.base) || locations.base.starts_with(&directory) {
        return Err(Error::UnsafePath);
    }
    Ok(directory)
}

fn copy_roots(roots: &[Root], destination: &Path) -> Result<(), Error> {
    for root in roots {
        let target = destination.join(&root.label);
        private_directory(target.parent().ok_or(Error::UnsafePath)?)?;
        fs::create_dir(&target)?;
        for child in children(&root.path)? {
            if child.file_name().is_some_and(|name| name == LOCKS) {
                continue;
            }
            copy(
                &child,
                &target.join(child.file_name().ok_or(Error::UnsafePath)?),
            )?;
        }
        fs::set_permissions(&target, fs::metadata(&root.path)?.permissions())?;
    }
    sync_tree(destination)
}

fn mismatch(found: Option<(String, String)>, reason: fn(String) -> Reason) -> Result<(), Stop> {
    match found {
        None => Ok(()),
        Some((root, identity)) => refuse(&root, reason(identity)),
    }
}

const JOURNAL: &str = "journal";
const OWNER: &str = ".owner";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Control,
    Rollback,
}

impl Place {
    fn tag(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Rollback => "rollback",
        }
    }

    fn parse(tag: &str) -> Option<Self> {
        match tag {
            "control" => Some(Self::Control),
            "rollback" => Some(Self::Rollback),
            _ => None,
        }
    }
}

struct Directories {
    base: PathBuf,
    rollback: PathBuf,
}

impl Directories {
    fn parent(&self, place: Place) -> PathBuf {
        match place {
            Place::Control => control(&self.base),
            Place::Rollback => self.rollback.clone(),
        }
    }

    fn path(&self, place: Place, name: &str) -> PathBuf {
        self.parent(place).join(name)
    }
}

type Live = BTreeSet<(Place, String, String)>;

#[derive(Default)]
struct Report {
    recovered: Vec<String>,
    foreign: BTreeSet<String>,
}

fn journal_append(base: &Path, value: serde_json::Value) -> Result<(), Error> {
    let path = control(base).join(JOURNAL);
    let created = kind(&path)?.is_none();
    let mut options = fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(&path)?;
    file.write_all(format!("{value}\n").as_bytes())?;
    file.sync_all()?;
    if created {
        sync_directory(&control(base))?;
    }
    Ok(())
}

fn journal_live(base: &Path) -> Result<Live, Error> {
    let text = match fs::read_to_string(control(base).join(JOURNAL)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Live::new()),
        Err(error) => return Err(error.into()),
    };
    let lines = text.lines().collect::<Vec<_>>();
    let mut live = Live::new();
    for (index, line) in lines.iter().enumerate() {
        let value = match serde_json::from_str::<serde_json::Value>(line) {
            Ok(value) => value,
            Err(_) if index + 1 == lines.len() => continue,
            Err(_) => return Err(Error::Unavailable),
        };
        let field = |name: &str| value[name].as_str().map(str::to_owned);
        let (Some(place), Some(nonce)) = (
            field("place").and_then(|tag| Place::parse(&tag)),
            field("nonce"),
        ) else {
            return Err(Error::Unavailable);
        };
        match value["event"].as_str() {
            Some("begin") => {
                live.insert((place, field("name").ok_or(Error::Unavailable)?, nonce));
            }
            Some("promote") => {
                live.insert((place, field("to").ok_or(Error::Unavailable)?, nonce));
            }
            Some("end") => {
                live.remove(&(place, field("name").ok_or(Error::Unavailable)?, nonce));
            }
            _ => return Err(Error::Unavailable),
        }
    }
    Ok(live)
}

fn marker(path: &Path) -> Option<String> {
    if !fs::symlink_metadata(path).ok()?.is_dir() {
        return None;
    }
    fs::read_to_string(path.join(OWNER))
        .ok()
        .map(|text| text.trim().to_owned())
}

fn owned(live: &Live, dirs: &Directories, place: Place, name: &str) -> bool {
    marker(&dirs.path(place, name))
        .is_some_and(|nonce| live.contains(&(place, name.to_owned(), nonce)))
}

struct Claim {
    place: Place,
    name: String,
    nonce: String,
    path: PathBuf,
}

fn claim(
    dirs: &Directories,
    place: Place,
    generation: &str,
    name_for: impl Fn(&str) -> String,
) -> Result<Claim, Error> {
    let nonce = token()?[..16].to_owned();
    let name = name_for(&nonce);
    journal_append(
        &dirs.base,
        serde_json::json!({
            "event": "begin",
            "place": place.tag(),
            "name": name,
            "nonce": nonce,
            "cutover": generation,
            "pid": std::process::id(),
        }),
    )?;
    let path = dirs.path(place, &name);
    private_directory(&path)?;
    private_file(&path.join(OWNER))?.write_all(nonce.as_bytes())?;
    Ok(Claim {
        place,
        name,
        nonce,
        path,
    })
}

fn finish(
    dirs: &Directories,
    place: Place,
    name: &str,
    nonce: &str,
    how: &str,
) -> Result<(), Error> {
    journal_append(
        &dirs.base,
        serde_json::json!({
            "event": "end",
            "place": place.tag(),
            "name": name,
            "nonce": nonce,
            "how": how,
        }),
    )
}

fn forget(dirs: &Directories, place: Place, name: &str, how: &str) -> Result<(), Error> {
    for (live_place, live_name, nonce) in journal_live(&dirs.base)? {
        if live_place == place && live_name == name {
            finish(dirs, place, name, &nonce, how)?;
        }
    }
    Ok(())
}

fn sweep(dirs: &Directories, report: &mut Report) -> Result<(), Error> {
    for (place, name, nonce) in journal_live(&dirs.base)? {
        let path = dirs.path(place, &name);
        match kind(&path)? {
            None => finish(dirs, place, &name, &nonce, "missing")?,
            Some(_) if marker(&path).as_deref() == Some(nonce.as_str()) => {
                if name.starts_with("gen-") {
                    continue;
                }
                remove_tree(&path)?;
                finish(dirs, place, &name, &nonce, "discarded")?;
                report.recovered.push(format!("{}/{name}", place.tag()));
            }
            Some(_) => {
                report.foreign.insert(format!("{}/{name}", place.tag()));
            }
        }
    }
    let live = journal_live(&dirs.base)?;
    for place in [Place::Control, Place::Rollback] {
        let parent = dirs.parent(place);
        if kind(&parent)?.is_none() {
            continue;
        }
        for entry in children(&parent)? {
            let Some(name) = entry.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let pattern = match place {
                Place::Control => name.starts_with("staging-") || name.starts_with("gen-"),
                Place::Rollback => name.ends_with(".partial"),
            };
            if pattern && !owned(&live, dirs, place, name) {
                report.foreign.insert(format!("{}/{name}", place.tag()));
            }
        }
    }
    Ok(())
}

const INTENT: &str = "intent";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    dev: u64,
    ino: u64,
}

#[cfg(unix)]
fn identity(path: &Path) -> Result<Option<Identity>, Error> {
    use std::os::unix::fs::MetadataExt;
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(Identity {
            dev: meta.dev(),
            ino: meta.ino(),
        })),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(windows)]
fn identity(path: &Path) -> Result<Option<Identity>, Error> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, GetFileInformationByHandle,
    };
    // Backup semantics open a directory; the reparse-point flag identifies a link itself, as
    // `symlink_metadata` does on Unix.
    let file = match fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(Some(Identity {
        dev: u64::from(info.dwVolumeSerialNumber),
        ino: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    }))
}

fn is_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

#[derive(Clone, Debug)]
struct Placement {
    label: String,
    origin: PathBuf,
    retained: PathBuf,
    root: Identity,
    standin: Option<Identity>,
}

#[derive(Clone, Debug)]
struct Intent {
    nonce: String,
    generation: String,
    digest: String,
    placements: Vec<Placement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Position {
    Before,
    After,
    Restored,
    Unexpected,
}

fn identity_json(identity: &Identity) -> serde_json::Value {
    serde_json::json!({ "dev": identity.dev, "ino": identity.ino })
}

fn identity_value(value: &serde_json::Value) -> Option<Identity> {
    Some(Identity {
        dev: value["dev"].as_u64()?,
        ino: value["ino"].as_u64()?,
    })
}

impl Intent {
    fn standin_text(&self) -> String {
        format!("ycoding memory cutover fence {}\n", self.nonce)
    }

    fn encode(&self) -> serde_json::Value {
        serde_json::json!({
            "nonce": self.nonce,
            "generation": self.generation,
            "digest": self.digest,
            "placements": self.placements.iter().map(|placement| serde_json::json!({
                "label": placement.label,
                "origin": placement.origin,
                "retained": placement.retained,
                "root": identity_json(&placement.root),
                "standin": placement.standin.as_ref().map(identity_json),
            })).collect::<Vec<_>>(),
        })
    }

    fn decode(value: &serde_json::Value) -> Option<Self> {
        let text = |name: &str| value[name].as_str().map(str::to_owned);
        let placements = value["placements"]
            .as_array()?
            .iter()
            .map(|placement| {
                Some(Placement {
                    label: placement["label"].as_str()?.to_owned(),
                    origin: PathBuf::from(placement["origin"].as_str()?),
                    retained: PathBuf::from(placement["retained"].as_str()?),
                    root: identity_value(&placement["root"])?,
                    standin: match &placement["standin"] {
                        serde_json::Value::Null => None,
                        other => Some(identity_value(other)?),
                    },
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            nonce: text("nonce")?,
            generation: text("generation")?,
            digest: text("digest")?,
            placements,
        })
    }
}

impl Placement {
    fn position(&self) -> Result<Position, Error> {
        let origin = identity(&self.origin)?;
        let retained = identity(&self.retained)?;
        let Some(standin) = &self.standin else {
            return Ok(Position::Unexpected);
        };
        Ok(match (origin, retained) {
            (Some(origin), Some(retained))
                if origin == self.root
                    && retained == *standin
                    && is_directory(&self.origin)
                    && !is_directory(&self.retained) =>
            {
                Position::Before
            }
            (Some(origin), Some(retained))
                if origin == *standin
                    && retained == self.root
                    && !is_directory(&self.origin)
                    && is_directory(&self.retained) =>
            {
                Position::After
            }
            (Some(origin), None) if origin == self.root && is_directory(&self.origin) => {
                Position::Restored
            }
            _ => Position::Unexpected,
        })
    }
}

fn read_intent(base: &Path) -> Result<Option<Intent>, Error> {
    let bytes = match fs::read(control(base).join(INTENT)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| Error::Unavailable)?;
    Intent::decode(&value).map(Some).ok_or(Error::Unavailable)
}

fn write_intent(base: &Path, intent: &Intent) -> Result<(), Error> {
    let temporary = control(base).join(".intent.tmp");
    match fs::remove_file(&temporary) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let mut file = private_file(&temporary)?;
    file.write_all(format!("{}\n", intent.encode()).as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, control(base).join(INTENT))?;
    sync_directory(&control(base))?;
    Ok(())
}

fn remove_intent(base: &Path) -> Result<(), Error> {
    match fs::remove_file(control(base).join(INTENT)) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    sync_directory(&control(base))?;
    Ok(())
}

fn swap_stop(label: &str, error: io::Error) -> Stop {
    #[cfg(unix)]
    let (crosses, unsupported) = (
        error.raw_os_error() == Some(libc::EXDEV),
        matches!(
            error.raw_os_error(),
            Some(libc::ENOTSUP | libc::EINVAL | libc::ENOSYS)
        ),
    );
    // Windows reports ERROR_NOT_SAME_DEVICE as `CrossesDevices` and ERROR_INVALID_PARAMETER as
    // `InvalidInput`; ERROR_NOT_SUPPORTED and the missing exchange report `Unsupported` below.
    #[cfg(not(unix))]
    let (crosses, unsupported) = (
        error.kind() == io::ErrorKind::CrossesDevices,
        error.kind() == io::ErrorKind::InvalidInput,
    );
    let reason = if crosses {
        Reason::FenceUnavailable(
            "the retained location is on another filesystem than the root".into(),
        )
    } else if unsupported || error.kind() == io::ErrorKind::Unsupported {
        Reason::LegacyWriterMayReopen
    } else {
        return Stop::Fail(error.into());
    };
    Stop::Refuse(Refusal {
        root: label.to_owned(),
        reason,
    })
}

fn sync_parent(path: &Path) -> io::Result<()> {
    sync_directory(path.parent().ok_or(io::ErrorKind::InvalidInput)?)
}

struct Fenced {
    roots: Vec<Root>,
    source: Snapshot,
    digest: String,
    generation: String,
    intent: Intent,
}

fn scope_of(label: &str) -> Scope {
    if label == "knowledge" {
        Scope::Knowledge
    } else {
        Scope::Repository
    }
}

impl Cutover {
    pub fn run(
        &self,
        hook: &mut dyn FnMut(Stage) -> Result<(), Interrupted>,
    ) -> Result<Run, Error> {
        let mut report = Report::default();
        let outcome = match self.attempt(hook, &mut report) {
            Ok(outcome) => outcome,
            Err(Stop::Refuse(refusal)) => Outcome::Refused(refusal),
            Err(Stop::Fail(error)) => return Err(error),
        };
        Ok(Run {
            outcome,
            recovered: report.recovered,
            foreign: report.foreign.into_iter().collect(),
        })
    }

    fn attempt(
        &self,
        hook: &mut dyn FnMut(Stage) -> Result<(), Interrupted>,
        report: &mut Report,
    ) -> Result<Outcome, Stop> {
        let base = &self.locations.base;
        if canonical(base)? != *base || canonical(&self.locations.data)? != self.locations.data {
            return Err(Error::UnsafePath.into());
        }
        if let Some((pointer, _)) = verified_pointer(base)? {
            return Ok(Outcome::Verified {
                generation: pointer.generation,
                digest: pointer.digest,
            });
        }
        let fenced_before = kind(&control(base).join(INTENT))?.is_some();
        let mut discovered = None;
        if !fenced_before {
            let roots = discover(base)?;
            if roots.is_empty() {
                return Ok(Outcome::NothingToMigrate);
            }
            discovered = Some(roots);
        }
        let dirs = Directories {
            base: base.clone(),
            rollback: rollback_directory(&self.locations)?,
        };
        private_directory(&control(base))?;
        let guard = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(control(base).join("cutover.lock"))?;
        if guard.try_lock().is_err() {
            return refuse("base", Reason::CutoverRunning);
        }
        let mut fence = Fence {
            held: Vec::new(),
            _guard: guard,
        };
        sweep(&dirs, report)?;
        let resumed = if fenced_before {
            self.recover(base)?
        } else {
            None
        };
        let fenced = match resumed {
            Some(fenced) => fenced,
            None => {
                let roots = match discovered {
                    Some(roots) => roots,
                    None => {
                        let roots = discover(base)?;
                        if roots.is_empty() {
                            return Ok(Outcome::NothingToMigrate);
                        }
                        roots
                    }
                };
                self.fence(&dirs, roots, &mut fence, hook)?
            }
        };
        match self.publish(&dirs, &fenced, &mut fence, hook) {
            Err(Stop::Refuse(refusal)) => {
                fence.held.clear();
                self.unfence(base, &fenced.intent)?;
                Err(Stop::Refuse(refusal))
            }
            other => other,
        }
    }

    fn recover(&self, base: &Path) -> Result<Option<Fenced>, Stop> {
        let Some(intent) = read_intent(base)? else {
            return Ok(None);
        };
        if intent
            .placements
            .iter()
            .any(|placement| placement.standin.is_none())
        {
            for placement in &intent.placements {
                if identity(&placement.origin)?.as_ref() != Some(&placement.root)
                    || !is_directory(&placement.origin)
                {
                    return refuse(
                        &placement.label,
                        Reason::ForeignEntry(placement.label.clone()),
                    );
                }
                if kind(&placement.retained)?.is_some() {
                    let ours = fs::symlink_metadata(&placement.retained)?.is_file()
                        && fs::read_to_string(&placement.retained)
                            .is_ok_and(|text| text == intent.standin_text());
                    if !ours {
                        return refuse(
                            &placement.label,
                            Reason::ForeignEntry(placement.label.clone()),
                        );
                    }
                    fs::remove_file(&placement.retained)?;
                }
            }
            sync_directory(&control(base))?;
            remove_intent(base)?;
            return Ok(None);
        }
        let mut positions = Vec::new();
        for placement in &intent.placements {
            let position = placement.position()?;
            if position == Position::Unexpected {
                return refuse(
                    &placement.label,
                    Reason::ForeignEntry(placement.label.clone()),
                );
            }
            positions.push(position);
        }
        if positions
            .iter()
            .any(|position| *position != Position::After)
        {
            self.unfence(base, &intent)?;
            return Ok(None);
        }
        let roots = intent
            .placements
            .iter()
            .map(|placement| Root {
                label: placement.label.clone(),
                path: placement.retained.clone(),
                scope: scope_of(&placement.label),
            })
            .collect::<Vec<_>>();
        let source = Snapshot::read(&roots, |root| root.path.clone(), &self.limits, self.now)?;
        if source.digest() != intent.digest {
            self.unfence(base, &intent)?;
            return refuse("base", Reason::SourceChanged);
        }
        Ok(Some(Fenced {
            roots,
            source,
            digest: intent.digest.clone(),
            generation: intent.generation.clone(),
            intent,
        }))
    }

    fn unfence(&self, base: &Path, intent: &Intent) -> Result<(), Stop> {
        for placement in &intent.placements {
            match placement.position()? {
                Position::After => {
                    (self.swap)(&placement.retained, &placement.origin)
                        .map_err(|error| swap_stop(&placement.label, error))?;
                    sync_parent(&placement.origin)?;
                    sync_directory(&control(base))?;
                    remove_standin(placement, intent)?;
                }
                Position::Before => remove_standin(placement, intent)?,
                Position::Restored => {}
                Position::Unexpected => {
                    return refuse(
                        &placement.label,
                        Reason::ForeignEntry(placement.label.clone()),
                    );
                }
            }
        }
        sync_directory(&control(base))?;
        remove_intent(base)?;
        Ok(())
    }

    fn fence(
        &self,
        dirs: &Directories,
        mut roots: Vec<Root>,
        fence: &mut Fence,
        hook: &mut dyn FnMut(Stage) -> Result<(), Interrupted>,
    ) -> Result<Fenced, Stop> {
        let base = &dirs.base;
        acquire(&roots, self.drain, fence)?;
        let source = Snapshot::read(&roots, |root| root.path.clone(), &self.limits, self.now)?;
        let digest = source.digest();
        let generation = digest[..16].to_owned();
        let nonce = token()?[..16].to_owned();
        let mut placements = Vec::new();
        for (index, root) in roots.iter().enumerate() {
            placements.push(Placement {
                label: root.label.clone(),
                origin: root.path.clone(),
                retained: control(base).join(format!("retained-{nonce}-{index}")),
                root: identity(&root.path)?.ok_or(Error::Unavailable)?,
                standin: None,
            });
        }
        let mut intent = Intent {
            nonce,
            generation: generation.clone(),
            digest: digest.clone(),
            placements,
        };
        write_intent(base, &intent)?;
        let text = intent.standin_text();
        for placement in &mut intent.placements {
            let mut file = private_file(&placement.retained)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            placement.standin = identity(&placement.retained)?;
        }
        sync_directory(&control(base))?;
        write_intent(base, &intent)?;
        hook(Stage::Intent).map_err(|_| Error::Unavailable)?;
        for index in 0..intent.placements.len() {
            let placement = &intent.placements[index];
            if let Err(error) = (self.swap)(&placement.retained, &placement.origin) {
                fence.held.clear();
                self.unfence(base, &intent)?;
                return Err(swap_stop(&placement.label, error));
            }
            for held in &mut fence.held {
                held.relocate(&placement.origin, &placement.retained);
            }
            sync_parent(&placement.origin)?;
            sync_directory(&control(base))?;
            hook(Stage::Swapped).map_err(|_| Error::Unavailable)?;
        }
        for (root, placement) in roots.iter_mut().zip(&intent.placements) {
            root.path = placement.retained.clone();
        }
        let retained = Snapshot::read(&roots, |root| root.path.clone(), &self.limits, self.now)?;
        if source.compare(&retained).is_some() {
            fence.held.clear();
            self.unfence(base, &intent)?;
            return refuse("base", Reason::SourceChanged);
        }
        Ok(Fenced {
            roots,
            source,
            digest,
            generation,
            intent,
        })
    }

    fn publish(
        &self,
        dirs: &Directories,
        fenced: &Fenced,
        fence: &mut Fence,
        hook: &mut dyn FnMut(Stage) -> Result<(), Interrupted>,
    ) -> Result<Outcome, Stop> {
        let base = &dirs.base;
        let roots = &fenced.roots;
        let source = &fenced.source;
        let digest = fenced.digest.clone();
        let generation = fenced.generation.clone();
        let backup = dirs.rollback.join(&generation);
        if kind(&backup)?.is_some() {
            let existing = Snapshot::read(
                roots,
                |root| backup.join(&root.label),
                &self.limits,
                self.now,
            )?;
            mismatch(source.sealed().compare(&existing), Reason::BackupMismatch)?;
        } else {
            private_directory(&dirs.rollback)?;
            let partial = claim(dirs, Place::Rollback, &generation, |nonce| {
                format!("{generation}-{nonce}.partial")
            })?;
            fence.touch();
            copy_roots(roots, &partial.path)?;
            hook(Stage::Backup).map_err(|_| Error::Unavailable)?;
            fence.touch();
            let copied = Snapshot::read(
                roots,
                |root| partial.path.join(&root.label),
                &self.limits,
                self.now,
            )?;
            if let Some((root, identity)) = source.compare(&copied) {
                remove_tree(&partial.path)?;
                finish(
                    dirs,
                    partial.place,
                    &partial.name,
                    &partial.nonce,
                    "discarded",
                )?;
                return refuse(&root, Reason::BackupMismatch(identity));
            }
            seal(&partial.path)?;
            fs::rename(&partial.path, &backup)?;
            sync_directory(&dirs.rollback)?;
            finish(
                dirs,
                partial.place,
                &partial.name,
                &partial.nonce,
                "promoted",
            )?;
        }

        let name = format!("gen-{generation}");
        let generation_path = control(base).join(&name);
        let mut reuse = false;
        if kind(&generation_path)?.is_some() {
            if !owned(&journal_live(base)?, dirs, Place::Control, &name) {
                return refuse("base", Reason::ForeignEntry(name));
            }
            let existing = Snapshot::read(
                roots,
                |root| generation_path.join(&root.label),
                &self.limits,
                self.now,
            )?;
            if source.compare(&existing).is_some() {
                remove_tree(&generation_path)?;
                forget(dirs, Place::Control, &name, "discarded")?;
            } else {
                reuse = true;
            }
        }
        let staging = if reuse {
            None
        } else {
            let staging = claim(dirs, Place::Control, &generation, |nonce| {
                format!("staging-{generation}-{nonce}")
            })?;
            fence.touch();
            copy_roots(roots, &staging.path)?;
            hook(Stage::Staging).map_err(|_| Error::Unavailable)?;
            fence.touch();
            let copied = Snapshot::read(
                roots,
                |root| staging.path.join(&root.label),
                &self.limits,
                self.now,
            )?;
            if let Some((root, identity)) = source.compare(&copied) {
                remove_tree(&staging.path)?;
                finish(
                    dirs,
                    staging.place,
                    &staging.name,
                    &staging.nonce,
                    "discarded",
                )?;
                return refuse(&root, Reason::StagingMismatch(identity));
            }
            Some(staging)
        };
        let again = Snapshot::read(roots, |root| root.path.clone(), &self.limits, self.now)?;
        if source.compare(&again).is_some() {
            if let Some(staging) = &staging {
                remove_tree(&staging.path)?;
                finish(
                    dirs,
                    staging.place,
                    &staging.name,
                    &staging.nonce,
                    "discarded",
                )?;
            }
            return refuse("base", Reason::SourceChanged);
        }
        let live = journal_live(base)?;
        for (place, stale, _) in &live {
            if *place == Place::Control
                && stale.starts_with("gen-")
                && *stale != name
                && owned(&live, dirs, *place, stale)
            {
                remove_tree(&dirs.path(*place, stale))?;
                forget(dirs, *place, stale, "discarded")?;
            }
        }
        if let Some(staging) = &staging {
            journal_append(
                base,
                serde_json::json!({
                    "event": "promote",
                    "place": Place::Control.tag(),
                    "from": staging.name,
                    "to": name,
                    "nonce": staging.nonce,
                }),
            )?;
            fs::rename(&staging.path, &generation_path)?;
            finish(
                dirs,
                staging.place,
                &staging.name,
                &staging.nonce,
                "promoted",
            )?;
        }
        sync_directory(&control(base))?;
        hook(Stage::BeforePublish).map_err(|_| Error::Unavailable)?;
        let pointer = serde_json::json!({
            "generation": generation,
            "digest": digest,
            "roots": roots.iter().map(|root| root.label.clone()).collect::<Vec<_>>(),
        });
        let temporary = control(base).join(".pointer.tmp");
        match fs::remove_file(&temporary) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let mut file = private_file(&temporary)?;
        file.write_all(format!("{pointer}\n").as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, control(base).join(POINTER))?;
        sync_directory(&control(base))?;
        hook(Stage::AfterPublish).map_err(|_| Error::Unavailable)?;
        fence.held.clear();
        Ok(Outcome::Published { generation, digest })
    }
}

fn remove_standin(placement: &Placement, intent: &Intent) -> Result<(), Stop> {
    let ours = identity(&placement.retained)?.as_ref() == placement.standin.as_ref()
        && fs::symlink_metadata(&placement.retained)?.is_file()
        && fs::read_to_string(&placement.retained).is_ok_and(|text| text == intent.standin_text());
    if !ours {
        return refuse(
            &placement.label,
            Reason::ForeignEntry(placement.label.clone()),
        );
    }
    fs::remove_file(&placement.retained)?;
    Ok(())
}
