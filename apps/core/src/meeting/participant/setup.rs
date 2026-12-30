use super::{Error, attendee, credential};
use crate::resources::config::{Configuration, MeetingSettings};
use serde::Deserialize;
use std::path::Path;

pub const MISSING: &str =
    "Set up the private Meeting participant and an API-key profile for this Location";
const PROFILE: Error =
    Error::Unavailable("Live voice requires a saved API-key profile for the selected provider");

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Settings {
    attendee_url: String,
    callback_url: String,
    callback_port: Option<u16>,
    live_provider: Option<String>,
    live_model: Option<String>,
    live_profile: Option<String>,
    voice: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Setup {
    pub defaults: Selection,
    pub connector: attendee::Config,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Selection {
    pub provider: String,
    pub model: String,
    pub profile: String,
    pub voice: String,
    profile_selected: bool,
}

#[derive(Default)]
pub struct Overrides {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub profile: Option<String>,
    pub voice: Option<String>,
}

impl Overrides {
    pub(super) fn resolve(self, defaults: Option<&Selection>) -> Result<Selection, Error> {
        let provider = self
            .provider
            .or_else(|| defaults.map(|d| d.provider.clone()))
            .unwrap_or_else(|| "openai".into());
        let (model, voice) = match provider.as_str() {
            "openai" => ("gpt-live-1.1", "vesper"),
            "google" => ("gemini-4-live", "Charon"),
            _ => return Err(Error::Invalid("Select openai or google for live voice")),
        };
        let matching = defaults.filter(|d| d.provider == provider);
        let model = self
            .model
            .unwrap_or_else(|| matching.map_or(model, |d| d.model.as_str()).to_owned());
        let voice = self
            .voice
            .unwrap_or_else(|| matching.map_or(voice, |d| d.voice.as_str()).to_owned());
        let profile_selected =
            self.profile.is_some() || matching.is_some_and(|d| d.profile_selected);
        let profile = self.profile.unwrap_or_else(|| {
            matching
                .filter(|d| d.profile_selected)
                .map_or("default", |d| d.profile.as_str())
                .to_owned()
        });
        let name = |s: &str, max: usize| {
            !s.is_empty()
                && s.len() <= max
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        };
        if !name(&model, 256)
            || !name(&voice, 128)
            || profile.trim().is_empty()
            || profile.encode_utf16().count() > 128
            || profile.chars().any(char::is_control)
            || profile.contains(['@', '/', ':', '='])
            || [&model, &voice, &profile].into_iter().any(|label| {
                let label = label.to_ascii_lowercase();
                let mut words = label.split_whitespace().peekable();
                while let Some(word) = words.next() {
                    if word.starts_with("sk-")
                        || word.starts_with("aiza")
                        || matches!(word, "bearer" | "basic") && words.peek().is_some()
                    {
                        return true;
                    }
                }
                false
            })
        {
            return Err(Error::Invalid(
                "Invalid live voice model, voice or profile label",
            ));
        }
        Ok(Selection {
            provider,
            model,
            profile,
            voice,
            profile_selected,
        })
    }
}

impl Selection {
    fn check_voice(&self) -> Result<(), Error> {
        if !self.profile_selected {
            return Err(Error::Invalid(
                "Choose a saved live voice profile before joining",
            ));
        }
        if !super::super::transcription::supports_live_voice(
            &self.provider,
            &self.model,
            &self.voice,
        ) {
            return Err(Error::Invalid(
                "Select a compatible live model and voice for this provider",
            ));
        }
        Ok(())
    }

    pub(super) fn bind(&self, service: &credential::Service) -> Result<credential::Binding, Error> {
        let provider = self.provider.as_str();
        let binding = service
            .bind(
                provider.into(),
                provider.into(),
                self.profile.as_str().into(),
            )
            .map_err(|_| PROFILE)?;
        key(service, &binding)?;
        Ok(binding)
    }
}

pub(super) fn key(
    service: &credential::Service,
    binding: &credential::Binding,
) -> Result<String, Error> {
    super::super::transcription::live_key(service, binding).ok_or(PROFILE)
}

pub(super) fn load(directory: &Path, meeting: Option<&MeetingSettings>) -> Option<Setup> {
    let file = |name: &str, limit: u64| {
        let path = directory.join(name);
        let metadata = std::fs::symlink_metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len() > limit {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return None;
            }
        }
        std::fs::read_to_string(path).ok()
    };
    let settings: Settings = serde_json::from_str(&file("participant.json", 8192)?).ok()?;
    let token = file("attendee.token", 514)?;
    let connector = attendee::Config::new(
        settings.attendee_url,
        token.trim_end_matches(['\r', '\n']).to_owned(),
        settings.callback_url,
    )
    .ok()?;
    let connector = match settings.callback_port {
        Some(port) => connector.with_callback_port(port).ok()?,
        None => connector,
    };
    let meeting_defaults = load_defaults(directory, meeting);
    let defaults = Overrides {
        provider: settings.live_provider,
        model: settings.live_model,
        profile: settings.live_profile,
        voice: settings.voice,
    }
    .resolve(meeting_defaults.as_ref())
    .ok()?;
    Some(Setup {
        defaults,
        connector,
    })
}

pub fn load_defaults(_directory: &Path, meeting: Option<&MeetingSettings>) -> Option<Selection> {
    let settings = meeting?;
    let route = settings.selected();
    Some(Selection {
        provider: settings.provider.as_str().into(),
        model: route.model.clone(),
        profile: route.profile.clone().unwrap_or_default(),
        voice: route.voice.clone(),
        profile_selected: settings.profile().is_some(),
    })
}

pub(super) struct Prepared {
    pub setup: Option<Setup>,
    settings: Option<MeetingSettings>,
    binding: Result<credential::Binding, Error>,
}

const CHANGED: Error =
    Error::Conflict("Meeting setup changed. Prepare a new meeting before joining");

fn settings(configuration: Option<&Configuration>) -> Result<Option<MeetingSettings>, Error> {
    configuration
        .map(|source| {
            let snapshot = source.snapshot().map_err(|_| CHANGED)?;
            if snapshot.left_out() {
                return Err(CHANGED);
            }
            Ok(snapshot.meeting())
        })
        .transpose()
}

impl Prepared {
    pub fn new(
        directory: &Path,
        configuration: Option<&Configuration>,
        credentials: &credential::Service,
        overrides: Overrides,
    ) -> Result<(Self, Selection), Error> {
        let settings = settings(configuration)?;
        let setup = load(directory, settings.as_ref());
        let configured = load_defaults(directory, settings.as_ref());
        let selection = overrides.resolve(
            setup
                .as_ref()
                .map(|setup| &setup.defaults)
                .or(configured.as_ref()),
        )?;
        let binding = selection
            .check_voice()
            .and_then(|()| selection.bind(credentials));
        Ok((
            Self {
                setup,
                settings,
                binding,
            },
            selection,
        ))
    }

    pub fn join(
        &self,
        directory: &Path,
        configuration: Option<&Configuration>,
        credentials: &credential::Service,
        selection: &Selection,
    ) -> Result<(attendee::Config, credential::Binding), Error> {
        let current = settings(configuration)?;
        if current != self.settings || current.as_ref().is_some_and(|s| !s.enable) {
            return Err(CHANGED);
        }
        let setup = load(directory, current.as_ref()).ok_or(Error::Unavailable(MISSING))?;
        match &self.setup {
            Some(saved) if *saved != setup => return Err(CHANGED),
            None if setup.defaults != *selection => return Err(CHANGED),
            _ => (),
        }
        let binding = self.binding.clone()?;
        key(credentials, &binding)?;
        Ok((setup.connector, binding))
    }
}

#[test]
fn public_live_labels_cannot_echo_keys_or_private_endpoints() {
    for invalid in [
        "sk-fixture",
        "AIzaFixture",
        "profile sk-fixture",
        "Bearer example",
        "Basic example",
        "https://example.invalid",
        "user@example.invalid",
    ] {
        for selection in [
            Overrides {
                profile: Some(invalid.into()),
                ..Default::default()
            },
            Overrides {
                model: Some(invalid.into()),
                ..Default::default()
            },
            Overrides {
                voice: Some(invalid.into()),
                ..Default::default()
            },
        ] {
            assert!(matches!(selection.resolve(None), Err(Error::Invalid(_))));
        }
    }
    let defaults = Overrides {
        profile: Some("Team audio".into()),
        ..Default::default()
    }
    .resolve(None)
    .unwrap();
    assert_eq!(defaults.profile, "Team audio");
    assert_eq!(defaults.model, "gpt-live-1.1");
    assert_eq!(defaults.voice, "vesper");
    let other = Overrides {
        provider: Some("google".into()),
        ..Default::default()
    }
    .resolve(Some(&defaults))
    .unwrap();
    assert_eq!(other.profile, "default");
    assert_eq!(other.voice, "Charon");
    assert_ne!(other.model, defaults.model);
}
