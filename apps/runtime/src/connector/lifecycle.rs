use super::{Error, mcp::Server};
use crate::{dispatch::Boxed, ids};
use see::sync as watch;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use ycoding_core::{
    remote::Device,
    ycoding_schema::{JsonValue, parse_json},
};

const SAVED_BYTES: u64 = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Off,
    Connecting,
    On,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub message: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Intent {
    pub enabled: bool,
    pub generation: u64,
}

pub trait Preference: Send + Sync {
    fn load(&self) -> Boxed<Result<bool, Error>>;
    fn save(&self, enabled: bool) -> Boxed<Result<(), Error>>;
}

pub struct PreferenceFile(pub PathBuf);

impl Preference for PreferenceFile {
    fn load(&self) -> Boxed<Result<bool, Error>> {
        let path = self.0.clone();
        Box::pin(async move {
            let Some(text) = read_private(&path).await? else {
                return Ok(false);
            };
            let parsed = parse_json(&text).map_err(|_| Error::Preference)?;
            Ok(
                matches!(parsed, JsonValue::Object(object) if object.get(&"enabled".into()) == Some(&JsonValue::Bool(true))),
            )
        })
    }

    fn save(&self, enabled: bool) -> Boxed<Result<(), Error>> {
        Box::pin(write_private(
            self.0.clone(),
            format!("{{\"enabled\":{enabled}}}"),
            "remote-preference-",
        ))
    }
}

struct Inner {
    preference: Arc<dyn Preference>,
    device: Device,
    intent: watch::Sender<Intent>,
    status: watch::Sender<(Intent, Status)>,
    transition: maitake_sync::Mutex<()>,
    server: Arc<Server>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.server.close();
    }
}

#[derive(Clone)]
pub struct Control(Arc<Inner>);

impl Control {
    pub async fn open(state: &Path) -> Result<Self, Error> {
        Ok(Self::load(
            Arc::new(PreferenceFile(state.join("remote.json"))),
            Device::new(state).map_err(|_| Error::Setup)?,
        )
        .await)
    }

    pub async fn load(preference: Arc<dyn Preference>, device: Device) -> Self {
        let loaded = preference.load().await;
        let enabled = loaded.as_ref().copied().unwrap_or(false);
        let (intent, _) = watch::channel(Intent {
            enabled,
            generation: 1,
        });
        let (status, _) = watch::channel((
            Intent {
                enabled,
                generation: 1,
            },
            Status {
                state: if loaded.is_err() {
                    State::Error
                } else if enabled {
                    State::Connecting
                } else {
                    State::Off
                },
                message: loaded
                    .is_err()
                    .then_some("Could not read remote preference"),
            },
        ));
        Self(Arc::new(Inner {
            preference,
            device,
            intent,
            status,
            transition: maitake_sync::Mutex::new(()),
            server: Arc::new(Server::default()),
        }))
    }

    pub fn device(&self) -> &Device {
        &self.0.device
    }

    pub fn status(&self) -> Status {
        self.0.status.borrow().1.clone()
    }

    pub fn observe(&self) -> watch::Receiver<(Intent, Status)> {
        self.0.status.subscribe()
    }

    pub fn server(&self) -> Arc<Server> {
        self.0.server.clone()
    }

    pub async fn set(&self, enabled: bool) -> Result<Status, Error> {
        let _transition = self.0.transition.lock().await;
        self.0.preference.save(enabled).await?;
        let previous = self.0.status.borrow().clone();
        if previous.0.enabled == enabled && (!enabled || previous.1.state != State::Error) {
            return Ok(previous.1);
        }
        if !enabled || previous.1.state == State::Error {
            self.0.device.invalidate();
        }
        let next = {
            let next = Intent {
                enabled,
                generation: self
                    .0
                    .status
                    .borrow()
                    .0
                    .generation
                    .checked_add(1)
                    .ok_or(Error::Setup)?,
            };
            let _ = self.0.status.send_replace((
                next,
                Status {
                    state: if enabled {
                        State::Connecting
                    } else {
                        State::Off
                    },
                    message: None,
                },
            ));
            next
        };
        let _ = self.0.intent.send_replace(next);
        Ok(self.status())
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Intent> {
        self.0.intent.subscribe()
    }

    pub(crate) fn current(&self, generation: u64) -> bool {
        let status = self.0.status.borrow();
        status.0.enabled && status.0.generation == generation
    }

    pub(crate) fn stop(&self) {
        self.0.device.invalidate();
        self.0.server.close();
        let next = Intent {
            enabled: false,
            generation: self.0.status.borrow().0.generation.saturating_add(1),
        };
        let _ = self.0.status.send_replace((
            next,
            Status {
                state: State::Off,
                message: None,
            },
        ));
        let _ = self.0.intent.send_replace(next);
    }

    pub(crate) fn publish(&self, generation: u64, state: State, message: Option<&'static str>) {
        let _ = self.0.status.send_if_modified(|status| {
            if status.0.generation != generation || !status.0.enabled {
                return false;
            }
            let next = Status { state, message };
            if status.1 == next {
                return false;
            }
            status.1 = next;
            true
        });
    }
}

async fn read_private(path: &Path) -> Result<Option<String>, Error> {
    let metadata = match ycoding_core::exec::fs::symlink_metadata(path).await {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Preference),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > SAVED_BYTES {
        return Err(Error::Preference);
    }
    ycoding_core::exec::fs::read_to_string(path)
        .await
        .map(Some)
        .map_err(|_| Error::Preference)
}

async fn write_private(path: PathBuf, contents: String, prefix: &'static str) -> Result<(), Error> {
    ycoding_core::exec::spawn_blocking(move || {
        if std::fs::symlink_metadata(&path).is_ok_and(|info| {
            info.file_type().is_symlink() || !info.is_file() || info.len() > SAVED_BYTES
        }) {
            return Err(Error::Preference);
        }
        let parent = path.parent().ok_or(Error::Preference)?;
        std::fs::create_dir_all(parent).map_err(|_| Error::Preference)?;
        let temp = parent.join(
            ids::prefixed(prefix)
                .map_err(|_| Error::Preference)?
                .to_utf8()
                .map_err(|_| Error::Preference)?,
        );
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|_| Error::Preference)?;
        let result = (|| {
            use std::io::Write;
            file.write_all(contents.as_bytes())
                .map_err(|_| Error::Preference)?;
            file.sync_all().map_err(|_| Error::Preference)?;
            std::fs::rename(&temp, &path).map_err(|_| Error::Preference)
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
        result
    })
    .await
    .map_err(|_| Error::Preference)?
}
