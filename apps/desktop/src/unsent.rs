use crate::{paste::PastedText, slash::MentionPick, ui};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

const RECORD_LIMIT: u64 = 32 * 1024 * 1024;
const PICTURE_LIMIT: u64 = ui::DraftImage::MAX_BYTES as u64;
const PICTURES_LIMIT: u64 = ui::DraftImage::MAX_TOTAL_BYTES as u64;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Unsent {
    pub id: String,
    pub session_id: String,
    pub session: Option<String>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub directory: Option<String>,
    #[serde(default)]
    pub model: Option<ui::ModelChoice>,
    #[serde(default)]
    pub autonomy: Option<ui::Autonomy>,
    pub text: String,
    #[serde(default)]
    pub picks: Vec<MentionPick>,
    #[serde(default)]
    pub pastes: Vec<PastedText>,
    #[serde(default)]
    pub pictures: Vec<Picture>,
    #[serde(default)]
    pub lost: Vec<String>,
    #[serde(default)]
    pub refused: bool,
    #[serde(default)]
    pub answers: bool,
    #[serde(default)]
    pub absorbed: Vec<Original>,
    #[serde(default)]
    pub moved: Option<Moved>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Moved {
    pub from: String,
    pub before: Option<String>,
    pub now: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Original {
    pub id: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Picture {
    pub marker: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(skip)]
    pub png: Vec<u8>,
}

impl Picture {
    pub(crate) fn new(image: &ui::DraftImage) -> Self {
        Self {
            marker: image.marker.clone(),
            file: String::new(),
            size: image.png.len() as u64,
            sha256: String::new(),
            png: image.png.to_vec(),
        }
    }
}

impl Unsent {
    pub(crate) fn from_draft(draft: &ui::Draft, backend: Option<String>) -> Self {
        let undone = draft
            .restored
            .as_ref()
            .is_some_and(|undone| !undone.files.is_empty() || !undone.agents.is_empty());
        Self {
            id: draft.ids.message_id.clone(),
            session_id: draft.ids.session_id.clone(),
            session: matches!(draft.target, ui::DraftTarget::Existing)
                .then(|| draft.ids.session_id.clone()),
            backend,
            directory: match &draft.target {
                ui::DraftTarget::New { directory, .. } => directory.clone(),
                ui::DraftTarget::Existing => None,
            },
            model: match &draft.target {
                ui::DraftTarget::New { model, .. } => model.clone(),
                ui::DraftTarget::Existing => None,
            },
            autonomy: match &draft.target {
                ui::DraftTarget::New { autonomy, .. } => *autonomy,
                ui::DraftTarget::Existing => None,
            },
            text: draft.text.clone(),
            picks: draft.picks.clone(),
            pastes: draft.pastes.to_vec(),
            pictures: draft.images.iter().map(Picture::new).collect(),
            lost: undone
                .then(|| "files from the undone message".to_owned())
                .into_iter()
                .collect(),
            refused: false,
            answers: !draft.answer_targets.is_empty(),
            absorbed: Vec::new(),
            moved: None,
        }
    }

    pub(crate) fn held_back(&self) -> Option<String> {
        if let Some(moved) = &self.moved {
            let folder = |folder: &Option<String>| {
                folder
                    .clone()
                    .unwrap_or_else(|| "an unrecorded folder".into())
            };
            return Some(format!(
                "The Session moved to another folder: from {} to {}.",
                folder(&moved.before),
                folder(&moved.now)
            ));
        }
        let reason = if self.refused {
            Some("The service did not accept it.")
        } else if !self.lost.is_empty() {
            Some("Some of its attachments are missing.")
        } else if self.answers {
            Some("It answered a question. Check that the question is still open.")
        } else if self
            .session
            .as_ref()
            .is_some_and(|session| !session.is_empty() && *session != self.session_id)
        {
            Some("It names two different Sessions.")
        } else if binding(self).is_none() {
            Some("Its server, folder or Session was not recorded.")
        } else {
            None
        };
        reason.map(str::to_owned)
    }

    pub(crate) fn resend(&self, revision: u64) -> ui::Draft {
        ui::Draft {
            revision,
            attempt: 1,
            ids: ui::DraftIds {
                session_id: self.session_id.clone(),
                message_id: self.id.clone(),
            },
            target: match self.session {
                Some(_) => ui::DraftTarget::Existing,
                None => ui::DraftTarget::New {
                    directory: self.directory.clone(),
                    model: self.model.clone(),
                    autonomy: self.autonomy,
                },
            },
            text: self.text.clone(),
            picks: self.picks.clone(),
            images: self
                .pictures
                .iter()
                .map(|picture| ui::DraftImage {
                    marker: picture.marker.clone(),
                    png: picture.png.clone().into(),
                })
                .collect::<Vec<_>>()
                .into(),
            pastes: self.pastes.clone().into(),
            restored: None,
            editor: None,
            answer_targets: Vec::new(),
            revert: None,
        }
    }
}

const MAIN_WINDOW: u32 = 0;
const MEETING_WINDOW: u32 = 1;

static HELD: Mutex<BTreeMap<PathBuf, (File, u32)>> = Mutex::new(BTreeMap::new());
static READER: Mutex<BTreeMap<(PathBuf, u32), String>> = Mutex::new(BTreeMap::new());
static ABSORBED: Mutex<BTreeMap<PathBuf, Vec<Original>>> = Mutex::new(BTreeMap::new());
static OURS: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());
static TAKEN: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());

fn taken() -> MutexGuard<'static, BTreeMap<PathBuf, String>> {
    TAKEN.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn successor(id: &str) -> Option<String> {
    let record = format!("{id}.json");
    taken()
        .iter()
        .find(|(path, _)| path.file_name().is_some_and(|name| *name == *record))
        .map(|(_, next)| next.clone())
}

fn remember(record: PathBuf, sha256: String) {
    OURS.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(record, sha256);
}

fn remembered(record: &Path, bytes: &[u8]) -> bool {
    OURS.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(record)
        .is_some_and(|sha256| *sha256 == digest(bytes))
}

fn held() -> MutexGuard<'static, BTreeMap<PathBuf, (File, u32)>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Debug)]
pub(crate) struct Store {
    directory: PathBuf,
    window: u32,
}

#[derive(Default)]
pub(crate) struct Taken {
    pub messages: Vec<Unsent>,
    pub unreadable: Vec<String>,
}

fn plain_name(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn message_id(id: &str) -> bool {
    id.strip_prefix("msg_").is_some_and(|rest| !rest.is_empty()) && plain_name(id)
}

fn number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn sha256_text(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn picture_parts(name: &str) -> Option<(&str, &str, Option<&str>)> {
    let parts = name.strip_suffix(".png")?.split('.').collect::<Vec<_>>();
    let (id, index, sha256) = match parts[..] {
        [id, version, index] if number(version) => (id, index, None),
        [id, version, index, sha256] if number(version) && sha256_text(sha256) => {
            (id, index, Some(sha256))
        }
        _ => return None,
    };
    (number(index) && message_id(id)).then_some((id, index, sha256))
}

fn picture_owner(name: &str) -> Option<&str> {
    picture_parts(name).map(|(id, _, _)| id)
}

fn own_name(name: &str) -> bool {
    name.strip_suffix(".json")
        .or_else(|| name.strip_suffix(".claim"))
        .is_some_and(message_id)
        || picture_owner(name).is_some()
        || name.strip_prefix(".unsent-").is_some_and(|nonce| {
            nonce.len() == 32 && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

fn digest(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn binding(message: &Unsent) -> Option<(&str, &str, Option<&str>, &str)> {
    let present = |text: &&str| !text.is_empty();
    let session = match message.session.as_deref() {
        Some(session) => Some(
            Some(session)
                .filter(present)
                .filter(|session| *session == message.session_id)?,
        ),
        None => None,
    };
    Some((
        message.backend.as_deref().filter(present)?,
        message.directory.as_deref().filter(present)?,
        session,
        Some(message.session_id.as_str()).filter(present)?,
    ))
}

fn same_place(left: &Unsent, right: &Unsent) -> bool {
    binding(left).is_some_and(|place| binding(right) == Some(place))
}

pub(crate) fn same_folder(left: &str, right: &str) -> bool {
    left == right
        || matches!(
            (fs::canonicalize(left), fs::canonicalize(right)),
            (Ok(left), Ok(right)) if left == right && left.is_dir()
        )
}

fn same_session(stored: &Unsent, message: &Unsent) -> bool {
    let consistent = |draft: &Unsent| {
        draft
            .session
            .as_ref()
            .is_none_or(|session| *session == draft.session_id)
    };
    stored
        .backend
        .as_ref()
        .is_some_and(|backend| !backend.is_empty())
        && stored.backend == message.backend
        && !stored.session_id.is_empty()
        && stored.session_id == message.session_id
        && consistent(stored)
        && consistent(message)
}

fn same_owner(stored: &Unsent, message: &Unsent) -> bool {
    let equal =
        |left: &str, right: &str| !left.is_empty() && !right.is_empty() && same_folder(left, right);
    same_session(stored, message)
        && match (
            (&stored.session, stored.directory.as_deref()),
            (&message.session, message.directory.as_deref()),
        ) {
            ((Some(_), Some(before)), (Some(_), Some(now))) => equal(before, now),
            ((None, None), (None, None)) => true,
            ((None, Some(before)), (None, Some(now))) => equal(before, now),
            ((None, before), (Some(_), Some(now))) => {
                before.is_none_or(|before| equal(before, now))
            }
            _ => false,
        }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Seen {
    device: u64,
    inode: u64,
}

#[cfg(unix)]
fn seen(path: &Path) -> Option<Seen> {
    use std::os::unix::fs::MetadataExt;
    let found = fs::symlink_metadata(path).ok()?;
    Some(Seen {
        device: found.dev(),
        inode: found.ino(),
    })
}

#[cfg(not(unix))]
fn seen(_: &Path) -> Option<Seen> {
    None
}

#[cfg(unix)]
fn unlink_own(directory: &Path, name: &str, looked: Seen) -> Result<(), ()> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    if !own_name(name) {
        return Err(());
    }
    let folder = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(directory)
        .map_err(|_| ())?;
    let name = std::ffi::CString::new(name).map_err(|_| ())?;
    let mut found = std::mem::MaybeUninit::<libc::stat>::uninit();
    let status = unsafe {
        libc::fstatat(
            folder.as_raw_fd(),
            name.as_ptr(),
            found.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if status != 0 {
        return Err(());
    }
    let found = unsafe { found.assume_init() };
    let ours = found.st_mode & libc::S_IFMT == libc::S_IFREG
        && found.st_nlink == 1
        && found.st_uid == unsafe { libc::geteuid() }
        && Seen {
            device: found.st_dev as u64,
            inode: found.st_ino,
        } == looked;
    if ours && unsafe { libc::unlinkat(folder.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(())
    }
}

#[cfg(not(unix))]
fn unlink_own(_: &Path, _: &str, _: Seen) -> Result<(), ()> {
    Err(())
}

fn names_picture(file: &str, id: &str, index: usize) -> bool {
    picture_parts(file)
        .is_some_and(|(owner, position, _)| owner == id && position == index.to_string())
}

#[cfg(test)]
thread_local! {
    static FAIL_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static FAIL_SYNC: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static STOP_AFTER_RETIRED: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn bounded(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let found = fs::symlink_metadata(path)?;
    if !found.file_type().is_file() || found.len() > limit {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options
        .open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

impl Store {
    pub(crate) fn beside(preferences: &Path) -> Self {
        Self::of_window(preferences, MAIN_WINDOW)
    }

    fn of_window(preferences: &Path, window: u32) -> Self {
        Self {
            directory: preferences.with_file_name("unsent"),
            window,
        }
    }

    pub(crate) fn of_meeting(preferences: &Path) -> Self {
        Self::of_window(preferences, MEETING_WINDOW)
    }

    fn reader(&self) -> Option<String> {
        READER
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(self.directory.clone(), self.window))
            .cloned()
    }

    fn intact(&self, message: &Unsent) -> bool {
        message.pictures.iter().enumerate().all(|(index, picture)| {
            names_picture(&picture.file, &message.id, index)
                && bounded(&self.directory.join(&picture.file), PICTURE_LIMIT)
                    .is_ok_and(|png| digest(&png) == picture.sha256)
        })
    }

    fn belongs(&self, combined: &Unsent) -> bool {
        combined.backend.is_some() && combined.backend == self.reader() && self.intact(combined)
    }

    fn discard_picture(&self, name: &str, sha256: &str) {
        let path = self.directory.join(name);
        let Some(looked) = seen(&path) else {
            return;
        };
        if bounded(&path, PICTURE_LIMIT).is_ok_and(|png| digest(&png) == sha256) {
            let _ = unlink_own(&self.directory, name, looked);
        }
    }

    fn discard_claim(&self, id: &str) {
        let name = format!("{id}.claim");
        let path = self.directory.join(&name);
        if let Some(looked) = seen(&path)
            && fs::symlink_metadata(&path).is_ok_and(|found| found.len() == 0)
        {
            let _ = unlink_own(&self.directory, &name, looked);
        }
    }

    fn record(&self, id: &str) -> PathBuf {
        self.directory.join(format!("{id}.json"))
    }

    fn picture(id: &str, index: usize, sha256: Option<&str>) -> String {
        static VERSION: AtomicU64 = AtomicU64::new(0);
        let written = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let order = VERSION.fetch_add(1, Ordering::Relaxed);
        let proof = sha256.map_or(String::new(), |sha256| format!(".{sha256}"));
        format!("{id}.{written}{order:06}.{index}{proof}.png")
    }

    fn real_folder(&self) -> std::io::Result<()> {
        if fs::symlink_metadata(&self.directory)?.is_dir() {
            Ok(())
        } else {
            Err(ErrorKind::InvalidData.into())
        }
    }

    fn record_bytes(&self, id: &str) -> std::io::Result<Vec<u8>> {
        if !message_id(id) {
            return Err(ErrorKind::InvalidInput.into());
        }
        self.real_folder()?;
        bounded(&self.record(id), RECORD_LIMIT)
    }

    fn stored(&self, id: &str) -> Option<Unsent> {
        serde_json::from_slice(&self.record_bytes(id).ok()?).ok()
    }

    fn pictures_named(&self, id: &str) -> Option<Vec<(String, String)>> {
        match self.record_bytes(id) {
            Err(error) => (error.kind() == ErrorKind::NotFound).then(Vec::new),
            Ok(bytes) => {
                let message = serde_json::from_slice::<Unsent>(&bytes).ok()?;
                message
                    .pictures
                    .into_iter()
                    .enumerate()
                    .map(|(index, picture)| {
                        names_picture(&picture.file, id, index)
                            .then_some((picture.file, picture.sha256))
                    })
                    .collect()
            }
        }
    }

    fn discard(&self, name: &str) -> Result<(), ()> {
        match seen(&self.directory.join(name)) {
            Some(looked) => unlink_own(&self.directory, name, looked),
            None => Ok(()),
        }
    }

    fn sync(&self) -> Result<(), ()> {
        #[cfg(test)]
        if FAIL_SYNC.with(|left| match left.get() {
            Some(0) => true,
            Some(count) => {
                left.set(Some(count - 1));
                false
            }
            None => false,
        }) {
            return Err(());
        }
        File::open(&self.directory)
            .and_then(|directory| directory.sync_all())
            .map_err(|_| ())
    }

    fn commit(&self, name: &str, bytes: &[u8]) -> Result<(), ()> {
        #[cfg(test)]
        if FAIL_AFTER.with(|left| match left.get() {
            Some(0) => true,
            Some(count) => {
                left.set(Some(count - 1));
                false
            }
            None => false,
        }) {
            return Err(());
        }
        let mut nonce = [0u8; 16];
        SystemRandom::new().fill(&mut nonce).map_err(|_| ())?;
        let temporary = format!(".unsent-{:032x}", u128::from_ne_bytes(nonce));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let path = self.directory.join(&temporary);
        let mut file = options.open(&path).map_err(|_| ())?;
        let result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if result
            .and_then(|()| fs::rename(&path, self.directory.join(name)))
            .is_err()
        {
            let _ = self.discard(&temporary);
            return Err(());
        }
        Ok(())
    }

    fn save(&self, message: &mut Unsent, created: &mut Vec<(String, String)>) -> Result<(), ()> {
        let id = message.id.clone();
        for (index, picture) in message.pictures.iter_mut().enumerate() {
            if picture.png.is_empty() {
                if picture.file.is_empty() {
                    picture.file = Self::picture(&id, index, None);
                }
                continue;
            }
            picture.size = picture.png.len() as u64;
            picture.sha256 = digest(&picture.png);
            picture.file = Self::picture(&id, index, Some(&picture.sha256));
            self.commit(&picture.file, &picture.png)?;
            created.push((picture.file.clone(), picture.sha256.clone()));
        }
        if !created.is_empty() {
            self.sync()?;
        }
        let bytes = serde_json::to_vec(&message).map_err(|_| ())?;
        self.commit(&format!("{id}.json"), &bytes)?;
        remember(self.record(&id), digest(&bytes));
        Ok(())
    }

    fn sweep(&self) {
        let Ok(entries) = fs::read_dir(&self.directory) else {
            return;
        };
        let mut pictures = BTreeMap::<String, Vec<String>>::new();
        for name in entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
        {
            if let Some(id) = picture_owner(&name) {
                pictures
                    .entry(id.to_owned())
                    .or_default()
                    .push(name.clone());
            }
        }
        for (id, files) in pictures {
            if !self.hold(&id) {
                continue;
            }
            if let Some(named) = self.pictures_named(&id) {
                for file in files
                    .iter()
                    .filter(|file| named.iter().all(|(kept, _)| kept != *file))
                {
                    if let Some((_, _, Some(sha256))) = picture_parts(file) {
                        self.discard_picture(file, sha256);
                    }
                }
                if seen(&self.record(&id)).is_none() {
                    self.discard_claim(&id);
                }
            }
            self.release(&id);
        }
    }

    fn absorbs(&self, combined: &Unsent, original: &Original) -> bool {
        original.id != combined.id
            && self.record_bytes(&original.id).is_ok_and(|bytes| {
                digest(&bytes) == original.sha256
                    && serde_json::from_slice::<Unsent>(&bytes).is_ok_and(|stored| {
                        stored.id == original.id
                            && same_place(&stored, combined)
                            && self.intact(&stored)
                    })
            })
    }

    fn retire(&self, combined: &Unsent) -> Result<(), ()> {
        if combined.absorbed.is_empty() || !self.belongs(combined) {
            return Ok(());
        }
        self.sync()?;
        #[cfg(test)]
        let mut retired = 0;
        for original in &combined.absorbed {
            let other = &original.id;
            if !message_id(other) || !self.absorbs(combined, original) {
                continue;
            }
            #[cfg(test)]
            {
                if STOP_AFTER_RETIRED.get() == Some(retired) {
                    return Err(());
                }
                retired += 1;
            }
            let held_before = self.holds(other);
            if !held_before && !self.hold(other) {
                continue;
            }
            if self.absorbs(combined, original) {
                remember(self.record(other), original.sha256.clone());
                self.remove(other)?;
            } else if !held_before {
                self.release(other);
            }
        }
        Ok(())
    }

    fn remove(&self, id: &str) -> Result<(), ()> {
        let record = self.record(id);
        let looked = seen(&record);
        let pictures = self.pictures_named(id).ok_or(())?;
        if let Some(looked) = looked {
            let bytes = self.record_bytes(id).map_err(|_| ())?;
            if !remembered(&record, &bytes) {
                self.release(id);
                return Err(());
            }
            unlink_own(&self.directory, &format!("{id}.json"), looked)?;
        }
        self.sync()?;
        for (file, sha256) in pictures {
            self.discard_picture(&file, &sha256);
        }
        self.discard_claim(id);
        self.release(id);
        Ok(())
    }

    fn hold(&self, id: &str) -> bool {
        if !message_id(id) || self.real_folder().is_err() {
            return false;
        }
        let record = self.record(id);
        let mut held = held();
        if held.contains_key(&record) {
            return false;
        }
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let Ok(lock) = options.open(self.directory.join(format!("{id}.claim"))) else {
            return false;
        };
        if lock.try_lock().is_err() {
            return false;
        }
        held.insert(record, (lock, self.window));
        true
    }

    pub(crate) fn holds(&self, id: &str) -> bool {
        message_id(id)
            && held()
                .get(&self.record(id))
                .is_some_and(|(_, window)| *window == self.window)
    }

    pub(crate) fn release(&self, id: &str) {
        if self.holds(id)
            && let Some((lock, _)) = held().remove(&self.record(id))
        {
            let _ = lock.unlock();
        }
    }

    pub(crate) fn keep(&self, message: &Unsent) -> Result<(), ()> {
        self.keep_if(message, same_owner)
    }

    pub(crate) fn keep_sent(&self, message: &Unsent) -> Result<(), ()> {
        self.keep_if(message, |stored, message| {
            same_owner(stored, message)
                || (message.session.is_some() && same_session(stored, message))
        })
    }

    fn keep_if(
        &self,
        message: &Unsent,
        replaces: impl Fn(&Unsent, &Unsent) -> bool,
    ) -> Result<(), ()> {
        if !message_id(&message.id) {
            return Err(());
        }
        fs::create_dir_all(&self.directory).map_err(|_| ())?;
        self.real_folder().map_err(|_| ())?;
        let held_before = self.holds(&message.id);
        if !held_before && !self.hold(&message.id) {
            return Err(());
        }
        let written = match self.read(&message.id) {
            Err(error) if error.kind() == ErrorKind::NotFound => self.write(message),
            Ok(stored) if replaces(&stored, message) => {
                taken().remove(&self.record(&message.id));
                self.write(message)
            }
            Ok(stored) => {
                let mut copy = message.clone();
                let both = stored
                    .directory
                    .as_deref()
                    .zip(message.directory.as_deref());
                if same_session(&stored, message)
                    && both.is_some_and(|(before, now)| !same_folder(before, now))
                {
                    copy.moved = Some(Moved {
                        from: stored.id,
                        before: stored.directory,
                        now: message.directory.clone(),
                    });
                }
                self.keep_under_next_id(&copy);
                Err(())
            }
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                self.keep_under_next_id(message);
                Err(())
            }
            Err(_) => Err(()),
        };
        if written.is_err() && !held_before {
            self.release(&message.id);
        }
        written
    }

    fn keep_under_next_id(&self, message: &Unsent) {
        let mut copy = message.clone();
        copy.id = format!("{}_2", message.id);
        copy.refused = true;
        copy.absorbed.clear();
        let kept = self.keep(&copy).is_ok();
        if kept || successor(&copy.id).is_some() {
            taken().insert(self.record(&message.id), copy.id);
        }
    }

    pub(crate) fn owned_elsewhere(&self, message: &Unsent) -> bool {
        self.read(&message.id)
            .is_ok_and(|stored| !same_owner(&stored, message))
    }

    pub(crate) fn write(&self, message: &Unsent) -> Result<(), ()> {
        if !self.holds(&message.id) || taken().contains_key(&self.record(&message.id)) {
            return Err(());
        }
        match self.record_bytes(&message.id) {
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Ok(bytes) if remembered(&self.record(&message.id), &bytes) => {}
            _ => return Err(()),
        }
        let mut message = message.clone();
        let record = self.record(&message.id);
        let bound = ABSORBED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&record)
            .cloned();
        let earlier = self.stored(&message.id).map(|stored| {
            if message.moved.is_none() {
                message.moved = stored.moved;
            }
            stored.absorbed
        });
        let mut absorbed = std::mem::take(&mut message.absorbed);
        for original in earlier.into_iter().chain(bound).flatten() {
            if !absorbed.iter().any(|kept| kept.id == original.id) {
                absorbed.push(original);
            }
        }
        absorbed.retain(|original| {
            message_id(&original.id) && seen(&self.record(&original.id)).is_some()
        });
        message.absorbed = absorbed;
        let replaced = self.pictures_named(&message.id).unwrap_or_default();
        let mut created = Vec::new();
        if self.save(&mut message, &mut created).is_err() {
            for (file, sha256) in created {
                self.discard_picture(&file, &sha256);
            }
            return Err(());
        }
        self.sync()?;
        for (file, sha256) in replaced {
            if message.pictures.iter().all(|picture| picture.file != file) {
                self.discard_picture(&file, &sha256);
            }
        }
        ABSORBED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&record);
        let _ = self.retire(&message);
        Ok(())
    }

    pub(crate) fn refuse(&self, id: &str) -> Result<(), ()> {
        if !self.holds(id) {
            return Err(());
        }
        let mut message = self.read(id).map_err(|_| ())?;
        message.refused = true;
        self.write(&message)
    }

    pub(crate) fn absorb(&self, id: &str, others: &[String]) {
        if !message_id(id) {
            return;
        }
        let originals = others
            .iter()
            .filter_map(|other| {
                let bytes = self.record_bytes(other).ok()?;
                Some(Original {
                    id: other.clone(),
                    sha256: digest(&bytes),
                })
            })
            .collect::<Vec<_>>();
        if originals.is_empty() {
            return;
        }
        ABSORBED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(self.record(id))
            .or_default()
            .extend(originals);
    }

    pub(crate) fn forget(&self, id: &str) -> Result<(), ()> {
        if !self.holds(id) {
            return Ok(());
        }
        if taken().contains_key(&self.record(id)) {
            self.release(id);
            return Ok(());
        }
        if let Some(stored) = self.stored(id) {
            self.retire(&stored)?;
            if let Some(moved) = stored.moved.filter(|moved| moved.from != id) {
                self.hold_moved(moved);
            }
        }
        self.remove(id)
    }

    fn hold_moved(&self, moved: Moved) {
        let original = moved.from.clone();
        let held_before = self.holds(&original);
        if !held_before && !self.hold(&original) {
            return;
        }
        if let Ok(mut message) = self.read(&original) {
            taken().remove(&self.record(&original));
            message.moved = Some(moved);
            if self.write(&message).is_err() {
                eprintln!("YCoding Desktop: a draft of a moved Session could not be marked");
            }
        }
        if !held_before {
            self.release(&original);
        }
    }

    pub(crate) fn backend(&self) -> Option<String> {
        self.reader()
    }

    pub(crate) fn read(&self, id: &str) -> std::io::Result<Unsent> {
        let mut message: Unsent = serde_json::from_slice(&self.record_bytes(id)?)
            .map_err(|_| std::io::Error::from(ErrorKind::InvalidData))?;
        let named = message
            .pictures
            .iter()
            .enumerate()
            .all(|(index, picture)| names_picture(&picture.file, id, index));
        if message.id != id || !named {
            return Err(ErrorKind::InvalidData.into());
        }
        message.backend = message.backend.filter(|backend| !backend.is_empty());
        message.directory = message.directory.filter(|directory| !directory.is_empty());
        if message.session.as_deref() == Some("") {
            message.session = None;
            message.directory = None;
        }
        let mut total = 0;
        let lost = &mut message.lost;
        for picture in &mut message.pictures {
            match bounded(&self.directory.join(&picture.file), PICTURE_LIMIT) {
                Ok(png)
                    if png.len() as u64 == picture.size
                        && total + picture.size <= PICTURES_LIMIT
                        && (picture.sha256.is_empty() || digest(&png) == picture.sha256) =>
                {
                    total += picture.size;
                    picture.png = png;
                }
                _ if lost.contains(&picture.marker) => {}
                _ => lost.push(picture.marker.clone()),
            }
        }
        message.picks.retain(|pick| {
            let gone = matches!(pick, MentionPick::File { uri, .. }
                if url::Url::parse(uri)
                    .ok()
                    .and_then(|url| url.to_file_path().ok())
                    .is_some_and(|file| !file.exists()));
            let named = pick.display().to_owned();
            if gone && !lost.contains(&named) {
                lost.push(named);
            }
            !gone
        });
        Ok(message)
    }

    pub(crate) fn take(&self, backend: &str, automatic: bool) -> Taken {
        static REPORTED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
        let report = |path: PathBuf, unreadable: &mut Vec<String>| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if REPORTED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert_default()
                .insert(path)
            {
                eprintln!("YCoding Desktop: a kept message could not be read: {name}");
                unreadable.push(name);
            }
        };
        let mut taken = Taken::default();
        READER
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((self.directory.clone(), self.window), backend.to_owned());
        if let Err(error) = self.real_folder() {
            if error.kind() != ErrorKind::NotFound {
                report(self.directory.clone(), &mut taken.unreadable);
            }
            return taken;
        }
        self.sweep();
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) => {
                if error.kind() != ErrorKind::NotFound {
                    report(self.directory.clone(), &mut taken.unreadable);
                }
                return taken;
            }
        };
        let mut records = entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name();
                let id = name.to_str()?.strip_suffix(".json")?.to_owned();
                let written = entry
                    .metadata()
                    .and_then(|found| found.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                message_id(&id).then_some((written, id))
            })
            .collect::<Vec<_>>();
        records.sort();
        for (_, id) in &records {
            if !self.hold(id) {
                continue;
            }
            if let Some(stored) = self.stored(id).filter(|stored| stored.id == *id) {
                let _ = self.retire(&stored);
            }
            self.release(id);
        }
        let absorbed = records
            .iter()
            .filter_map(|(_, id)| self.stored(id))
            .filter(|combined| self.belongs(combined))
            .flat_map(|combined| {
                combined
                    .absorbed
                    .iter()
                    .filter(|original| self.absorbs(&combined, original))
                    .map(|original| original.id.clone())
                    .collect::<Vec<_>>()
            })
            .collect::<HashSet<_>>();
        let moved = records
            .iter()
            .filter_map(|(_, id)| self.stored(id)?.moved)
            .map(|moved| (moved.from.clone(), moved))
            .collect::<BTreeMap<_, _>>();
        for (_, id) in records {
            if absorbed.contains(&id) {
                continue;
            }
            if !self.hold(&id) {
                continue;
            }
            if let Ok(bytes) = self.record_bytes(&id) {
                remember(self.record(&id), digest(&bytes));
            }
            let read = self.read(&id).map(|mut message| {
                message.moved = message.moved.take().or_else(|| moved.get(&id).cloned());
                message
            });
            match read {
                Ok(message)
                    if message.held_back().is_none() == automatic
                        && message
                            .backend
                            .as_deref()
                            .is_none_or(|kept| kept == backend) =>
                {
                    taken.messages.push(message);
                    continue;
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(_) => report(self.record(&id), &mut taken.unreadable),
            }
            self.release(&id);
        }
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!(
            "ycoding-unsent-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn message(id: &str, pictures: &[&[u8]]) -> Unsent {
        Unsent {
            id: id.into(),
            session_id: "ses_one".into(),
            session: Some("ses_one".into()),
            backend: Some("own".into()),
            directory: Some("/work".into()),
            text: "[Image 1]".into(),
            pictures: pictures
                .iter()
                .map(|png| Picture {
                    marker: "[Image 1]".into(),
                    file: String::new(),
                    size: 0,
                    sha256: String::new(),
                    png: png.to_vec(),
                })
                .collect(),
            ..Unsent::default()
        }
    }

    fn ids(taken: &Taken) -> Vec<&str> {
        taken
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect()
    }

    #[test]
    fn combined_drafts_replace_their_originals_only_once_the_combined_one_is_saved() {
        let root = folder("combined");
        let store = Store::beside(&root.join("preferences.json"));
        assert!(store.take("own", true).messages.is_empty());
        store.keep(&message("msg_first", &[])).unwrap();
        store.keep(&message("msg_second", &[])).unwrap();
        store.absorb("msg_first", &["msg_second".into()]);
        FAIL_AFTER.set(Some(1));
        assert!(store.keep(&message("msg_first", &[&[1]])).is_err());
        FAIL_AFTER.set(None);
        assert!(root.join("unsent/msg_second.json").exists());
        store.keep(&message("msg_first", &[&[1]])).unwrap();
        assert!(!root.join("unsent/msg_second.json").exists());
        store.forget("msg_first").unwrap();
        assert!(store.take("own", true).messages.is_empty());
        assert!(store.take("own", false).messages.is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_quit_between_saving_the_combined_draft_and_removing_originals_sends_once() {
        let root = folder("interrupted");
        let store = Store::beside(&root.join("preferences.json"));
        store.keep(&message("msg_second", &[])).unwrap();
        store.release("msg_second");
        let original = fs::read(root.join("unsent/msg_second.json")).unwrap();
        store.absorb("msg_first", &["msg_second".into()]);
        store.keep(&message("msg_first", &[])).unwrap();
        store.release("msg_first");
        fs::write(root.join("unsent/msg_second.json"), original).unwrap();
        assert_eq!(ids(&store.take("own", true)), ["msg_first"]);
        assert!(!root.join("unsent/msg_second.json").exists());
        store.forget("msg_first").unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(root.join("unsent"))
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| !entry.file_name().to_string_lossy().ends_with(".claim"))
            .map(|entry| {
                (
                    entry.file_name().into_string().unwrap(),
                    fs::read(entry.path()).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn a_failed_save_leaves_the_earlier_version_byte_for_byte() {
        for writes_before_failure in [1, 2] {
            let root = folder("earlier");
            let store = Store::beside(&root.join("preferences.json"));
            store.keep(&message("msg_one", &[&[1], &[2]])).unwrap();
            let earlier = files(&root);
            FAIL_AFTER.set(Some(writes_before_failure));
            assert!(store.keep(&message("msg_one", &[&[7], &[8]])).is_err());
            FAIL_AFTER.set(None);
            assert_eq!(files(&root), earlier);
            store.release("msg_one");
            let restored = store.take("own", true).messages.remove(0);
            assert_eq!(restored.pictures[0].png, [1]);
            assert_eq!(restored.pictures[1].png, [2]);
            store.forget("msg_one").unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn pictures_left_by_a_crash_before_the_record_are_removed_at_start() {
        let root = folder("crash");
        let store = Store::beside(&root.join("preferences.json"));
        store.keep(&message("msg_one", &[&[1]])).unwrap();
        store.release("msg_one");
        let earlier = files(&root);
        fs::write(
            root.join(format!("unsent/msg_one.99.0.{}.png", digest(&[7]))),
            [7],
        )
        .unwrap();
        fs::write(
            root.join(format!("unsent/msg_two.99.0.{}.png", digest(&[8]))),
            [8],
        )
        .unwrap();
        fs::write(root.join("unsent/holiday.png"), [9]).unwrap();
        assert_eq!(store.take("own", true).messages[0].pictures[0].png, [1]);
        let mut expected = earlier;
        expected.insert("holiday.png".into(), vec![9]);
        assert_eq!(files(&root), expected);
        store.forget("msg_one").unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn two_windows_never_hold_the_same_message_and_a_restart_gets_it_back_whole() {
        let root = folder("claim");
        let store = Store::beside(&root.join("preferences.json"));
        store.keep(&message("msg_one", &[&[1, 2, 3]])).unwrap();
        assert!(store.take("own", true).messages.is_empty());
        store.release("msg_one");
        let first = store.take("own", true);
        assert_eq!(ids(&first), ["msg_one"]);
        assert_eq!(first.messages[0].pictures[0].png, [1, 2, 3]);
        assert_eq!(first.messages[0].resend(7).ids.message_id, "msg_one");
        assert!(store.take("own", true).messages.is_empty());
        store.forget("msg_one").unwrap();
        assert!(store.take("own", true).messages.is_empty());
        assert_eq!(fs::read_dir(root.join("unsent")).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_disk_that_refuses_the_write_or_the_read_keeps_nothing_false() {
        let root = folder("disk");
        fs::write(root.join("unsent"), b"in the way").unwrap();
        let store = Store::beside(&root.join("preferences.json"));
        assert!(store.keep(&message("msg_one", &[])).is_err());
        let taken = store.take("own", true);
        assert!(taken.messages.is_empty());
        assert_eq!(taken.unreadable, ["unsent"]);
        assert_eq!(fs::read(root.join("unsent")).unwrap(), b"in the way");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_malformed_record_stays_byte_for_byte_and_is_reported_once() {
        let root = folder("malformed");
        let store = Store::beside(&root.join("preferences.json"));
        fs::create_dir_all(root.join("unsent")).unwrap();
        fs::write(root.join("unsent/msg_bad.json"), b"{not json").unwrap();
        fs::write(root.join("unsent/notes.txt"), b"mine").unwrap();
        assert_eq!(store.take("own", true).unreadable, ["msg_bad.json"]);
        assert!(store.take("own", true).unreadable.is_empty());
        assert!(store.keep(&message("msg_bad", &[])).is_err());
        assert_eq!(
            fs::read(root.join("unsent/msg_bad.json")).unwrap(),
            b"{not json"
        );
        assert_eq!(fs::read(root.join("unsent/notes.txt")).unwrap(), b"mine");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_picture_named_outside_the_store_is_never_read_or_deleted() {
        let root = folder("names");
        let store = Store::beside(&root.join("preferences.json"));
        fs::write(root.join("secret.png"), b"secret").unwrap();
        fs::create_dir_all(root.join("unsent")).unwrap();
        fs::write(
            root.join("unsent/msg_up.json"),
            r#"{"id":"msg_up","session_id":"ses_one","session":"ses_one","backend":"own","text":"x","pictures":[{"marker":"[Image 1]","file":"../secret.png"}]}"#,
        )
        .unwrap();
        let taken = store.take("own", true);
        assert!(taken.messages.is_empty());
        assert_eq!(taken.unreadable, ["msg_up.json"]);
        assert_eq!(fs::read(root.join("secret.png")).unwrap(), b"secret");
        #[cfg(unix)]
        {
            store.keep(&message("msg_link", &[&[1]])).unwrap();
            store.release("msg_link");
            let kept = root
                .join("unsent")
                .join(&store.pictures_named("msg_link").unwrap()[0].0);
            fs::remove_file(&kept).unwrap();
            std::os::unix::fs::symlink(root.join("secret.png"), &kept).unwrap();
            let taken = store.take("own", false);
            assert_eq!(taken.messages[0].lost, ["[Image 1]"]);
            assert!(taken.messages[0].pictures[0].png.is_empty());
            assert_eq!(fs::read(root.join("secret.png")).unwrap(), b"secret");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_refused_message_is_never_automatic_and_another_backend_leaves_it_alone() {
        let root = folder("refused");
        let store = Store::beside(&root.join("preferences.json"));
        let mut kept = message("msg_one", &[]);
        kept.backend = Some("https://one.invalid".into());
        store.keep(&kept).unwrap();
        store.refuse("msg_one").unwrap();
        store.release("msg_one");
        assert!(store.take("https://one.invalid", true).messages.is_empty());
        assert!(store.take("https://two.invalid", false).messages.is_empty());
        assert_eq!(ids(&store.take("https://one.invalid", false)), ["msg_one"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_message_that_answered_a_question_is_shown_and_never_sent_on_its_own() {
        let root = folder("answered");
        let store = Store::beside(&root.join("preferences.json"));
        let mut kept = message("msg_one", &[]);
        kept.answers = true;
        store.keep(&kept).unwrap();
        store.release("msg_one");
        assert!(store.take("own", true).messages.is_empty());
        assert_eq!(ids(&store.take("own", false)), ["msg_one"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_unbound_record_is_shown_and_never_sent_on_its_own() {
        let root = folder("unbound");
        let store = Store::beside(&root.join("preferences.json"));
        let mut kept = message("msg_one", &[]);
        kept.backend = None;
        store.keep(&kept).unwrap();
        store.release("msg_one");
        assert!(store.take("own", true).messages.is_empty());
        assert_eq!(ids(&store.take("own", false)), ["msg_one"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_missing_middle_picture_keeps_the_others_in_place_and_holds_the_message() {
        let root = folder("middle");
        let store = Store::beside(&root.join("preferences.json"));
        store
            .keep(&message("msg_one", &[&[1], &[2, 2], &[3]]))
            .unwrap();
        store.release("msg_one");
        let names = store.pictures_named("msg_one").unwrap();
        fs::remove_file(root.join("unsent").join(&names[1].0)).unwrap();
        assert!(store.take("own", true).messages.is_empty());
        let shown = store.take("own", false).messages.remove(0);
        assert_eq!(
            shown
                .pictures
                .iter()
                .map(|picture| picture.png.clone())
                .collect::<Vec<_>>(),
            [vec![1], vec![], vec![3]]
        );
        store.write(&shown).unwrap();
        let written = store.read("msg_one").unwrap();
        assert_eq!(written.pictures[1].file, names[1].0);
        assert_eq!(written.pictures[2].png, [3]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_malformed_record_beside_a_good_one_is_never_overwritten_or_deleted() {
        let root = folder("beside");
        let store = Store::beside(&root.join("preferences.json"));
        store.keep(&message("msg_good", &[])).unwrap();
        store.release("msg_good");
        fs::write(root.join("unsent/msg_bad.json"), b"{").unwrap();
        let taken = store.take("own", true);
        assert_eq!(ids(&taken), ["msg_good"]);
        assert_eq!(taken.unreadable, ["msg_bad.json"]);
        assert!(store.keep(&message("msg_bad", &[])).is_err());
        assert!(store.forget("msg_bad").is_ok());
        assert_eq!(fs::read(root.join("unsent/msg_bad.json")).unwrap(), b"{");
        fs::remove_dir_all(root).unwrap();
    }

    fn record_path(root: &Path, id: &str) -> PathBuf {
        root.join("unsent").join(format!("{id}.json"))
    }

    fn kept(store: &Store, message: Unsent) {
        store.keep(&message).unwrap();
    }

    fn taken_ids(store: &Store) -> Vec<String> {
        let taken = store.take("own", true);
        let ids = taken
            .messages
            .iter()
            .map(|message| message.id.clone())
            .collect::<Vec<_>>();
        for id in &ids {
            store.release(id);
        }
        ids
    }

    #[cfg(unix)]
    fn child_with_lock_of(store: &Store, id: &str) -> std::process::Child {
        let lock = held()[&store.record(id)].0.try_clone().unwrap();
        std::process::Command::new("/bin/sleep")
            .arg("60")
            .stdin(lock)
            .spawn()
            .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_released_message_is_shown_again_while_a_child_process_still_has_its_lock_file() {
        let root = folder("child");
        let store = Store::beside(&root.join("preferences.json"));
        store.keep(&message("msg_one", &[])).unwrap();
        let mut child = child_with_lock_of(&store, "msg_one");
        assert!(store.take("own", true).messages.is_empty());
        store.release("msg_one");
        let shown = store.take("own", true);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(ids(&shown), ["msg_one"]);
        store.forget("msg_one").unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_stop_between_saving_and_retiring_shows_every_draft_once_at_the_next_start() {
        for (sync, retired) in [(Some(1), None), (None, Some(0)), (None, Some(1))] {
            let root = folder("stopped");
            let store = Store::beside(&root.join("preferences.json"));
            assert!(store.take("own", true).messages.is_empty());
            kept(&store, message("msg_second", &[&[2]]));
            kept(&store, message("msg_third", &[&[3]]));
            store.absorb("msg_first", &["msg_second".into(), "msg_third".into()]);
            FAIL_SYNC.set(sync);
            STOP_AFTER_RETIRED.set(retired);
            let saved = store.keep(&message("msg_first", &[&[1]]));
            assert_eq!(saved.is_err(), sync.is_some());
            FAIL_SYNC.set(None);
            STOP_AFTER_RETIRED.set(None);
            for id in ["msg_first", "msg_second", "msg_third"] {
                store.release(id);
            }
            assert!(record_path(&root, "msg_third").exists());
            let shown = store.take("own", true);
            assert_eq!(ids(&shown), ["msg_first"]);
            assert_eq!(shown.messages[0].pictures[0].png, [1]);
            assert_eq!(files(&root).len(), 2);
            store.forget("msg_first").unwrap();
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_malformed_message_id_touches_nothing_on_disk() {
        for id in ["../x", "", "msg_", "msg_a.b", "prompt"] {
            let root = folder("bad-id");
            let store = Store::beside(&root.join("preferences.json"));
            assert!(store.keep(&message(id, &[&[1]])).is_err());
            assert!(!store.holds(id));
            store.absorb(id, &["msg_one".into()]);
            store.absorb("msg_one", &[id.into()]);
            assert!(store.forget(id).is_ok());
            store.release(id);
            assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_malformed_id_in_a_file_name_a_record_or_a_list_is_left_alone() {
        let root = folder("bad-stored");
        let store = Store::beside(&root.join("preferences.json"));
        fs::create_dir_all(root.join("unsent")).unwrap();
        fs::write(root.join("x.json"), b"outside").unwrap();
        fs::write(root.join("unsent/msg_.json"), b"{}").unwrap();
        fs::write(
            record_path(&root, "msg_wrong"),
            r#"{"id":"../x","session_id":"ses_one","text":"x"}"#,
        )
        .unwrap();
        fs::write(
            record_path(&root, "msg_list"),
            r#"{"id":"msg_list","session_id":"ses_one","session":"ses_one","backend":"own","directory":"/work","text":"x","absorbed":[{"id":"../x","sha256":""},{"id":"","sha256":""},{"id":"msg_a.b","sha256":""}]}"#,
        )
        .unwrap();
        let taken = store.take("own", true);
        assert_eq!(ids(&taken), ["msg_list"]);
        assert_eq!(taken.unreadable, ["msg_wrong.json"]);
        store.forget("msg_list").unwrap();
        assert_eq!(fs::read(root.join("x.json")).unwrap(), b"outside");
        assert_eq!(fs::read(root.join("unsent/msg_.json")).unwrap(), b"{}");
        assert!(record_path(&root, "msg_wrong").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_original_of_another_backend_session_or_folder_stays_its_own_draft() {
        let changes: [fn(&mut Unsent); 4] = [
            |message| message.backend = None,
            |message| message.session_id = "ses_two".into(),
            |message| message.session = None,
            |message| message.directory = Some("/other".into()),
        ];
        for change in changes {
            let root = folder("elsewhere-bound");
            let store = Store::beside(&root.join("preferences.json"));
            assert!(store.take("own", true).messages.is_empty());
            let mut original = message("msg_second", &[&[2]]);
            change(&mut original);
            kept(&store, original);
            let before = fs::read(record_path(&root, "msg_second")).unwrap();
            store.absorb("msg_first", &["msg_second".into()]);
            kept(&store, message("msg_first", &[]));
            store.forget("msg_first").unwrap();
            store.release("msg_second");
            assert_eq!(fs::read(record_path(&root, "msg_second")).unwrap(), before);
            assert_eq!(
                ids(&store.take("own", false)).len() + taken_ids(&store).len(),
                1
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn an_original_changed_after_it_was_absorbed_stays() {
        let root = folder("changed");
        let store = Store::beside(&root.join("preferences.json"));
        assert!(store.take("own", true).messages.is_empty());
        kept(&store, message("msg_second", &[]));
        store.absorb("msg_first", &["msg_second".into()]);
        let mut newer = message("msg_second", &[]);
        newer.text = "newer".into();
        store.write(&newer).unwrap();
        kept(&store, message("msg_first", &[]));
        store.release("msg_first");
        store.release("msg_second");
        let mut shown = taken_ids(&store);
        shown.sort();
        assert_eq!(shown, ["msg_first", "msg_second"]);
        assert_eq!(store.read("msg_second").unwrap().text, "newer");
        fs::remove_dir_all(root).unwrap();
    }

    fn elsewhere(root: &Path, id: &str) -> File {
        let claim = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("unsent").join(format!("{id}.claim")))
            .unwrap();
        claim.try_lock().unwrap();
        claim
    }

    #[test]
    fn an_original_or_combined_draft_held_elsewhere_is_left_alone() {
        for held_one in ["msg_first", "msg_second"] {
            let root = folder("held");
            let store = Store::beside(&root.join("preferences.json"));
            kept(&store, message("msg_second", &[]));
            store.absorb("msg_first", &["msg_second".into()]);
            STOP_AFTER_RETIRED.set(Some(0));
            kept(&store, message("msg_first", &[]));
            STOP_AFTER_RETIRED.set(None);
            store.release("msg_first");
            store.release("msg_second");
            let claim = elsewhere(&root, held_one);
            let shown = taken_ids(&store);
            assert!(record_path(&root, "msg_second").exists(), "{held_one}");
            let expected: &[&str] = if held_one == "msg_first" {
                &[]
            } else {
                &["msg_first"]
            };
            assert_eq!(shown, expected, "{held_one}");
            drop(claim);
            assert_eq!(taken_ids(&store), ["msg_first"]);
            assert!(!record_path(&root, "msg_second").exists());
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_store_record_or_picture_is_never_followed_or_removed() {
        use std::os::unix::fs::symlink;
        let root = folder("linked-store");
        let target = root.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("msg_one.json"), b"theirs").unwrap();
        fs::write(target.join("msg_one.1.0.png"), b"theirs").unwrap();
        symlink(&target, root.join("unsent")).unwrap();
        let store = Store::beside(&root.join("preferences.json"));
        assert!(store.keep(&message("msg_two", &[&[1]])).is_err());
        assert_eq!(store.take("own", true).unreadable, ["unsent"]);
        assert!(store.forget("msg_one").is_ok());
        assert_eq!(fs::read_dir(&target).unwrap().count(), 2);
        assert_eq!(fs::read(target.join("msg_one.json")).unwrap(), b"theirs");
        fs::remove_dir_all(&root).unwrap();

        let root = folder("linked-entries");
        let store = Store::beside(&root.join("preferences.json"));
        fs::write(root.join("theirs"), b"theirs").unwrap();
        kept(&store, message("msg_one", &[&[1]]));
        let picture = root
            .join("unsent")
            .join(&store.pictures_named("msg_one").unwrap()[0].0);
        fs::remove_file(&picture).unwrap();
        symlink(root.join("theirs"), &picture).unwrap();
        store.forget("msg_one").unwrap();
        assert!(fs::symlink_metadata(&picture).unwrap().is_symlink());
        symlink(root.join("theirs"), record_path(&root, "msg_linked")).unwrap();
        assert!(store.keep(&message("msg_linked", &[])).is_err());
        assert!(store.forget("msg_linked").is_ok());
        assert_eq!(store.take("own", true).unreadable, ["msg_linked.json"]);
        assert!(
            fs::symlink_metadata(record_path(&root, "msg_linked"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(fs::read(root.join("theirs")).unwrap(), b"theirs");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn files_that_are_not_ours_by_name_or_kind_stay() {
        let root = folder("foreign");
        let store = Store::beside(&root.join("preferences.json"));
        fs::create_dir_all(root.join("unsent/msg_a.1.0.png")).unwrap();
        for name in [
            "msg_a.notes.png",
            "msg_a.1.png",
            "msg_a-x.png",
            "holiday.png",
        ] {
            fs::write(root.join("unsent").join(name), b"mine").unwrap();
        }
        assert!(store.take("own", true).messages.is_empty());
        for name in [
            "msg_a.notes.png",
            "msg_a.1.png",
            "msg_a-x.png",
            "holiday.png",
        ] {
            assert_eq!(fs::read(root.join("unsent").join(name)).unwrap(), b"mine");
        }
        assert!(root.join("unsent/msg_a.1.0.png").is_dir());
        fs::remove_dir_all(root).unwrap();
    }

    fn pair(store: &Store) {
        kept(store, message("msg_second", &[&[2]]));
        store.absorb("msg_first", &["msg_second".into()]);
        kept(store, message("msg_first", &[&[1]]));
        store.release("msg_first");
        store.release("msg_second");
    }

    #[test]
    fn another_reader_neither_hides_nor_retires_the_originals_of_a_combined_draft() {
        let root = folder("reader");
        let store = Store::beside(&root.join("preferences.json"));
        pair(&store);
        let before = files(&root);
        assert!(store.take("other", true).messages.is_empty());
        assert!(store.take("other", false).messages.is_empty());
        assert_eq!(files(&root), before);
        assert_eq!(taken_ids(&store), ["msg_first"]);
        assert!(!record_path(&root, "msg_second").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn two_missing_bindings_never_match() {
        let changes: [fn(&mut Unsent); 4] = [
            |message| message.backend = None,
            |message| message.directory = None,
            |message| message.directory = Some(String::new()),
            |message| message.session_id = String::new(),
        ];
        for change in changes {
            let mut left = message("msg_one", &[]);
            change(&mut left);
            assert!(!same_place(&left, &left.clone()));
        }
        assert!(same_place(
            &message("msg_one", &[]),
            &message("msg_two", &[])
        ));
    }

    #[test]
    fn an_incomplete_combined_draft_hides_and_retires_nothing() {
        for damage in ["missing", "same size", "record"] {
            let root = folder("incomplete");
            let store = Store::beside(&root.join("preferences.json"));
            pair(&store);
            let picture = root
                .join("unsent")
                .join(&store.pictures_named("msg_first").unwrap()[0].0);
            match damage {
                "missing" => fs::remove_file(&picture).unwrap(),
                "same size" => fs::write(&picture, [9]).unwrap(),
                _ => fs::write(record_path(&root, "msg_first"), b"{").unwrap(),
            }
            let original = fs::read(record_path(&root, "msg_second")).unwrap();
            let automatic = store.take("own", true);
            assert_eq!(ids(&automatic), ["msg_second"], "{damage}");
            assert_eq!(automatic.messages[0].pictures[0].png, [2]);
            assert_eq!(
                fs::read(record_path(&root, "msg_second")).unwrap(),
                original
            );
            if damage == "same size" {
                let shown = store.take("own", false);
                assert_eq!(shown.messages[0].lost, ["[Image 1]"]);
                store.forget("msg_first").unwrap();
                assert_eq!(fs::read(&picture).unwrap(), [9]);
            }
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_not_proven_ours_keeps_its_name_and_bytes_through_forget_and_two_starts() {
        use std::os::unix::fs::PermissionsExt;
        for damage in ["changed", "unreadable", "linked"] {
            let root = folder("unproven");
            let store = Store::beside(&root.join("preferences.json"));
            store.keep(&message("msg_one", &[&[1]])).unwrap();
            let file = store.pictures_named("msg_one").unwrap()[0].0.clone();
            let picture = root.join("unsent").join(&file);
            let sentinel = root.join("unsent").join(format!("{file}.replaced"));
            fs::write(&sentinel, b"earlier").unwrap();
            let kept: &[u8] = if damage == "changed" { &[9] } else { &[1] };
            fs::write(&picture, kept).unwrap();
            if damage == "linked" {
                fs::hard_link(&picture, root.join("second-name")).unwrap();
            }
            if damage == "unreadable" {
                fs::set_permissions(&picture, fs::Permissions::from_mode(0o000)).unwrap();
            }
            store.forget("msg_one").unwrap();
            for _ in 0..2 {
                assert!(store.take("own", true).messages.is_empty());
                assert!(store.take("own", false).messages.is_empty());
            }
            fs::set_permissions(&picture, fs::Permissions::from_mode(0o600)).unwrap();
            assert_eq!(
                files(&root),
                BTreeMap::from([
                    (file.clone(), kept.to_vec()),
                    (format!("{file}.replaced"), b"earlier".to_vec()),
                ]),
                "{damage}"
            );
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_leftover_is_removed_only_when_its_name_proves_its_bytes() {
        let root = folder("leftover");
        let store = Store::beside(&root.join("preferences.json"));
        store.keep(&message("msg_one", &[&[1]])).unwrap();
        store.release("msg_one");
        let ours = Store::picture("msg_gone", 0, Some(&digest(&[2])));
        let foreign = Store::picture("msg_gone", 1, Some(&digest(&[2])));
        let unproven = Store::picture("msg_gone", 2, None);
        for (name, bytes) in [(&ours, [2]), (&foreign, [3]), (&unproven, [4])] {
            fs::write(root.join("unsent").join(name), bytes).unwrap();
        }
        assert_eq!(ids(&store.take("own", true)), ["msg_one"]);
        assert!(!root.join("unsent").join(&ours).exists());
        assert_eq!(fs::read(root.join("unsent").join(&foreign)).unwrap(), [3]);
        assert_eq!(fs::read(root.join("unsent").join(&unproven)).unwrap(), [4]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_record_changed_by_someone_else_is_neither_overwritten_nor_removed() {
        let root = folder("record-changed");
        let store = Store::beside(&root.join("preferences.json"));
        store.keep(&message("msg_one", &[])).unwrap();
        let mut theirs = fs::read(record_path(&root, "msg_one")).unwrap();
        theirs.push(b' ');
        fs::write(record_path(&root, "msg_one"), &theirs).unwrap();
        assert!(store.write(&message("msg_one", &[])).is_err());
        assert!(store.forget("msg_one").is_err());
        assert_eq!(fs::read(record_path(&root, "msg_one")).unwrap(), theirs);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_incomplete_or_contradictory_owner_is_shown_and_never_sent_on_its_own() {
        let changes: [fn(&mut Unsent); 7] = [
            |message| message.backend = None,
            |message| message.backend = Some(String::new()),
            |message| message.directory = None,
            |message| message.directory = Some(String::new()),
            |message| message.session_id = String::new(),
            |message| message.session = Some(String::new()),
            |message| message.session = Some("ses_two".into()),
        ];
        for (case, change) in changes.into_iter().enumerate() {
            let root = folder("owner");
            let store = Store::beside(&root.join("preferences.json"));
            let mut kept = message("msg_one", &[]);
            change(&mut kept);
            store.keep(&kept).unwrap();
            store.release("msg_one");
            assert!(store.take("own", true).messages.is_empty(), "{case}");
            let shown = store.take("own", false);
            assert_eq!(ids(&shown), ["msg_one"], "{case}");
            assert!(shown.messages[0].held_back().is_some(), "{case}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_draft_of_another_owner_never_replaces_the_stored_one() {
        let changes: [fn(&mut Unsent); 7] = [
            |message| message.backend = Some("other".into()),
            |message| message.directory = Some("/other".into()),
            |message| {
                message.session = None;
                message.directory = Some("/other".into());
            },
            |message| message.directory = None,
            |message| message.session = None,
            |message| message.session_id = "ses_two".into(),
            |message| {
                message.session_id = "ses_two".into();
                message.session = Some("ses_two".into());
            },
        ];
        for (case, change) in changes.into_iter().enumerate() {
            let root = folder("other-owner");
            let store = Store::beside(&root.join("preferences.json"));
            let id = format!("msg_owner{case}");
            store.keep(&message(&id, &[])).unwrap();
            let before = fs::read(record_path(&root, &id)).unwrap();
            let mut newer = message(&id, &[]);
            newer.text = "newer".into();
            change(&mut newer);
            assert!(store.owned_elsewhere(&newer), "{case}");
            assert!(store.keep(&newer).is_err(), "{case}");
            let next = format!("{id}_2");
            assert_eq!(successor(&id), Some(next.clone()), "{case}");
            let copy = store.read(&next).unwrap();
            assert_eq!(copy.text, "newer", "{case}");
            assert!(copy.held_back().is_some(), "{case}");
            newer.id = next.clone();
            let provable = !matches!(case, 3 | 5);
            assert_eq!(store.keep(&newer).is_ok(), provable, "{case}");
            assert!(store.write(&message(&id, &[])).is_err(), "{case}");
            store.forget(&id).unwrap();
            assert_eq!(fs::read(record_path(&root, &id)).unwrap(), before);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_new_chat_that_received_its_session_and_a_default_folder_retry_are_the_same_owner() {
        let root = folder("received");
        let store = Store::beside(&root.join("preferences.json"));
        let mut new_chat = message("msg_one", &[]);
        new_chat.session = None;
        store.keep(&new_chat).unwrap();
        store.keep(&message("msg_one", &[])).unwrap();
        assert_eq!(
            store.read("msg_one").unwrap().session.as_deref(),
            Some("ses_one")
        );
        new_chat.id = "msg_two".into();
        new_chat.directory = None;
        store.keep(&new_chat).unwrap();
        new_chat.text = "again".into();
        store.keep(&new_chat).unwrap();
        assert_eq!(store.read("msg_two").unwrap().text, "again");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_folder_the_server_returned_for_the_session_keeps_the_same_owner() {
        let root = folder("server-folder");
        let store = Store::beside(&root.join("preferences.json"));
        let work = root.display().to_string();
        for (id, chosen) in [
            ("msg_spelled", Some(format!("{work}/"))),
            ("msg_default", None),
        ] {
            let mut new_chat = message(id, &[]);
            new_chat.session = None;
            new_chat.directory = chosen;
            store.keep(&new_chat).unwrap();
            let mut registered = message(id, &[]);
            registered.directory = Some(work.clone());
            store.keep(&registered).unwrap();
            assert_eq!(store.read(id).unwrap().directory, Some(work.clone()));
            assert_eq!(successor(id), None);
        }
        fs::remove_dir_all(root).unwrap();
    }

    fn placed(id: &str, directory: &str) -> Unsent {
        Unsent {
            directory: Some(directory.into()),
            ..message(id, &[])
        }
    }

    #[test]
    fn a_moved_session_keeps_both_drafts_on_hold_with_both_folders() {
        for (case, (first, then)) in [("/a", "/b"), ("/b", "/a")].into_iter().enumerate() {
            let root = folder("moved");
            let store = Store::beside(&root.join("preferences.json"));
            let id = format!("msg_moved{case}");
            store.keep(&placed(&id, first)).unwrap();
            let before = fs::read(record_path(&root, &id)).unwrap();
            assert!(store.keep(&placed(&id, then)).is_err(), "{case}");
            assert_eq!(fs::read(record_path(&root, &id)).unwrap(), before);
            store.release(&id);
            store.release(&format!("{id}_2"));
            assert!(store.take("own", true).messages.is_empty(), "{case}");
            let held = store.take("own", false).messages;
            assert_eq!(held.len(), 2, "{case}");
            for draft in &held {
                let reason = draft.held_back().unwrap();
                assert!(
                    reason.contains(first) && reason.contains(then),
                    "{case}: {reason}"
                );
            }
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_manual_send_after_a_move_sends_one_draft_and_keeps_the_other_on_hold() {
        for sent in ["msg_manual", "msg_manual_2"] {
            let root = folder("manual");
            let store = Store::beside(&root.join("preferences.json"));
            let other = if sent == "msg_manual" {
                "msg_manual_2"
            } else {
                "msg_manual"
            };
            store.keep(&placed("msg_manual", "/a")).unwrap();
            assert!(store.keep(&placed("msg_manual", "/b")).is_err());
            let mut elsewhere = placed(sent, "/b");
            elsewhere.backend = Some("other".into());
            assert!(store.keep_sent(&elsewhere).is_err(), "{sent}");
            store.keep_sent(&placed(sent, "/b")).unwrap();
            assert_eq!(store.read(sent).unwrap().directory.as_deref(), Some("/b"));
            store.forget(sent).unwrap();
            assert!(!record_path(&root, sent).exists());
            store.release(other);
            assert!(store.take("own", true).messages.is_empty(), "{sent}");
            assert_eq!(store.take("own", false).messages[0].id, other);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn equally_incomplete_or_contradictory_records_are_not_the_same_owner() {
        let changes: [fn(&mut Unsent); 3] = [
            |message| message.directory = None,
            |message| message.backend = None,
            |message| message.session = Some("ses_two".into()),
        ];
        for (case, change) in changes.into_iter().enumerate() {
            let root = folder("incomplete");
            let store = Store::beside(&root.join("preferences.json"));
            let id = format!("msg_partial{case}");
            let mut draft = message(&id, &[]);
            change(&mut draft);
            store.keep(&draft).unwrap();
            let before = fs::read(record_path(&root, &id)).unwrap();
            draft.text = "newer".into();
            assert!(store.keep(&draft).is_err(), "{case}");
            assert_eq!(fs::read(record_path(&root, &id)).unwrap(), before);
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn two_spellings_of_one_folder_are_the_same_owner_and_an_unresolvable_one_must_be_identical() {
        let root = folder("spellings");
        let store = Store::beside(&root.join("preferences.json"));
        let real = root.join("work");
        let linked = root.join("linked");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        for (id, first, then, same) in [
            (
                "msg_linked",
                real.display().to_string(),
                linked.display().to_string(),
                true,
            ),
            (
                "msg_gone",
                "/nowhere".to_owned(),
                "/nowhere".to_owned(),
                true,
            ),
            (
                "msg_slash",
                "/nowhere".to_owned(),
                "/nowhere/".to_owned(),
                false,
            ),
        ] {
            store.keep(&placed(id, &first)).unwrap();
            assert_eq!(store.keep(&placed(id, &then)).is_ok(), same, "{id}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_original_with_a_replaced_picture_stays() {
        let root = folder("replaced-original");
        let store = Store::beside(&root.join("preferences.json"));
        pair(&store);
        let picture = root
            .join("unsent")
            .join(&store.pictures_named("msg_second").unwrap()[0].0);
        fs::write(&picture, [9]).unwrap();
        assert_eq!(taken_ids(&store), ["msg_first"]);
        assert!(record_path(&root, "msg_second").exists());
        assert_eq!(fs::read(&picture).unwrap(), [9]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn another_window_of_this_process_keeps_its_own_draft_of_the_same_session() {
        let root = folder("windows");
        let preferences = root.join("preferences.json");
        let first = Store::of_window(&preferences, 1);
        let second = Store::of_window(&preferences, 2);
        assert!(second.take("own", true).messages.is_empty());
        kept(&first, message("msg_first", &[]));
        let theirs = fs::read(record_path(&root, "msg_first")).unwrap();
        assert!(!second.holds("msg_first"));
        second.release("msg_first");
        assert!(first.holds("msg_first"));
        assert!(second.keep(&message("msg_first", &[&[1]])).is_err());
        assert!(second.forget("msg_first").is_ok());
        second.absorb("msg_second", &["msg_first".into()]);
        kept(&second, message("msg_second", &[]));
        second.release("msg_second");
        assert_eq!(taken_ids(&second), ["msg_second"]);
        assert_eq!(fs::read(record_path(&root, "msg_first")).unwrap(), theirs);
        first.release("msg_first");
        assert_eq!(taken_ids(&second), ["msg_second"]);
        assert!(!record_path(&root, "msg_first").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
