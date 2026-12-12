use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Deserializer, Serialize};
use url::Url;

const ENDPOINT_BYTES: usize = 4096;
const PREFERENCES_BYTES: u64 = 8192;
const PREFERENCES_MAX_BYTES: u64 = 65536;
const MAX_DOT_THREAD_PREFS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedOrigin(Url);

impl SharedOrigin {
    pub fn parse(input: &str) -> Result<Option<Self>, PreferenceError> {
        if input.len() > ENDPOINT_BYTES {
            return Err(PreferenceError::Endpoint);
        }
        let input = input.trim();
        if input.is_empty() {
            return Ok(None);
        }
        if input.chars().any(char::is_control) {
            return Err(PreferenceError::Endpoint);
        }
        let Some((_, authority)) = input.split_once("://") else {
            return Err(PreferenceError::Endpoint);
        };
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if authority.is_empty() || authority.contains(['@', '?', '#', '/', '\\']) {
            return Err(PreferenceError::Endpoint);
        }
        let url = Url::parse(input).map_err(|_| PreferenceError::Endpoint)?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || url.as_str().len() > ENDPOINT_BYTES
        {
            return Err(PreferenceError::Endpoint);
        }
        Ok(Some(Self(url)))
    }

    pub fn url(&self) -> &Url {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    Own,
    Shared(Option<SharedOrigin>),
}

impl Default for Selection {
    fn default() -> Self {
        Self::Shared(None)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Own,
    Shared,
}

impl Selection {
    pub fn mode(&self) -> Mode {
        match self {
            Self::Own => Mode::Own,
            Self::Shared(_) => Mode::Shared,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PreferenceError {
    #[error("Enter an HTTP(S) origin without credentials, a path, query or fragment.")]
    Endpoint,
    #[error(
        "Could not read backend preferences. Choose a mode for this launch; saved data was not changed."
    )]
    Read,
    #[error("Could not save backend preferences.")]
    Save,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preferences {
    pub mode: Option<Mode>,
    pub shared_endpoint: Option<SharedOrigin>,
    pub pinned_dot_threads: Vec<String>,
    pub archived_dot_threads: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Saved {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<Mode>,
    #[serde(
        default,
        deserialize_with = "present_string",
        skip_serializing_if = "Option::is_none"
    )]
    shared_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pinned_dot_threads: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    archived_dot_threads: Vec<String>,
}

fn present_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

fn normalize_dot_thread_ids(
    ids: &[String],
    error: PreferenceError,
) -> Result<Vec<String>, PreferenceError> {
    let mut normalized = Vec::with_capacity(ids.len().min(MAX_DOT_THREAD_PREFS));
    for id in ids {
        if !crate::dot_thread::valid_thread_id(id) {
            return Err(error);
        }
        if !normalized.contains(id) {
            if normalized.len() >= MAX_DOT_THREAD_PREFS {
                break;
            }
            normalized.push(id.clone());
        }
    }
    Ok(normalized)
}

impl Preferences {
    pub fn selection(&self) -> Selection {
        match self.mode {
            Some(Mode::Own) => Selection::Own,
            #[cfg(feature = "local-bundle")]
            None => Selection::Own,
            _ => Selection::Shared(self.shared_endpoint.clone()),
        }
    }

    pub fn set_dot_thread_pinned(&mut self, thread_id: &str, pinned: bool) -> bool {
        if !crate::dot_thread::valid_thread_id(thread_id) {
            return false;
        }
        if pinned {
            self.archived_dot_threads.retain(|id| id != thread_id);
            if !self.pinned_dot_threads.iter().any(|id| id == thread_id)
                && self.pinned_dot_threads.len() < MAX_DOT_THREAD_PREFS
            {
                self.pinned_dot_threads.push(thread_id.to_owned());
            }
        } else {
            self.pinned_dot_threads.retain(|id| id != thread_id);
        }
        true
    }

    pub fn set_dot_thread_archived(&mut self, thread_id: &str, archived: bool) -> bool {
        if !crate::dot_thread::valid_thread_id(thread_id) {
            return false;
        }
        if archived {
            self.pinned_dot_threads.retain(|id| id != thread_id);
            if !self.archived_dot_threads.iter().any(|id| id == thread_id)
                && self.archived_dot_threads.len() < MAX_DOT_THREAD_PREFS
            {
                self.archived_dot_threads.push(thread_id.to_owned());
            }
        } else {
            self.archived_dot_threads.retain(|id| id != thread_id);
        }
        true
    }

    pub fn load(path: &Path) -> Result<Self, PreferenceError> {
        let Some(bytes) =
            read_with_limit(path, PREFERENCES_MAX_BYTES).map_err(|()| PreferenceError::Read)?
        else {
            return Ok(Self::default());
        };
        let saved: Saved = serde_json::from_slice(&bytes).map_err(|_| PreferenceError::Read)?;
        let shared_endpoint = match saved.shared_endpoint {
            Some(endpoint) => SharedOrigin::parse(&endpoint).map_err(|_| PreferenceError::Read)?,
            None => None,
        };
        let archived_dot_threads =
            normalize_dot_thread_ids(&saved.archived_dot_threads, PreferenceError::Read)?;
        let mut pinned_dot_threads =
            normalize_dot_thread_ids(&saved.pinned_dot_threads, PreferenceError::Read)?;
        pinned_dot_threads.retain(|id| !archived_dot_threads.contains(id));
        Ok(Self {
            mode: saved.mode,
            shared_endpoint,
            pinned_dot_threads,
            archived_dot_threads,
        })
    }

    pub fn save(path: &Path, selection: &Selection) -> Result<Self, PreferenceError> {
        let previous = Self::load(path)?;
        let shared_endpoint = match selection {
            Selection::Own => previous.shared_endpoint,
            Selection::Shared(endpoint) => endpoint.clone(),
        };
        let next = Self {
            mode: Some(selection.mode()),
            shared_endpoint,
            pinned_dot_threads: previous.pinned_dot_threads,
            archived_dot_threads: previous.archived_dot_threads,
        };
        next.write(path)?;
        Ok(next)
    }

    pub fn save_dot_threads(
        path: &Path,
        pinned: &[String],
        archived: &[String],
    ) -> Result<Self, PreferenceError> {
        let previous = Self::load(path)?;
        let archived_dot_threads = normalize_dot_thread_ids(archived, PreferenceError::Save)?;
        let mut pinned_dot_threads = normalize_dot_thread_ids(pinned, PreferenceError::Save)?;
        pinned_dot_threads.retain(|id| !archived_dot_threads.contains(id));
        let next = Self {
            mode: previous.mode,
            shared_endpoint: previous.shared_endpoint,
            pinned_dot_threads,
            archived_dot_threads,
        };
        next.write(path)?;
        Ok(next)
    }

    fn write(&self, path: &Path) -> Result<(), PreferenceError> {
        let saved = Saved {
            mode: self.mode,
            shared_endpoint: self
                .shared_endpoint
                .as_ref()
                .map(|origin| origin.url().to_string()),
            pinned_dot_threads: self.pinned_dot_threads.clone(),
            archived_dot_threads: self.archived_dot_threads.clone(),
        };
        let mut bytes = serde_json::to_vec(&saved).map_err(|_| PreferenceError::Save)?;
        bytes.push(b'\n');
        if bytes.len() as u64 > PREFERENCES_MAX_BYTES {
            return Err(PreferenceError::Save);
        }
        write_atomic(path, &bytes, "backend-preferences").map_err(|()| PreferenceError::Save)
    }
}

fn write_atomic(path: &Path, bytes: &[u8], prefix: &str) -> Result<(), ()> {
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|_| ())?;
    let mut nonce = [0u8; 16];
    SystemRandom::new().fill(&mut nonce).map_err(|_| ())?;
    let temporary = parent.join(format!(".{prefix}-{:032x}", u128::from_ne_bytes(nonce)));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary).map_err(|_| ())?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if result.and_then(|()| fs::rename(&temporary, path)).is_err() {
        let _ = fs::remove_file(&temporary);
        return Err(());
    }
    Ok(())
}

fn read_bounded(path: &Path) -> Result<Option<Vec<u8>>, ()> {
    read_with_limit(path, PREFERENCES_BYTES)
}

fn read_with_limit(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, ()> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > limit {
        return Err(());
    }
    Ok(Some(bytes))
}

const RECENT_MODELS_BYTES: u64 = 512 * 1024;
type ModelUsage = Vec<(u64, crate::ui::ModelChoice)>;

pub(crate) fn recent_models_path(preferences: &Path, selection: &Selection) -> PathBuf {
    let scope = match selection {
        Selection::Own => "own",
        Selection::Shared(None) => "managed",
        Selection::Shared(Some(origin)) => origin.url().as_str(),
    };
    let digest = ring::digest::digest(&ring::digest::SHA256, scope.as_bytes());
    let mut key = String::new();
    use std::fmt::Write as _;
    for byte in digest.as_ref() {
        let _ = write!(key, "{byte:02x}");
    }
    preferences.with_file_name(format!("recent-models-{key}.json"))
}

pub(crate) fn load_recent_models(path: &Path) -> Result<ModelUsage, ()> {
    let Some(bytes) = read_with_limit(path, RECENT_MODELS_BYTES)? else {
        return Ok(Vec::new());
    };
    let entries: ModelUsage = serde_json::from_slice(&bytes).map_err(|_| ())?;
    for (_, model) in &entries {
        let valid = |value: &str, limit| !value.is_empty() && value.len() <= limit;
        if !valid(&model.identity.provider_id, 1024)
            || !valid(&model.identity.id, 1024)
            || !model.profile.as_deref().is_none_or(|name| valid(name, 256))
            || !model.variant.as_deref().is_none_or(|id| valid(id, 1024))
        {
            return Err(());
        }
    }
    let mut recent = Vec::new();
    crate::model_picker::record_usage(&mut recent, entries);
    Ok(recent)
}

pub(crate) fn save_recent_models(
    path: &Path,
    recent: &[(u64, crate::ui::ModelChoice)],
) -> Result<(), ()> {
    let mut saved = load_recent_models(path)?;
    crate::model_picker::record_usage(&mut saved, recent.iter().cloned());
    let mut bytes = serde_json::to_vec(&saved).map_err(|_| ())?;
    bytes.push(b'\n');
    if bytes.len() as u64 > RECENT_MODELS_BYTES {
        return Err(());
    }
    write_atomic(path, &bytes, "recent-models")
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attention {
    pub enabled: bool,
    pub notifications: bool,
    pub sound: bool,
    pub volume: f64,
}

impl Default for Attention {
    fn default() -> Self {
        Self {
            enabled: false,
            notifications: true,
            sound: true,
            volume: 0.5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("The attention preference could not be saved. It applies only to this window.")]
pub struct AttentionSaveError;

impl Attention {
    pub fn load(path: &Path) -> Result<Self, &'static str> {
        let bytes = read_bounded(path)
            .map_err(|()| "Saved attention preferences could not be read. Attention is off.")?;
        let Some(bytes) = bytes else {
            return Ok(Self::default());
        };
        let saved: Self = serde_json::from_slice(&bytes)
            .map_err(|_| "Saved attention preferences could not be read. Attention is off.")?;
        if !saved.volume.is_finite() || !(0.0..=1.0).contains(&saved.volume) {
            return Err("Saved attention preferences could not be read. Attention is off.");
        }
        Ok(saved)
    }

    pub fn save(self, path: &Path) -> Result<(), AttentionSaveError> {
        Self::load(path).map_err(|_| AttentionSaveError)?;
        if !self.volume.is_finite() || !(0.0..=1.0).contains(&self.volume) {
            return Err(AttentionSaveError);
        }
        let mut bytes = serde_json::to_vec(&self).map_err(|_| AttentionSaveError)?;
        bytes.push(b'\n');
        write_atomic(path, &bytes, "attention-preferences").map_err(|()| AttentionSaveError)
    }
}

pub const LIST_MIN_WIDTH: u16 = 232;
pub const LIST_MAX_WIDTH: u16 = 360;
pub const LIST_WIDTH_STEP: u16 = 8;

pub fn default_list_width(window_width: f64) -> u16 {
    if window_width <= 1180.0 { 256 } else { 280 }
}

pub fn clamp_list_width(width: f64) -> u16 {
    width
        .round()
        .clamp(f64::from(LIST_MIN_WIDTH), f64::from(LIST_MAX_WIDTH)) as u16
}

pub fn list_width_for_key(width: u16, key: &str) -> Option<u16> {
    match key {
        "ArrowLeft" => Some(clamp_list_width(
            f64::from(width) - f64::from(LIST_WIDTH_STEP),
        )),
        "ArrowRight" => Some(clamp_list_width(
            f64::from(width) + f64::from(LIST_WIDTH_STEP),
        )),
        "Home" => Some(LIST_MIN_WIDTH),
        "End" => Some(LIST_MAX_WIDTH),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error("The Session list width could not be read.")]
    Read,
    #[error("The Session list width applies to this window but could not be saved.")]
    Width,
    #[error("The Session list state applies to this window but could not be saved.")]
    State,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub list_width: Option<u16>,
    pub list_collapsed: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedLayout {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    list_width: Option<f64>,
    #[serde(default)]
    list_collapsed: bool,
}

impl Layout {
    pub fn width(&self, window_width: f64) -> u16 {
        self.list_width
            .unwrap_or_else(|| default_list_width(window_width))
    }

    pub fn load(path: &Path) -> Result<Self, LayoutError> {
        let Some(bytes) = read_bounded(path).map_err(|()| LayoutError::Read)? else {
            return Ok(Self::default());
        };
        let saved: SavedLayout = serde_json::from_slice(&bytes).unwrap_or_default();
        Ok(Self {
            list_width: saved
                .list_width
                .filter(|width| width.is_finite() && *width > 0.0)
                .map(clamp_list_width),
            list_collapsed: saved.list_collapsed,
        })
    }

    pub fn save_width(path: &Path, width: u16) -> Result<Self, LayoutError> {
        let next = Self {
            list_width: Some(clamp_list_width(f64::from(width))),
            ..Self::load(path).unwrap_or_default()
        };
        next.write(path).map_err(|()| LayoutError::Width)?;
        Ok(next)
    }

    pub fn save_collapsed(path: &Path, collapsed: bool) -> Result<Self, LayoutError> {
        let next = Self {
            list_collapsed: collapsed,
            ..Self::load(path).unwrap_or_default()
        };
        next.write(path).map_err(|()| LayoutError::State)?;
        Ok(next)
    }

    fn write(&self, path: &Path) -> Result<(), ()> {
        let saved = SavedLayout {
            list_width: self.list_width.map(f64::from),
            list_collapsed: self.list_collapsed,
        };
        let mut bytes = serde_json::to_vec(&saved).map_err(|_| ())?;
        bytes.push(b'\n');
        write_atomic(path, &bytes, "layout-preferences")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_model_preferences_restore_usage_and_isolate_backends() {
        let mut nonce = [0u8; 16];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-recent-model-test-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        fs::create_dir(&directory).unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let preferences = fixture.0.join("backend-preferences.json");
        let own = recent_models_path(&preferences, &Selection::Own);
        let shared = |origin: &str| {
            recent_models_path(
                &preferences,
                &Selection::Shared(SharedOrigin::parse(origin).unwrap()),
            )
        };
        let remote = shared("https://example.com");
        assert_eq!(remote, shared("https://EXAMPLE.com:443/"));
        assert_ne!(remote, shared("https://other.example.com"));
        assert_ne!(own, remote);
        assert_ne!(own, shared(""));
        let choice = |profile: Option<&str>| crate::ui::ModelChoice {
            identity: crate::ui::ModelIdentity {
                id: "model".into(),
                provider_id: "provider".into(),
            },
            profile: profile.map(str::to_owned),
            variant: Some("high".into()),
        };
        assert!(load_recent_models(&remote).unwrap().is_empty());
        save_recent_models(&remote, &[(1, choice(None)), (2, choice(Some("Work")))]).unwrap();
        save_recent_models(&remote, &[(3, choice(None))]).unwrap();
        assert_eq!(
            load_recent_models(&remote).unwrap(),
            [(3, choice(None)), (2, choice(Some("Work")))],
        );
        assert!(load_recent_models(&own).unwrap().is_empty());
        assert!(!preferences.exists());

        fs::write(&remote, b"broken").unwrap();
        assert!(load_recent_models(&remote).is_err());
        assert!(save_recent_models(&remote, &[(4, choice(None))]).is_err());
        assert_eq!(fs::read(&remote).unwrap(), b"broken");
    }

    #[test]
    fn attention_preferences_default_persist_and_preserve_unreadable_data() {
        let mut nonce = [0u8; 16];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-attention-test-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        fs::create_dir(&directory).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let path = fixture.0.join("attention.json");
        let defaults = Attention::load(&path).unwrap();
        assert_eq!(
            defaults,
            Attention {
                enabled: false,
                notifications: true,
                sound: true,
                volume: 0.5
            }
        );
        let changed = Attention {
            enabled: true,
            volume: 0.25,
            ..defaults
        };
        changed.save(&path).unwrap();
        assert_eq!(Attention::load(&path).unwrap(), changed);
        fs::write(&path, b"broken").unwrap();
        assert_eq!(
            Attention::load(&path),
            Err("Saved attention preferences could not be read. Attention is off.")
        );
        assert_eq!(changed.save(&path), Err(AttentionSaveError));
        assert_eq!(fs::read(&path).unwrap(), b"broken");
        assert_eq!(
            Attention::load(&fixture.0),
            Err("Saved attention preferences could not be read. Attention is off.")
        );
        assert_eq!(changed.save(&fixture.0), Err(AttentionSaveError));
    }

    #[test]
    fn lifecycle_shared_origin_bounds_utf8_and_rejects_credential_or_path() {
        let longest = format!(
            "https://{}/",
            "a".repeat(ENDPOINT_BYTES - "https:///".len())
        );
        let origin = SharedOrigin::parse(&longest).unwrap().unwrap();
        assert_eq!(origin.url().as_str().len(), ENDPOINT_BYTES);
        assert_eq!(
            SharedOrigin::parse(&format!("{longest} ")),
            Err(PreferenceError::Endpoint)
        );
        let padded = format!(
            "http://example.test{}",
            "\u{2002}".repeat((ENDPOINT_BYTES - "http://example.test".len()) / 3)
        );
        assert!(SharedOrigin::parse(&padded).unwrap().is_some());
        assert_eq!(
            SharedOrigin::parse(&format!("{padded}\u{2002}")),
            Err(PreferenceError::Endpoint)
        );
        for invalid in [
            "https://user:secret@example.test",
            "https://@example.test",
            "https://example.test/?",
            "https://example.test/#",
            "https://example.test/api/..",
            "ws://example.test",
        ] {
            assert_eq!(SharedOrigin::parse(invalid), Err(PreferenceError::Endpoint));
        }
        assert_eq!(SharedOrigin::parse("   "), Ok(None));
    }

    #[test]
    fn lifecycle_preferences_keep_mode_and_origin_separate_and_do_not_overwrite_invalid_data() {
        let mut nonce = [0u8; 16];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-desktop-preferences-test-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        fs::create_dir(&directory).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let path = fixture.0.join("preferences.json");
        assert_eq!(
            Preferences::load(&path).unwrap().selection(),
            if cfg!(feature = "local-bundle") {
                Selection::Own
            } else {
                Selection::Shared(None)
            }
        );
        let longest = format!(
            "https://{}/",
            "a".repeat(ENDPOINT_BYTES - "https:///".len())
        );
        let shared = Selection::Shared(SharedOrigin::parse(&longest).unwrap());
        Preferences::save(&path, &shared).unwrap();
        assert_eq!(Preferences::load(&path).unwrap().selection(), shared);
        Preferences::save(&path, &Selection::Own).unwrap();
        let stored = Preferences::load(&path).unwrap();
        assert_eq!(stored.selection(), Selection::Own);
        assert_eq!(stored.shared_endpoint.unwrap().url().as_str(), longest);
        let invalid = br#"{"mode":"shared","sharedEndpoint":"https://user:secret@example.test"}"#;
        fs::write(&path, invalid).unwrap();
        assert_eq!(Preferences::load(&path), Err(PreferenceError::Read));
        assert_eq!(
            Preferences::save(&path, &Selection::Own),
            Err(PreferenceError::Read)
        );
        assert_eq!(fs::read(&path).unwrap(), invalid);
        assert_eq!(Preferences::load(&fixture.0), Err(PreferenceError::Read));
    }

    #[test]
    fn dot_thread_pin_and_archive_preferences_persist_and_stay_backwards_compatible() {
        let mut nonce = [0u8; 16];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-desktop-dot-prefs-test-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        fs::create_dir(&directory).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let path = fixture.0.join("preferences.json");

        fs::write(&path, br#"{"mode":"own"}"#).unwrap();
        let legacy = Preferences::load(&path).unwrap();
        assert_eq!(legacy.mode, Some(Mode::Own));
        assert!(legacy.pinned_dot_threads.is_empty());
        assert!(legacy.archived_dot_threads.is_empty());

        let mut prefs = legacy;
        assert!(prefs.set_dot_thread_pinned("thr_second", true));
        assert!(prefs.set_dot_thread_pinned("thr_first", true));
        assert!(prefs.set_dot_thread_archived("thr_old", true));
        assert!(!prefs.set_dot_thread_pinned("bad id", true));
        let saved = Preferences::save_dot_threads(
            &path,
            &prefs.pinned_dot_threads,
            &prefs.archived_dot_threads,
        )
        .unwrap();
        assert_eq!(saved.mode, Some(Mode::Own));
        assert_eq!(saved.pinned_dot_threads, ["thr_second", "thr_first"]);
        assert_eq!(saved.archived_dot_threads, ["thr_old"]);

        let reloaded = Preferences::load(&path).unwrap();
        assert_eq!(reloaded, saved);

        let shared = Selection::Shared(SharedOrigin::parse("https://example.test").unwrap());
        let after_mode_save = Preferences::save(&path, &shared).unwrap();
        assert_eq!(
            after_mode_save.pinned_dot_threads,
            ["thr_second", "thr_first"]
        );
        assert_eq!(after_mode_save.archived_dot_threads, ["thr_old"]);

        let mut toggled = after_mode_save;
        assert!(toggled.set_dot_thread_archived("thr_second", true));
        assert_eq!(toggled.pinned_dot_threads, ["thr_first"]);
        assert_eq!(toggled.archived_dot_threads, ["thr_old", "thr_second"]);
        assert!(toggled.set_dot_thread_pinned("thr_old", true));
        assert_eq!(toggled.pinned_dot_threads, ["thr_first", "thr_old"]);
        assert_eq!(toggled.archived_dot_threads, ["thr_second"]);
    }

    #[test]
    fn layout_width_clamps_steps_by_eight_and_survives_a_reload() {
        assert_eq!(default_list_width(1440.0), 280);
        assert_eq!(default_list_width(1180.0), 256);
        assert_eq!(clamp_list_width(100.0), LIST_MIN_WIDTH);
        assert_eq!(clamp_list_width(999.0), LIST_MAX_WIDTH);
        assert_eq!(clamp_list_width(300.4), 300);
        assert_eq!(list_width_for_key(280, "ArrowLeft"), Some(272));
        assert_eq!(list_width_for_key(280, "ArrowRight"), Some(288));
        assert_eq!(list_width_for_key(236, "ArrowLeft"), Some(232));
        assert_eq!(list_width_for_key(356, "ArrowRight"), Some(360));
        assert_eq!(list_width_for_key(300, "Home"), Some(232));
        assert_eq!(list_width_for_key(300, "End"), Some(360));
        assert_eq!(list_width_for_key(300, "ArrowUp"), None);
        let mut nonce = [0u8; 16];
        SystemRandom::new().fill(&mut nonce).unwrap();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-desktop-layout-test-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        fs::create_dir(&directory).unwrap();
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let fixture = Fixture(directory);
        let path = fixture.0.join("layout.json");
        let empty = Layout::load(&path).unwrap();
        assert_eq!(empty, Layout::default());
        assert_eq!(empty.width(1000.0), 256);
        assert_eq!(empty.width(1440.0), 280);
        assert_eq!(
            Layout::save_width(&path, 304).unwrap().list_width,
            Some(304)
        );
        let collapsed = Layout::save_collapsed(&path, true).unwrap();
        assert_eq!(
            collapsed,
            Layout {
                list_width: Some(304),
                list_collapsed: true
            }
        );
        assert_eq!(Layout::load(&path).unwrap(), collapsed);
        assert_eq!(Layout::load(&path).unwrap().width(1000.0), 304);
        fs::write(&path, br#"{"listWidth":9000}"#).unwrap();
        assert_eq!(
            Layout::load(&path).unwrap().list_width,
            Some(LIST_MAX_WIDTH)
        );
        for ignored in [
            &br#"{"listWidth":-4}"#[..],
            b"not json",
            br#"{"listWidth":"wide"}"#,
        ] {
            fs::write(&path, ignored).unwrap();
            assert_eq!(Layout::load(&path).unwrap(), Layout::default());
        }
        assert_eq!(Layout::load(&fixture.0), Err(LayoutError::Read));
        assert_eq!(
            LayoutError::Read.to_string(),
            "The Session list width could not be read."
        );
        assert_eq!(Layout::save_width(&fixture.0, 300), Err(LayoutError::Width));
        assert_eq!(
            Layout::save_collapsed(&fixture.0, true),
            Err(LayoutError::State)
        );
        assert_eq!(
            LayoutError::State.to_string(),
            "The Session list state applies to this window but could not be saved."
        );
    }
}
