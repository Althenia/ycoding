use super::policy::{ConsentGrant, ParticipationMode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use yecho_sdk::{Ending, Error, Outcome, RecapConsent, Result, RoomClaim, Segment};

pub(super) const STATE_FILE: &str = "yecho-state.json";
const STATE_VERSION: u32 = 1;
const MAX_STATE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CALL_RECORDS: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredOutcome {
    pub ending: String,
    pub reason: String,
    pub complete: bool,
}

impl From<&Outcome> for StoredOutcome {
    fn from(outcome: &Outcome) -> Self {
        Self {
            ending: outcome.ending.name().to_owned(),
            reason: outcome.reason.to_owned(),
            complete: outcome.complete,
        }
    }
}

impl StoredOutcome {
    pub fn ending_kind(&self) -> Option<Ending> {
        match self.ending.as_str() {
            "completed" => Some(Ending::Completed),
            "stopped" => Some(Ending::Stopped),
            "failed" => Some(Ending::Failed),
            "unsaved" => Some(Ending::Unsaved),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredSegment {
    pub id: u64,
    pub speaker: Option<String>,
    pub text: String,
    pub finalised: bool,
    pub at_ms: u64,
    pub exclude_from_recap: bool,
}

impl From<&Segment> for StoredSegment {
    fn from(segment: &Segment) -> Self {
        Self {
            id: segment.id,
            speaker: segment.speaker.clone(),
            text: segment.text.clone(),
            finalised: segment.finalised,
            at_ms: segment.at_ms,
            exclude_from_recap: !segment.finalised,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CallRecord {
    pub id: String,
    pub meeting_id: Option<String>,
    pub destination: String,
    pub mode: ParticipationMode,
    pub provider: String,
    pub model: String,
    pub account: String,
    pub language: String,
    pub voice: String,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub outcome: Option<StoredOutcome>,
    pub persisted: bool,
    pub consent: ConsentGrant,
    pub final_segments: Vec<StoredSegment>,
    pub unconfirmed_segments: Vec<StoredSegment>,
    pub recap_consents: Vec<RecapConsent>,
    pub recap_reserved: bool,
    pub forgotten: bool,
}

impl CallRecord {
    pub fn upsert_unconfirmed(&mut self, segment: &Segment) {
        if segment.finalised {
            return;
        }
        let stored = StoredSegment::from(segment);
        if let Some(existing) = self
            .unconfirmed_segments
            .iter_mut()
            .find(|item| item.id == segment.id)
        {
            *existing = stored;
        } else {
            self.unconfirmed_segments.push(stored);
        }
    }

    pub fn record_final(&mut self, segment: &Segment) -> bool {
        if !segment.finalised {
            return false;
        }
        if self.final_segments.iter().any(|item| item.id == segment.id) {
            return false;
        }
        self.unconfirmed_segments
            .retain(|item| item.id != segment.id);
        self.final_segments.push(StoredSegment::from(segment));
        true
    }

    pub fn finalized_speakers(&self) -> Vec<Option<String>> {
        self.final_segments
            .iter()
            .filter(|segment| segment.finalised && !segment.exclude_from_recap)
            .map(|segment| segment.speaker.clone())
            .collect()
    }

    pub fn scrub_content(&mut self) {
        self.final_segments.clear();
        self.unconfirmed_segments.clear();
        self.recap_consents.clear();
        self.forgotten = true;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedState {
    pub version: u32,
    pub pending_room: Option<RoomClaim>,
    pub calls: BTreeMap<String, CallRecord>,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            pending_room: None,
            calls: BTreeMap::new(),
        }
    }
}

impl PersistedState {
    pub fn prune_old_forgotten(&mut self) {
        while self.calls.len() > MAX_CALL_RECORDS {
            let removable = self
                .calls
                .iter()
                .find(|(id, record)| {
                    record.forgotten
                        && self.pending_room.as_ref().map(|c| c.id.as_str()) != Some(id.as_str())
                })
                .map(|(id, _)| id.clone());
            match removable {
                Some(id) => {
                    self.calls.remove(&id);
                }
                None => break,
            }
        }
    }
}

fn storage_err(_: impl std::fmt::Display) -> Error {
    Error::new(
        "yecho_storage",
        "Unable to read or save durable YEcho host state.",
    )
}

#[cfg(unix)]
fn private_file(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.mode() & 0o077 == 0 && meta.nlink() == 1 && meta.uid() == unsafe { libc::geteuid() }
}

fn check_regular_non_symlink(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(storage_err(err)),
    };
    if !meta.is_file() {
        return Err(Error::new(
            "yecho_storage",
            "YEcho state path must be a regular file.",
        ));
    }
    #[cfg(unix)]
    if !private_file(&meta) {
        return Err(Error::new(
            "yecho_storage",
            "YEcho requires a private file owned by this user without linked copies.",
        ));
    }
    Ok(())
}

fn private_bytes(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    if !private_file(&meta) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

pub(super) fn load_state(directory: &Path) -> Result<PersistedState> {
    let path = directory.join(STATE_FILE);
    check_regular_non_symlink(&path)?;
    let bytes = match private_bytes(&path, MAX_STATE_BYTES) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(PersistedState::default()),
        Err(err) => return Err(storage_err(err)),
    };
    let state: PersistedState = serde_json::from_slice(&bytes).map_err(storage_err)?;
    if state.version != STATE_VERSION {
        return Err(Error::new(
            "yecho_storage",
            "Unsupported YEcho state version.",
        ));
    }
    Ok(state)
}

pub(super) fn save_state(directory: &Path, state: &PersistedState) -> Result<()> {
    fs::create_dir_all(directory).map_err(storage_err)?;
    let path = directory.join(STATE_FILE);
    check_regular_non_symlink(&path)?;
    let encoded = serde_json::to_vec_pretty(state).map_err(storage_err)?;
    if encoded.len() as u64 > MAX_STATE_BYTES {
        return Err(Error::new(
            "yecho_storage",
            "YEcho state exceeded its size bound.",
        ));
    }
    let tmp = tmp_path(directory);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp).map_err(storage_err)?;
    if let Err(err) = file.write_all(&encoded).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&tmp);
        return Err(storage_err(err));
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(storage_err(err));
    }
    Ok(())
}

fn tmp_path(directory: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    directory.join(format!("{STATE_FILE}.{}.{stamp}.tmp", std::process::id()))
}

pub(super) fn read_private_token(path: &Path) -> Option<String> {
    check_regular_non_symlink(path).ok()?;
    let raw = String::from_utf8(private_bytes(path, 514).ok()?).ok()?;
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    ((1..=514).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| trimmed.to_owned())
}
