use crate::{
    Client, Domain, Error, driver,
    voice_device::{DEFAULT_STOP_PHRASES, LiveVoiceSettings, SpeechInput, SpeechOutput},
};
use prost::Name;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};
use ycoding_moq::{PublishDoneCode, PublishDoneStatus, TrackEvent, TrackReceiver};
use ycoding_protocol::{domain_json, v5};

#[derive(Debug, PartialEq)]
pub enum InteractionUpdate {
    Status(Domain),
    Frame(Domain),
    FramesDropped,
}

pub struct InteractionTrack {
    receiver: TrackReceiver,
    finished: bool,
}

impl Client {
    pub async fn subscribe_interaction(
        &self,
        session_id: &str,
        generation: &str,
    ) -> Result<InteractionTrack, Error> {
        if [session_id, generation]
            .iter()
            .any(|part| part.is_empty() || part.contains('/'))
        {
            return Err(Error::Domain("invalid Interaction track"));
        }
        if !self.supports_tracks() {
            return Err(Error::Transport(crate::TRACK_NOT_SUPPORTED));
        }
        let mut receiver = self
            .owner
            .open_track(format!("session/{session_id}/interaction/{generation}"))
            .await?;
        let Some(accepted) = receiver.take_accepted() else {
            return Err(Error::Transport("MoQ track subscribe failed"));
        };
        let accepted = accepted.await.is_ok();
        let mut track = InteractionTrack {
            receiver,
            finished: false,
        };
        if accepted {
            return Ok(track);
        }
        Err(track.next().await.err().unwrap_or(Error::StreamInterrupted))
    }
}

impl InteractionTrack {
    pub async fn next(&mut self) -> Result<Option<InteractionUpdate>, Error> {
        if self.finished {
            return Ok(None);
        }
        loop {
            let Some(event) = self.receiver.recv().await else {
                return self.fail(Error::StreamInterrupted);
            };
            return match event {
                TrackEvent::Frame {
                    subgroup: 0,
                    payload,
                } => data(&v5::SessionInteractionStatusResult::full_name(), &payload)
                    .map(|status| Some(InteractionUpdate::Status(status))),
                TrackEvent::Frame { payload, .. } => {
                    data(&v5::SessionInteractionPreviewResult::full_name(), &payload)
                        .map(|frame| Some(InteractionUpdate::Frame(frame)))
                }
                TrackEvent::SubgroupReset { subgroup, .. } if subgroup != 0 => {
                    Ok(Some(InteractionUpdate::FramesDropped))
                }
                TrackEvent::Oversized { subgroup, .. } if subgroup != 0 => {
                    Ok(Some(InteractionUpdate::FramesDropped))
                }
                TrackEvent::SubgroupEnded { .. } => continue,
                TrackEvent::Done {
                    code: PublishDoneStatus::Known(PublishDoneCode::TrackEnded),
                    ..
                } => {
                    self.finished = true;
                    Ok(None)
                }
                TrackEvent::Done { code, reason } => self.fail(Error::ResyncRequired(
                    driver::publish_done_reason(code, &reason),
                )),
                TrackEvent::Rejected { code, reason } => self.fail(Error::ResyncRequired(
                    driver::track_rejected_reason(code, &reason),
                )),
                TrackEvent::SubgroupReset { .. }
                | TrackEvent::Oversized { .. }
                | TrackEvent::Failed => self.fail(Error::ResyncRequired("track failed")),
            };
        }
    }

    fn fail(&mut self, error: Error) -> Result<Option<InteractionUpdate>, Error> {
        self.finished = true;
        Err(error)
    }
}

fn data(type_name: &str, payload: &[u8]) -> Result<Domain, Error> {
    let Domain::Object(fields) =
        domain_json::decode(type_name, payload).map_err(|error| Error::Domain(error.0))?
    else {
        return Err(Error::Domain("Interaction track object expected"));
    };
    fields
        .into_iter()
        .find(|(key, _)| key.iter().copied().eq("data".encode_utf16()))
        .map(|(_, value)| value)
        .ok_or(Error::Domain("Interaction track data missing"))
}

pub fn pill_claims() -> Option<std::path::PathBuf> {
    Some(
        std::env::home_dir()?
            .join(".ycoding")
            .join("data")
            .join("pill"),
    )
}

pub fn claim_pill(claims: &Path, session_id: &str, client: &str) -> io::Result<()> {
    let path = opener_path(claims, session_id)?;
    fs::create_dir_all(claims)?;
    let mut file = tempfile::NamedTempFile::new_in(claims)?;
    file.write_all(client.as_bytes())?;
    file.persist(path)?;
    Ok(())
}

pub fn pill_claim(claims: &Path, session_id: &str) -> Option<String> {
    read_opener(&opener_path(claims, session_id).ok()?)
        .ok()
        .flatten()
}

fn opener_path(claims: &Path, session_id: &str) -> io::Result<PathBuf> {
    if !valid_key(session_id) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(claims.join(session_id))
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn read_opener(path: &Path) -> io::Result<Option<String>> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && (1..=128).contains(&metadata.len()) => {
            fs::read_to_string(path).map(Some)
        }
        Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub struct PillVoiceClaim {
    lock: Option<VoiceLock>,
    opener: PathBuf,
    owner: Option<String>,
}

struct VoiceLock {
    file: File,
    path: PathBuf,
}

impl VoiceLock {
    fn owns_lock(&self) -> io::Result<bool> {
        let path = self.path.symlink_metadata()?;
        let file = self.file.metadata()?;
        if !path.is_file() || !file.is_file() || file.len() != 0 {
            return Ok(false);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok(file.nlink() == 1 && path.dev() == file.dev() && path.ino() == file.ino())
        }
        #[cfg(not(unix))]
        Ok(true)
    }
}

impl Drop for VoiceLock {
    fn drop(&mut self) {
        if self.owns_lock().unwrap_or(false) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl PillVoiceClaim {
    pub fn is_current(&self) -> bool {
        self.lock
            .as_ref()
            .is_some_and(|lock| lock.owns_lock().unwrap_or(false))
            && read_opener(&self.opener).is_ok_and(|opener| opener == self.owner)
    }
}

impl Drop for PillVoiceClaim {
    fn drop(&mut self) {
        if compio::runtime::Runtime::try_current().is_some()
            && let Some(lock) = self.lock.take()
        {
            compio::runtime::spawn_blocking(move || drop(lock)).detach();
        }
    }
}

pub fn claim_pill_voice(
    claims: &Path,
    session_id: &str,
    generation: &str,
    client: &str,
) -> io::Result<Option<PillVoiceClaim>> {
    let opener = opener_path(claims, session_id)?;
    if !valid_key(generation) || client.is_empty() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let owner = read_opener(&opener)?;
    if owner.as_deref().is_some_and(|name| name != client) {
        return Ok(None);
    }
    fs::create_dir_all(claims)?;
    let path = claims.join(format!(".{session_id}.{generation}.voice"));
    let file = match File::create_new(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = path.symlink_metadata()?;
            if !metadata.is_file() || metadata.len() != 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            File::options().read(true).write(true).open(&path)?
        }
        Err(error) => return Err(error),
    };
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(None),
        Err(fs::TryLockError::Error(error)) => return Err(error),
    }
    let claim = PillVoiceClaim {
        lock: Some(VoiceLock { file, path }),
        opener,
        owner,
    };
    Ok(claim.is_current().then_some(claim))
}

pub fn speech_settings(
    speech: Option<&serde_json::Map<String, Value>>,
) -> Result<LiveVoiceSettings, String> {
    let empty = serde_json::Map::new();
    let speech = speech.unwrap_or(&empty);
    let text = |key: &str, limit| match speech.get(key) {
        None => Ok(None),
        Some(Value::String(value))
            if value.len() <= limit && !value.chars().any(char::is_control) =>
        {
            let value = value.trim();
            if value.is_empty() && matches!(key, "input" | "output") {
                return Err(format!(
                    "Check live_control.speech.{key}. Its value is empty."
                ));
            }
            Ok((!value.is_empty()).then_some(value))
        }
        _ => Err(format!(
            "Check live_control.speech.{key}. Its value is invalid."
        )),
    };
    let input = match text("input", 16)? {
        None | Some("system") => SpeechInput::System,
        Some("local") => SpeechInput::Local {
            model: text("local_model", 4096)?
                .ok_or("Local speech input needs live_control.speech.local_model, a sherpa-onnx streaming model folder. Set it or choose system input.")?
                .into(),
        },
        Some("off") => return Err("Speech input is off (live_control.speech.input). Type corrections instead, or turn speech input on.".into()),
        Some(_) => return Err("Unsupported live_control.speech.input. Choose system, local or off.".into()),
    };
    let output = match text("output", 16)? {
        None | Some("system") => SpeechOutput::System {
            voice: text("voice", 512)?.map(str::to_owned),
        },
        Some("silent") => SpeechOutput::Silent,
        Some(_) => {
            return Err("Unsupported live_control.speech.output. Choose system or silent.".into());
        }
    };
    let mut stop_phrases = Vec::new();
    if let Some(phrases) = speech.get("stop_phrases") {
        let invalid = "Check live_control.speech.stop_phrases. Use up to 64 short phrases.";
        for phrase in phrases
            .as_array()
            .filter(|v| v.len() <= 64)
            .ok_or(invalid)?
        {
            let phrase = phrase
                .as_str()
                .filter(|s| s.len() <= 512 && !s.chars().any(char::is_control))
                .ok_or(invalid)?
                .trim();
            if !phrase.is_empty() {
                stop_phrases.push(phrase.to_owned());
            }
        }
    }
    if stop_phrases.is_empty() {
        stop_phrases = DEFAULT_STOP_PHRASES.map(String::from).to_vec();
    }
    Ok(LiveVoiceSettings {
        input,
        output,
        language: text("language", 128)?.unwrap_or_default().into(),
        stop_phrases,
    })
}

#[cfg(test)]
mod pill_voice_tests {
    use super::*;
    use serde_json::json;
    use std::sync::Barrier;

    const SESSION: &str = "ses_pill";
    const GRANT: &str = "b548e8ba-f6d8-4363-a31a-d298e8591c60";

    #[test]
    fn two_local_clients_race_for_one_listener_and_release_without_leaving_an_opener() {
        let directory = tempfile::tempdir().unwrap();
        let claims = directory.path();
        let start = &Barrier::new(2);
        let mut winners = std::thread::scope(|scope| {
            let clients = ["tui:1", "desktop:2"].map(|name| {
                scope.spawn(move || {
                    start.wait();
                    claim_pill_voice(claims, SESSION, GRANT, name).unwrap()
                })
            });
            clients
                .into_iter()
                .filter_map(|client| client.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(winners.len(), 1);
        let winner = winners.pop().unwrap();
        assert!(winner.is_current());
        assert!(pill_claim(claims, SESSION).is_none());
        assert!(
            claim_pill_voice(claims, "ses_other", GRANT, "tui:3")
                .unwrap()
                .is_some()
        );
        assert!(
            claim_pill_voice(
                claims,
                SESSION,
                "cfee1099-0c6b-4ce0-bc00-827aac01352a",
                "desktop:4"
            )
            .unwrap()
            .is_some()
        );
        drop(winner);
        assert!(
            claim_pill_voice(claims, SESSION, GRANT, "desktop:2")
                .unwrap()
                .is_some()
        );
        assert_eq!(claims.read_dir().unwrap().count(), 0);
    }

    #[test]
    fn explicit_opener_wins_and_a_new_opener_invalidates_the_previous_listener() {
        let directory = tempfile::tempdir().unwrap();
        let claims = directory.path();
        let acquire = |client| claim_pill_voice(claims, SESSION, GRANT, client).unwrap();
        let first = acquire("tui:1").unwrap();
        claim_pill(claims, SESSION, "desktop:2").unwrap();
        assert!(!first.is_current());
        drop(first);
        assert!(acquire("tui:1").is_none());
        let desktop = acquire("desktop:2").unwrap();
        assert!(desktop.is_current());
        assert!(acquire("desktop:2").is_none());
        claim_pill(claims, SESSION, "tui:3").unwrap();
        assert!(!desktop.is_current());
        drop(desktop);
        assert!(acquire("tui:3").is_some());
        assert_eq!(pill_claim(claims, SESSION).as_deref(), Some("tui:3"));
        assert_eq!(claims.read_dir().unwrap().count(), 1);
    }

    #[test]
    fn invalid_or_unreadable_claims_do_not_fall_back_to_an_unowned_microphone() {
        let directory = tempfile::tempdir().unwrap();
        let claims = directory.path();
        for (session, generation) in [
            ("", GRANT),
            ("ses_/pill", GRANT),
            (SESSION, ""),
            (SESSION, "../other"),
        ] {
            assert!(claim_pill_voice(claims, session, generation, "tui:1").is_err());
        }
        std::fs::create_dir(claims.join(SESSION)).unwrap();
        assert!(claim_pill_voice(claims, SESSION, GRANT, "tui:1").is_err());
        assert_eq!(claims.read_dir().unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_lock_cannot_create_another_file_or_be_removed_by_the_old_guard() {
        let directory = tempfile::tempdir().unwrap();
        let claims = directory.path();
        let claim = claim_pill_voice(claims, SESSION, GRANT, "tui:1")
            .unwrap()
            .unwrap();
        let lock = claims.read_dir().unwrap().next().unwrap().unwrap().path();
        let other = claims.join("different");
        std::fs::remove_file(&lock).unwrap();
        std::os::unix::fs::symlink(&other, &lock).unwrap();
        assert!(!claim.is_current());
        drop(claim);
        assert!(claim_pill_voice(claims, SESSION, GRANT, "tui:1").is_err());
        assert!(lock.is_symlink());
        assert!(!other.exists());
    }

    #[test]
    fn speech_selection_preserves_local_model_output_and_every_configured_stop_phrase() {
        let local = json!({"input":"local","output":"silent","local_model":"/models/streaming","language":"th-TH","stop_phrases":["หยุดควบคุม","   ","halt now"]});
        assert_eq!(
            speech_settings(local.as_object()).unwrap(),
            LiveVoiceSettings {
                input: SpeechInput::Local {
                    model: "/models/streaming".into()
                },
                output: SpeechOutput::Silent,
                language: "th-TH".into(),
                stop_phrases: vec!["หยุดควบคุม".to_owned(), "halt now".to_owned()],
            }
        );
        let system =
            json!({"input":"system","output":"system","voice":"installed","stop_phrases":[]});
        assert_eq!(
            speech_settings(system.as_object()).unwrap(),
            LiveVoiceSettings {
                input: SpeechInput::System,
                output: SpeechOutput::System {
                    voice: Some("installed".into())
                },
                language: String::new(),
                stop_phrases: DEFAULT_STOP_PHRASES.map(String::from).to_vec(),
            }
        );
        let phrases = (0..64)
            .map(|i| format!("stop the current task now {i}"))
            .collect::<Vec<_>>();
        let all = json!({"input":"system","output":"silent","stop_phrases":phrases});
        assert_eq!(
            speech_settings(all.as_object()).unwrap().stop_phrases,
            phrases
        );
    }

    #[test]
    fn off_unknown_or_missing_local_assets_never_select_a_different_speech_route() {
        for (data, field) in [
            (json!({"input":"off"}), "speech.input"),
            (json!({"input":"local"}), "speech.local_model"),
            (
                json!({"input":"local","local_model":" "}),
                "speech.local_model",
            ),
            (json!({"input":"remote"}), "speech.input"),
            (json!({"output":"remote"}), "speech.output"),
            (json!({"input":false}), "speech.input"),
            (json!({"input":" "}), "speech.input"),
            (json!({"stop_phrases":["stop\u{7}"]}), "speech.stop_phrases"),
        ] {
            let error = speech_settings(data.as_object()).unwrap_err();
            assert!(error.contains(field), "{error}");
        }
    }
}
