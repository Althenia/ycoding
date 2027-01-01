use super::{Api, protocol, tts, unsupported, valid_text};
use crate::{Cancellation, Error, Profile, Result, Secret, now_ms};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const GOOGLE_REPLICATION: &str = "gemini-3.8-flash-tts";

#[derive(serde::Serialize)]
pub struct Enrollment {
    pub voice: String,
    pub consent_id: String,
    pub expires_at_ms: Option<u64>,
}

pub struct TemporaryVoice<'a> {
    secret: &'a Secret,
    key: Secret,
    expires: u64,
}

impl TemporaryVoice<'_> {
    pub fn expires_at_ms(&self) -> u64 {
        self.expires
    }

    pub fn synthesize(&self, text: &str, cancel: &Cancellation) -> Result<Vec<i16>> {
        cancel.check()?;
        check_expiry(self.expires)?;
        let api = Api::new("google", self.secret, cancel)?;
        let pcm = tts(&api, GOOGLE_REPLICATION, self.key.expose(), text)?;
        cancel.check()?;
        check_expiry(self.expires)?;
        Ok(pcm)
    }
}

fn resource(id: &str, prefix: &str) -> Result<()> {
    if id.len() > 128
        || !id.strip_prefix(prefix).is_some_and(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        return Err(Error::new(
            "voice_resource",
            "Choose an authorized custom voice or consent reference",
        ));
    }
    Ok(())
}

fn check_expiry(time: u64) -> Result<()> {
    if time <= now_ms() {
        return Err(Error::new("provider_expired", "The voice has expired"));
    }
    Ok(())
}

fn expiry(data: &Value) -> Result<Option<u64>> {
    let Some(raw) = data
        .get("expire_time")
        .or_else(|| data.get("expireTime"))
        .filter(|v| !v.is_null())
    else {
        return Ok(None);
    };
    let parsed = OffsetDateTime::parse(raw.as_str().ok_or_else(protocol)?, &Rfc3339)
        .map_err(|_| protocol())?;
    let ms = (parsed.unix_timestamp_nanos() / 1_000_000)
        .try_into()
        .map_err(|_| protocol())?;
    check_expiry(ms)?;
    Ok(Some(ms))
}

pub(super) fn inspect(api: &Api, p: &Profile) -> Result<()> {
    if p.kind == "builtin" {
        return Ok(());
    }
    if api.google {
        let data = api.get(&format!("voices/{}", p.voice))?;
        let kind = if p.kind == "designed" {
            "prompted"
        } else {
            "replicated"
        };
        if data["id"] != p.voice || data["type"] != kind {
            return Err(protocol());
        }
        expiry(&data)?;
    } else if p.kind == "replicated" {
        let id = p.consent_id.as_deref().ok_or_else(unsupported)?;
        resource(id, "cons_")?;
        let data = api.get(&format!("audio/voice_consents/{id}"))?;
        if data["id"] != id {
            return Err(protocol());
        }
    }
    Ok(())
}

fn recordings(provider: &str, reference: &[u8], consent: &[u8]) -> Result<()> {
    yecho_core::validate_enrollment(provider, reference, consent)
        .map_err(|message| Error::new("voice_recordings", message))
}

fn replicate(api: &Api, name: Option<&str>, reference: &[u8], consent: &[u8]) -> Result<Value> {
    let mut voice = json!({"model":GOOGLE_REPLICATION,"type":"replicated","replicated":{
        "source_audio":{"mime_type":"audio/wav","data":STANDARD.encode(reference)},
        "consent_audio":{"mime_type":"audio/wav","data":STANDARD.encode(consent)}
    }});
    if let Some(label) = name {
        voice["display_name"] = json!(label)
    }
    let data = api.post("voices", json!({"store":name.is_some(),"voice":voice}))?;
    if data["type"] != "replicated" {
        return Err(protocol());
    }
    Ok(data)
}

pub fn enroll_temporary<'a>(
    secret: &'a Secret,
    reference: &[u8],
    consent: &[u8],
    cancel: &Cancellation,
) -> Result<TemporaryVoice<'a>> {
    cancel.check()?;
    recordings("google", reference, consent)?;
    let api = Api::new("google", secret, cancel)?;
    let data = replicate(&api, None, reference, consent)?;
    let key = data["key"]
        .as_str()
        .filter(|k| {
            k.starts_with("voicekey_") && k.len() > 9 && k.bytes().all(|b| b.is_ascii_graphic())
        })
        .ok_or_else(protocol)?;
    let expires = expiry(&data)?.ok_or_else(protocol)?;
    cancel.check()?;
    Ok(TemporaryVoice {
        secret,
        key: Secret::new(key.to_owned()),
        expires,
    })
}

fn upload(
    api: &Api,
    path: &str,
    name: &str,
    field: (&str, &str),
    file: &str,
    bytes: &[u8],
) -> Result<Value> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| protocol())?;
    let nonce = u128::from_le_bytes(random);
    let boundary = format!("yecho-{nonce:032x}");
    let mut body = Vec::new();
    for (key, value) in [("name", name), field] {
        body.extend(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{file}\"; filename=\"{file}.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    body.extend_from_slice(bytes);
    body.extend(format!("\r\n--{boundary}--\r\n").as_bytes());
    api.request(
        "POST",
        path,
        &format!("multipart/form-data; boundary={boundary}"),
        body,
    )
}

pub fn enroll(
    provider: &str,
    secret: &Secret,
    name: &str,
    language: &str,
    reference: &[u8],
    consent: &[u8],
    cancel: &Cancellation,
) -> Result<Enrollment> {
    cancel.check()?;
    recordings(provider, reference, consent)?;
    valid_text(name, 128)?;
    if name.chars().any(char::is_control)
        || !matches!(
            (provider, language),
            ("google", "en" | "th") | ("openai", "en")
        )
    {
        return Err(Error::new(
            "voice_consent",
            "Check the name and consent phrase language. Use English for OpenAI",
        ));
    }
    let api = Api::new(provider, secret, cancel)?;
    if api.google {
        let data = replicate(&api, Some(name), reference, consent)?;
        let voice = data["id"].as_str().ok_or_else(protocol)?;
        resource(voice, "voice_")?;
        return Ok(Enrollment {
            voice: voice.into(),
            consent_id: voice.into(),
            expires_at_ms: expiry(&data)?,
        });
    }
    let data = upload(
        &api,
        "audio/voice_consents",
        name,
        ("language", language),
        "recording",
        consent,
    )?;
    let consent_id = data["id"].as_str().ok_or_else(protocol)?;
    resource(consent_id, "cons_")?;
    let result = upload(
        &api,
        "audio/voices",
        name,
        ("consent", consent_id),
        "audio_sample",
        reference,
    );
    let pending = Error::new(
        "voice_pending",
        "OpenAI saved consent but voice creation was not confirmed. Check both resources in this project before retrying",
    );
    let data = result.map_err(|_| pending)?;
    let voice = data["id"].as_str().ok_or(pending)?;
    resource(voice, "voice_").map_err(|_| pending)?;
    Ok(Enrollment {
        voice: voice.into(),
        consent_id: consent_id.into(),
        expires_at_ms: None,
    })
}

pub fn delete_voice(p: &Profile, secret: &Secret, cancel: &Cancellation) -> Result<()> {
    cancel.check()?;
    resource(&p.voice, "voice_")?;
    if !matches!(p.kind.as_str(), "replicated" | "designed") {
        return Err(unsupported());
    }
    let api = Api::new(&p.provider, secret, cancel)?;
    let prefix = if api.google { "voices" } else { "audio/voices" };
    let data = api.request(
        "DELETE",
        &format!("{prefix}/{}", p.voice),
        "application/json",
        vec![],
    )?;
    if !api.google && (data["id"] != p.voice || data["deleted"] != true) {
        return Err(protocol());
    }
    Ok(())
}

pub fn delete_consent(id: &str, secret: &Secret, cancel: &Cancellation) -> Result<()> {
    cancel.check()?;
    resource(id, "cons_")?;
    let api = Api::new("openai", secret, cancel)?;
    let data = api.request(
        "DELETE",
        &format!("audio/voice_consents/{id}"),
        "application/json",
        vec![],
    )?;
    if data["id"] != id || data["deleted"] != true {
        return Err(protocol());
    }
    Ok(())
}
