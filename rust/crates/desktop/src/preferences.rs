use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Deserializer, Serialize};
use url::Url;

const ENDPOINT_BYTES: usize = 4096;
const PREFERENCES_BYTES: u64 = 8192;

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
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Saved {
    mode: Mode,
    #[serde(
        default,
        deserialize_with = "present_string",
        skip_serializing_if = "Option::is_none"
    )]
    shared_endpoint: Option<String>,
}

fn present_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

impl Preferences {
    pub fn selection(&self) -> Selection {
        match self.mode {
            Some(Mode::Own) => Selection::Own,
            _ => Selection::Shared(self.shared_endpoint.clone()),
        }
    }

    pub fn load(path: &Path) -> Result<Self, PreferenceError> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = match options.open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(_) => return Err(PreferenceError::Read),
        };
        if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
            return Err(PreferenceError::Read);
        }
        let mut bytes = Vec::new();
        file.take(PREFERENCES_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| PreferenceError::Read)?;
        if bytes.len() as u64 > PREFERENCES_BYTES {
            return Err(PreferenceError::Read);
        }
        let saved: Saved = serde_json::from_slice(&bytes).map_err(|_| PreferenceError::Read)?;
        let shared_endpoint = match saved.shared_endpoint {
            Some(endpoint) => SharedOrigin::parse(&endpoint).map_err(|_| PreferenceError::Read)?,
            None => None,
        };
        Ok(Self {
            mode: Some(saved.mode),
            shared_endpoint,
        })
    }

    pub fn save(path: &Path, selection: &Selection) -> Result<Self, PreferenceError> {
        let previous = Self::load(path)?;
        let shared_endpoint = match selection {
            Selection::Own => previous.shared_endpoint,
            Selection::Shared(endpoint) => endpoint.clone(),
        };
        let saved = Saved {
            mode: selection.mode(),
            shared_endpoint: shared_endpoint
                .as_ref()
                .map(|origin| origin.url().to_string()),
        };
        let mut bytes = serde_json::to_vec(&saved).map_err(|_| PreferenceError::Save)?;
        bytes.push(b'\n');
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(parent).map_err(|_| PreferenceError::Save)?;
        let mut nonce = [0u8; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| PreferenceError::Save)?;
        let temporary = parent.join(format!(
            ".backend-preferences-{:032x}",
            u128::from_ne_bytes(nonce)
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|_| PreferenceError::Save)?;
        let result = file.write_all(&bytes).and_then(|()| file.sync_all());
        drop(file);
        if result.and_then(|()| fs::rename(&temporary, path)).is_err() {
            let _ = fs::remove_file(&temporary);
            return Err(PreferenceError::Save);
        }
        Ok(Self {
            mode: Some(saved.mode),
            shared_endpoint,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Selection::Shared(None)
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
}
