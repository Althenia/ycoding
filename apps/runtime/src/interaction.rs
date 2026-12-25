use crate::{
    connector::mcp::json,
    convert,
    dispatch::{Dispatcher, Failure, Invocation, RegistrationError},
};
use prost::{Message, Name};
use std::sync::Arc;
use ycoding_core::{
    platform::interaction::{self, Authority},
    tools::policy::Effect,
    ycoding_schema::{DomainDecode, DomainEncode, interaction as schema, session, session_scope},
};
use ycoding_protocol::{domain_json, limits, v5};

pub(crate) fn register(dispatcher: &mut Dispatcher) -> Result<(), RegistrationError> {
    dispatcher.handle("session.interaction.status", status)?;
    dispatcher.handle("session.interaction.detail", detail)?;
    dispatcher.handle("session.interaction.request", request)?;
    dispatcher.handle("session.interaction.preview", preview)?;
    dispatcher.handle("session.interaction.stop", stop)?;
    dispatcher.handle("session.interaction.resume", resume)?;
    dispatcher.handle("session.interaction.control", control)?;
    dispatcher.handle("session.interaction.capabilities", capabilities)?;
    Ok(())
}
fn authority(invocation: &Invocation) -> Result<&Arc<Authority>, Failure> {
    invocation
        .core()?
        .interaction
        .as_ref()
        .ok_or_else(|| Failure::Unavailable("Interaction is not composed".into()))
}
async fn require(invocation: &Invocation, id: &session::Id) -> Result<session::Info, Failure> {
    let core = invocation.core()?;
    let session = core
        .sessions
        .get_async(id)
        .await
        .map_err(|_| Failure::Unavailable("Session store is unavailable".into()))?;
    let Some(session) = session else {
        if let Some(authority) = core.interaction.as_ref() {
            authority.revoke(&convert::readable(id.as_lossless()));
        }
        return Err(Failure::SessionNotFound(convert::readable(
            id.as_lossless(),
        )));
    };
    if session.scope != session_scope::Scope::Bound || session.time.archived.is_some() {
        if let Some(authority) = core.interaction.as_ref() {
            authority.revoke(&convert::readable(id.as_lossless()));
        }
        return Err(Failure::Forbidden(
            "Interaction is unavailable for this Session".into(),
        ));
    }
    Ok(session)
}
pub(crate) async fn status(
    invocation: Invocation,
    request: v5::SessionInteractionStatusRequest,
) -> Result<v5::SessionInteractionStatusResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    require(&invocation, &id).await?;
    let status = report(&authority(&invocation)?.status(&convert::readable(id.as_lossless())))?;
    Ok(v5::SessionInteractionStatusResult {
        data: encode(&status)?,
    })
}
pub(crate) async fn detail(
    invocation: Invocation,
    request: v5::SessionInteractionDetailRequest,
) -> Result<v5::SessionInteractionDetailResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    require(&invocation, &id).await?;
    let session = convert::readable(id.as_lossless());
    let authority = authority(&invocation)?;
    let mut detail = authority.detail(&session);
    if !invocation.remote
        && matches!(
            authority.status(&session)["state"].as_str(),
            Some("unavailable" | "stopped")
        )
        && let Some(generation) = authority.revealed_pill(&session)
    {
        detail["revealed"] = generation.into();
    }
    let detail: schema::Detail = interaction::to_domain(&detail).map_err(failure)?;
    Ok(v5::SessionInteractionDetailResult {
        data: encode(&detail)?,
    })
}
pub(crate) async fn request(
    invocation: Invocation,
    request: v5::SessionInteractionRequestRequest,
) -> Result<v5::SessionInteractionRequestResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    require(&invocation, &id).await?;
    let selection: schema::Selection = decode(&request.payload)?;
    let control = match selection.control {
        None | Some(schema::Control::Background) => interaction::Control::Background,
        Some(schema::Control::Attended) => interaction::Control::Attended,
        Some(schema::Control::ShowMe) => interaction::Control::ShowMe,
    };
    if request.reveal_only == Some(true)
        || request.pill_audio.is_some()
        || request.first_spoken.is_some()
    {
        if [
            request.reveal_only == Some(true),
            request.pill_audio.is_some(),
            request.first_spoken.is_some(),
        ]
        .into_iter()
        .filter(|v| *v)
        .count()
            != 1
        {
            return Err(Failure::Invalid("Choose one pill operation".into()));
        }
        if invocation.remote
            || !matches!(selection.request, schema::Request::Macos)
            || control == interaction::Control::Background
        {
            return Err(Failure::Forbidden(
                "Only a local Mac can show Live control".into(),
            ));
        }
        let owner = convert::readable(id.as_lossless());
        let authority = authority(&invocation)?;
        let utf8 = |wire: &v5::LosslessString| {
            convert::domain(wire)?
                .to_utf8()
                .map_err(|_| Failure::Invalid("Invalid pill text".into()))
        };
        if let Some(audio) = request.pill_audio {
            let generation = audio.generation.as_ref().map(utf8).transpose()?;
            authority
                .pill_audio(
                    &owner,
                    generation.as_deref(),
                    &audio.phase,
                    &utf8(&audio.text)?,
                    audio.level,
                )
                .await
                .map_err(failure)?;
        } else if let Some(instruction) = request.first_spoken {
            authority
                .first_spoken(&owner, &invocation.request_id, &utf8(&instruction)?)
                .map_err(failure)?;
        } else {
            authority
                .reveal_pill(&owner, control)
                .await
                .map_err(failure)?;
        }
        return Ok(v5::SessionInteractionRequestResult {
            data: encode(&report(&authority.status(&owner))?)?,
        });
    }
    let status = authority(&invocation)?
        .request_control(
            &convert::readable(id.as_lossless()),
            interaction::from_domain(&selection.request).map_err(failure)?,
            control,
        )
        .map_err(failure)?;
    let status = report(&status)?;
    Ok(v5::SessionInteractionRequestResult {
        data: encode(&status)?,
    })
}
pub(crate) async fn preview(
    invocation: Invocation,
    request: v5::SessionInteractionPreviewRequest,
) -> Result<v5::SessionInteractionPreviewResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let session = require(&invocation, &id).await?;
    let fence: schema::Fence = decode(&request.query)?;
    let generation = fence
        .generation
        .0
        .to_utf8()
        .map_err(|_| Failure::Invalid("Invalid generation".into()))?;
    let session_id = convert::readable(id.as_lossless());
    let authority = authority(&invocation)?;
    if preview_withheld(invocation.core()?, authority, &id, &session, &generation).await? {
        return encode(&schema::Preview::Unavailable {
            generation: fence.generation.clone(),
        })
        .map(|data| v5::SessionInteractionPreviewResult { data });
    }
    let preview: schema::Preview =
        interaction::to_domain(&authority.preview(&session_id, &generation).await)
            .map_err(failure)?;
    Ok(v5::SessionInteractionPreviewResult {
        data: encode(&preview)?,
    })
}
async fn preview_withheld(
    core: &crate::Core,
    authority: &Authority,
    id: &session::Id,
    session: &session::Info,
    generation: &str,
) -> Result<bool, Failure> {
    let session_id = convert::readable(id.as_lossless());
    let Some(target) = authority.target(&session_id, generation) else {
        return Ok(true);
    };
    let target: schema::Target = interaction::to_domain(&target).map_err(failure)?;
    let (macos, resource) = match target {
        schema::Target::MacosWindow { bundle_id, .. } => (true, bundle_id),
        schema::Target::ChromeTab {
            origin, pathname, ..
        }
        | schema::Target::ChromeOwned {
            origin, pathname, ..
        } => (
            false,
            format!(
                "{}{}",
                convert::readable(&origin),
                convert::readable(&pathname.0)
            )
            .into(),
        ),
    };
    let Ok((_, location)) = core.locations.session_async(id).await else {
        return Ok(true);
    };
    Ok([
        "interaction",
        if macos { "computer" } else { "browser_read" },
    ]
    .into_iter()
    .any(|action| {
        location
            .permissions
            .evaluate_effective(id, session.agent.as_ref(), &action.into(), &resource)
            .map_or(true, |effect| effect == Effect::Deny)
    }))
}
pub(crate) struct TrackStatus {
    pub(crate) bytes: Vec<u8>,
    pub(crate) live: bool,
    pub(crate) capturing: bool,
}
pub(crate) fn track_status(
    authority: &Authority,
    session_id: &str,
    generation: &str,
) -> Option<TrackStatus> {
    let status = authority.status(session_id);
    if status["generation"].as_str() != Some(generation) {
        return None;
    }
    let state = status["state"].as_str().unwrap_or_default().to_owned();
    let data = encode(&report(&status).ok()?).ok()?;
    Some(TrackStatus {
        bytes: v5::SessionInteractionStatusResult { data }.encode_to_vec(),
        live: !matches!(state.as_str(), "stopped" | "unavailable"),
        capturing: matches!(state.as_str(), "active" | "paused"),
    })
}
pub(crate) async fn track_frame(
    core: &crate::Core,
    authority: &Arc<Authority>,
    id: &session::Id,
    generation: &str,
) -> Option<Vec<u8>> {
    let session = core.sessions.get_async(id).await.ok()??;
    if session.scope != session_scope::Scope::Bound
        || session.time.archived.is_some()
        || preview_withheld(core, authority, id, &session, generation)
            .await
            .unwrap_or(true)
    {
        return None;
    }
    let preview: schema::Preview = interaction::to_domain(
        &authority
            .preview(&convert::readable(id.as_lossless()), generation)
            .await,
    )
    .ok()?;
    if !matches!(preview, schema::Preview::Ready { .. }) {
        return None;
    }
    let data = encode(&preview).ok()?;
    Some(v5::SessionInteractionPreviewResult { data }.encode_to_vec())
}
pub(crate) async fn stop(
    invocation: Invocation,
    request: v5::SessionInteractionStopRequest,
) -> Result<v5::SessionInteractionStopResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let fence: schema::Fence = decode(&request.payload)?;
    let generation = fence
        .generation
        .0
        .to_utf8()
        .map_err(|_| Failure::Invalid("Invalid generation".into()))?;
    let session_id = convert::readable(id.as_lossless());
    let authority = authority(&invocation)?;
    let confirmed = authority.stop_confirmed(&session_id, &generation).await;
    require(&invocation, &id).await?;
    let status = report(&authority.status(&session_id))?;
    if !matches!(&status.status,schema::Status::Stopped {generation,..}if generation==&fence.generation)
    {
        return Err(Failure::Conflict(
            "No Interaction matches this generation".into(),
        ));
    }
    if !confirmed {
        return Err(Failure::Conflict(
            "Control was revoked, but the helper did not confirm input was blocked.".into(),
        ));
    }
    Ok(v5::SessionInteractionStopResult {
        data: encode(&status)?,
    })
}
pub(crate) async fn resume(
    invocation: Invocation,
    request: v5::SessionInteractionResumeRequest,
) -> Result<v5::SessionInteractionResumeResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    require(&invocation, &id).await?;
    let fence: schema::Fence = decode(&request.payload)?;
    let generation = fence
        .generation
        .0
        .to_utf8()
        .map_err(|_| Failure::Invalid("Invalid generation".into()))?;
    let session_id = convert::readable(id.as_lossless());
    let authority = authority(&invocation)?;
    let status = report(&authority.status(&session_id))?;
    if !matches!(&status.status,schema::Status::Paused {generation,..}if generation==&fence.generation)
    {
        return Err(Failure::Conflict(
            "No paused Interaction matches this generation".into(),
        ));
    }
    authority.resume(&session_id, &generation).await;
    let status = report(&authority.status(&session_id))?;
    Ok(v5::SessionInteractionResumeResult {
        data: encode(&status)?,
    })
}
pub(crate) async fn control(
    invocation: Invocation,
    request: v5::SessionInteractionControlRequest,
) -> Result<v5::SessionInteractionControlResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    let input: schema::ControlRequest = decode(&request.payload)?;
    if matches!(input.action, schema::ControlAction::Steer) {
        require(&invocation, &id).await?;
    }
    let generation = input
        .generation
        .0
        .to_utf8()
        .map_err(|_| Failure::Invalid("Invalid generation".into()))?;
    let session_id = convert::readable(id.as_lossless());
    let authority = authority(&invocation)?;
    let current = |status: &interaction::Value| {
        status["generation"] == generation.as_str()
            && matches!(status["state"].as_str(), Some("active" | "paused"))
    };
    let status = match input.action {
        schema::ControlAction::Steer => {
            let text = input
                .text
                .as_ref()
                .and_then(|text| text.to_utf8().ok())
                .ok_or_else(|| Failure::Invalid("Steering needs text".into()))?;
            let source = match input.source {
                Some(schema::InputSource::Spoken) => interaction::Source::Spoken,
                _ => interaction::Source::Typed,
            };
            let request = ycoding_core::session::prompt_cache::sha256(&match &input.request_id {
                Some(key) => format!(
                    "client\0{}",
                    key.to_utf8()
                        .map_err(|_| Failure::Invalid("Invalid steer requestID".into()))?
                ),
                None => format!("{}\0{}", invocation.connection_id, invocation.request_id),
            });
            interaction::admission::steer(
                authority,
                &session_id,
                &generation,
                &request,
                &text,
                source,
            )
            .await
            .map_err(failure)?
        }
        schema::ControlAction::Pause => {
            authority.pause(&session_id, &generation, "user_takeover");
            authority.status(&session_id)
        }
        schema::ControlAction::StopAction => authority.stop_action(&session_id, &generation),
        schema::ControlAction::Inhibit => {
            authority.inhibit(&session_id, &generation).await;
            authority.status(&session_id)
        }
    };
    if !matches!(input.action, schema::ControlAction::Steer) {
        require(&invocation, &id).await?;
    }
    if !current(&status) {
        return Err(Failure::Conflict(
            "No live Interaction matches this generation".into(),
        ));
    }
    Ok(v5::SessionInteractionControlResult {
        data: encode(&report(&status)?)?,
    })
}
pub(crate) async fn capabilities(
    invocation: Invocation,
    request: v5::SessionInteractionCapabilitiesRequest,
) -> Result<v5::SessionInteractionCapabilitiesResult, Failure> {
    let id = invocation.session(&request.params.session_id)?;
    require(&invocation, &id).await?;
    let authority = authority(&invocation)?;
    let drivers = authority.capabilities();
    let attended = |key: &str| match drivers.get(key) {
        None => "unknown",
        Some(report)
            if report["modes"]
                .as_array()
                .is_some_and(|m| m.contains(&interaction::Value::from("attended"))) =>
        {
            "granted"
        }
        Some(_) => "unsupported",
    };
    let permission = |name: &str| {
        drivers["macos"]["permissions"][name]
            .as_str()
            .filter(|state| matches!(*state, "granted" | "missing" | "unsupported"))
            .unwrap_or("unknown")
    };
    let mut destinations = authority
        .resolved_destinations(&convert::readable(id.as_lossless()))
        .await;
    for component in ["planner", "visual"] {
        if destinations[component]["kind"].as_str().is_none() {
            destinations[component] = object([("kind", "unknown".into())]);
        }
    }
    let value = object([
        (
            "capabilities",
            object([
                ("accessibility", permission("accessibility").into()),
                ("screenRecording", permission("screenRecording").into()),
                ("helperAttended", attended("macos").into()),
                ("extensionAttended", attended("chrome").into()),
            ]),
        ),
        (
            "destinations",
            object([
                ("planner", destinations["planner"].take()),
                ("visual", destinations["visual"].take()),
            ]),
        ),
        ("machine", machine().into()),
    ]);
    let mut capabilities: schema::Capabilities = interaction::to_domain(&value).map_err(failure)?;
    if !invocation.remote {
        let speech = authority.speech();
        capabilities.speech = Some(schema::Speech {
            input: match speech.input {
                interaction::planner::SpeechInput::Off => schema::SpeechInput::Off,
                interaction::planner::SpeechInput::System => schema::SpeechInput::System,
                interaction::planner::SpeechInput::Local => schema::SpeechInput::Local,
            },
            output: match speech.output {
                interaction::planner::SpeechOutput::System => schema::SpeechOutput::System,
                interaction::planner::SpeechOutput::Silent => schema::SpeechOutput::Silent,
            },
            language: speech.language.as_deref().map(Into::into),
            voice: speech.voice.as_deref().map(Into::into),
            local_model: speech.local_model.as_deref().map(Into::into),
            stop_phrases: speech
                .stop_phrases
                .iter()
                .map(|s| s.as_str().into())
                .collect(),
        });
        capabilities.pill = Some(authority.has_pill());
    }
    Ok(v5::SessionInteractionCapabilitiesResult {
        data: encode(&capabilities)?,
    })
}
fn object<const N: usize>(fields: [(&str, interaction::Value); N]) -> interaction::Value {
    interaction::Value::from_iter(fields)
}
fn report(status: &interaction::Value) -> Result<schema::Report, Failure> {
    let mut status = status.clone();
    if matches!(status["state"].as_str(), Some("active" | "paused")) {
        status["machine"] = machine().into();
    }
    interaction::to_domain(&status).map_err(failure)
}
fn machine() -> String {
    let mut buffer = [0u8; 256];
    let named = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0;
    let name = named
        .then(|| std::ffi::CStr::from_bytes_until_nul(&buffer).ok())
        .flatten()
        .and_then(|name| name.to_str().ok())
        .unwrap_or_default();
    let name = name.strip_suffix(".local").unwrap_or(name);
    let name: String = name.chars().filter(|c| !c.is_control()).take(128).collect();
    if name.is_empty() {
        "This Mac".into()
    } else {
        name
    }
}
fn decode<T: DomainDecode, Q: Message + Name>(message: &Q) -> Result<T, Failure> {
    let value = domain_json::decode(&Q::full_name(), &message.encode_to_vec())
        .map_err(|_| Failure::Invalid("Malformed Interaction payload".into()))?;
    T::decode(&json::value(&value))
        .map_err(|_| Failure::Invalid("Invalid Interaction input".into()))
}
fn encode<R: Message + Name + Default>(value: &impl DomainEncode) -> Result<R, Failure> {
    let bytes = domain_json::encode(
        &R::full_name(),
        &convert::json_domain(&value.encode()),
        limits::INLINE_BODY_BYTES as usize,
    )
    .map_err(|_| Failure::Unavailable("Interaction result cannot be encoded".into()))?;
    R::decode(bytes.as_slice())
        .map_err(|_| Failure::Unavailable("Interaction result cannot be decoded".into()))
}
fn failure(error: interaction::Error) -> Failure {
    match error.0 {
        "stale" | "busy" => Failure::Conflict(error.to_string()),
        "invalid" => Failure::Invalid(error.to_string()),
        "admission_failed" => Failure::Unavailable("The instruction could not be admitted".into()),
        _ => Failure::Unavailable(error.to_string()),
    }
}
