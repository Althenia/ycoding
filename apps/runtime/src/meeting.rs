mod review;

use crate::{
    convert::{self, text},
    dispatch::{Dispatcher, Failure, Invocation, RegistrationError},
    ids,
    production::meeting::{LocationMeeting, local_media_owner},
    session_create, session_ingress,
};
use std::sync::Arc;
use ycoding_core::{
    meeting::participant::{
        CaptureChoice, CaptureSource, CaptureState, Control, Coordinator, Error, Join, Overrides,
        Snapshot, Start, Summary, capture_evidence_from_database, evidence_from_database,
        list_from_database, rename_in_database,
    },
    meeting::runtime::MeetingRuntime,
    meeting::store::{CaptureMeeting, MeetingDatabase},
    session::{pending, prompt_cache::sha256},
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonPath, JsonValue, LosslessString, ObjectDecoder,
        ObjectEncoder, domain, location,
        meeting::{Mode, Phase},
        session_delivery, session_pending,
    },
    ycoding_store::{resources::ExternalInvocation, session::Document},
};
use ycoding_protocol::v5;

pub fn register(dispatcher: &mut Dispatcher) -> Result<(), RegistrationError> {
    dispatcher.handle("meeting.capabilities", capabilities)?;
    dispatcher.handle("meeting.start", start)?;
    dispatcher.handle("meeting.join", join)?;
    dispatcher.handle("meeting.snapshot", snapshot)?;
    dispatcher.handle("meeting.control", control)?;
    dispatcher.handle("meeting.prompt", prompt)?;
    dispatcher.handle("meeting.speak", speak)?;
    dispatcher.handle("meeting.leave", leave)?;
    dispatcher.handle("meeting.intelligence", intelligence)?;
    dispatcher.handle("meeting.list", list)?;
    dispatcher.handle("meeting.rename", rename)?;
    dispatcher.handle("meeting.review", review::review)?;
    dispatcher.handle("meeting.revise", review::revise)
}

fn failed(error: Error) -> Failure {
    match error {
        Error::Invalid(reason) => Failure::Invalid(reason.into()),
        Error::Unavailable(reason) => Failure::Unavailable(reason.into()),
        Error::Conflict(reason) => Failure::Conflict(reason.into()),
    }
}

fn read(value: &v5::LosslessString) -> Result<String, Failure> {
    convert::domain(value)?
        .to_utf8()
        .map_err(|_| Failure::Invalid("Meeting text must be valid Unicode".into()))
}
fn optional(value: &Option<v5::LosslessString>) -> Result<Option<String>, Failure> {
    value.as_ref().map(read).transpose()
}
fn mode(value: &v5::LosslessString) -> Result<Mode, Failure> {
    Mode::decode(&JsonValue::String(convert::domain(value)?))
        .map_err(|_| Failure::Invalid("Unknown Meeting voice mode".into()))
}

struct Target {
    coordinator: Arc<Coordinator>,
    meeting: Option<Arc<LocationMeeting>>,
    location: location::Ref,
}

enum Resolved {
    Ready {
        coordinator: Arc<Coordinator>,
        meeting: Option<Arc<LocationMeeting>>,
        location: location::Ref,
    },
    Lazy {
        meeting: Arc<LocationMeeting>,
        location: location::Ref,
    },
}

async fn resolve(
    invocation: &Invocation,
    query: &v5::LocationQuery,
) -> Result<Option<Resolved>, Failure> {
    if invocation.mcp.is_some()
        || invocation.external.is_some()
        || invocation.remote
            && (query.location.is_some()
                || !matches!(
                    invocation.scope.target,
                    Some(v5::scope::Target::Workspace(_))
                ))
    {
        return Err(Failure::Unauthorized(
            "Meeting requires an owner and backend-resolved workspace".into(),
        ));
    }
    let services = invocation.location_async(query.location.as_ref()).await?;
    let location = location::Ref {
        directory: services.info.directory.clone(),
        workspace_id: services.info.workspace_id.clone(),
    };
    let Some(production) = services.production.as_ref() else {
        return Ok(None);
    };
    if let Some(coordinator) = production
        .participant
        .clone()
        .or_else(|| production.meeting.as_ref().and_then(|m| m.coordinator()))
    {
        return Ok(Some(Resolved::Ready {
            coordinator,
            meeting: production.meeting.clone(),
            location,
        }));
    }
    Ok(production
        .meeting
        .clone()
        .map(|meeting| Resolved::Lazy { meeting, location }))
}

async fn target(invocation: &Invocation, query: &v5::LocationQuery) -> Result<Target, Failure> {
    match resolve(invocation, query).await? {
        Some(Resolved::Ready {
            coordinator,
            meeting,
            location,
        }) => Ok(Target {
            coordinator,
            meeting,
            location,
        }),
        Some(Resolved::Lazy { .. }) => Err(failed(Error::Conflict(
            "Select the current meeting before continuing",
        ))),
        None => Err(Failure::Unavailable(
            "Enable Meeting with ycoding-runtime serve --meeting".into(),
        )),
    }
}

async fn target_or_start(
    invocation: &Invocation,
    query: &v5::LocationQuery,
) -> Result<Target, Failure> {
    match resolve(invocation, query).await? {
        Some(Resolved::Ready {
            coordinator,
            meeting,
            location,
        }) => Ok(Target {
            coordinator,
            meeting,
            location,
        }),
        Some(Resolved::Lazy { meeting, location }) => {
            let coordinator = meeting.start().await.map_err(Failure::Unavailable)?;
            Ok(Target {
                coordinator,
                meeting: Some(meeting),
                location,
            })
        }
        None => Err(Failure::Unavailable(
            "Enable Meeting with ycoding-runtime serve --meeting".into(),
        )),
    }
}

async fn capabilities(
    invocation: Invocation,
    request: v5::MeetingCapabilitiesRequest,
) -> Result<v5::MeetingCapabilities, Failure> {
    if invocation.mcp.is_some()
        || invocation.external.is_some()
        || invocation.remote
            && (request.query.location.is_some()
                || !matches!(
                    invocation.scope.target,
                    Some(v5::scope::Target::Workspace(_))
                ))
    {
        return Err(Failure::Unauthorized(
            "Meeting requires an owner and backend-resolved workspace".into(),
        ));
    }
    let services = invocation
        .location_async(request.query.location.as_ref())
        .await?;
    let include_routes = request.include_voice_routes == Some(true);
    let (has_meeting, meeting, voice, routes) = match services.production.as_ref() {
        Some(production) => {
            let configuration = production.configuration.clone();
            let route_source = if include_routes {
                Some((invocation.core()?.clone(), production.models.catalog()))
            } else {
                None
            };
            let (meeting, voice, routes) = ycoding_core::exec::spawn_blocking(move || {
                let snapshot = configuration.snapshot().ok()?;
                let routes = route_source
                    .map(|(core, catalog)| crate::voice::routes(&core, &snapshot, &catalog));
                Some((snapshot.meeting(), snapshot.voice(), routes))
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                (
                    production.configuration.meeting(),
                    production.configuration.voice(),
                    None,
                )
            });
            (
                production.participant.is_some() || production.meeting.is_some(),
                meeting,
                voice,
                routes,
            )
        }
        None => (false, Default::default(), Default::default(), None),
    };
    let meeting_route = meeting.selected();
    let meeting_profile = meeting.profile();
    let voice_routes = include_routes.then(|| routes.unwrap_or_default());
    let voice_configured = voice_routes.as_ref().map_or_else(
        || voice.is_configured(),
        |routes| !routes.choices.is_empty(),
    );
    let voice_issue = if include_routes && voice_configured {
        None
    } else {
        voice.setup_issue()
    };
    let voice_profile = voice.profile().filter(|_| voice_routes.is_none());
    let setup_issue = if !has_meeting {
        if meeting.enable {
            Some("Meeting runtime is unavailable for this Location".to_owned())
        } else {
            meeting.setup_issue()
        }
    } else {
        meeting.setup_issue()
    };
    Ok(v5::MeetingCapabilities {
        enabled: has_meeting && meeting.enable,
        configured: meeting_profile.is_some(),
        providers: vec![text("openai"), text("google")],
        default_provider: Some(text(meeting.provider.as_str())),
        default_model: Some(text(&meeting_route.model)),
        default_profile: meeting_profile.map(text),
        default_voice: Some(text(&meeting_route.voice)),
        setup_issue: setup_issue.as_deref().map(text),
        voice_enabled: Some(voice.enable),
        voice_configured: Some(voice_configured),
        voice_provider: Some(text(voice.provider.as_str())),
        voice_profile: voice_profile.map(text),
        voice_setup_issue: voice_issue.as_deref().map(text),
        voice_routes,
    })
}

fn wire(snapshot: Snapshot, include_channels: bool) -> Result<v5::MeetingSnapshot, Failure> {
    let engineering_model = snapshot
        .engineering_model
        .map(|m| convert::model_ref(&m.encode()))
        .transpose()
        .map_err(|_| Failure::Invalid("Invalid engineering model".into()))?;
    Ok(v5::MeetingSnapshot {
        meeting_id: Some(text(&snapshot.meeting_id)),
        session_id: Some(convert::wire(snapshot.session_id.as_lossless())),
        title: Some(text(&snapshot.title)),
        phase: text(snapshot.phase.as_str()),
        mode: text(snapshot.mode.as_str()),
        muted: snapshot.muted,
        speaking_enabled: snapshot.speaking_enabled,
        live_provider: Some(text(&snapshot.live.provider)),
        live_model: Some(text(&snapshot.live.model)),
        live_profile: Some(text(&snapshot.live.profile)),
        voice: Some(text(&snapshot.live.voice)),
        engineering_model,
        revision: snapshot.revision,
        reason: snapshot.reason.map(text),
        dropped_audio_ms: snapshot.dropped_audio_ms,
        latency_ms: snapshot.latency_ms,
        partial_transcript: snapshot.partial_transcript.as_deref().map(text),
        partial_segment_id: snapshot
            .partial_segment_id
            .as_deref()
            .filter(|s| include_channels && !s.is_empty() && s.encode_utf16().count() <= 128)
            .map(text),
        partial_start_ms: snapshot.partial_start_ms.filter(|_| include_channels),
        speaking: snapshot.speaking,
        source: snapshot.source.map(|s| text(s.as_str())),
        include_mic: snapshot.include_mic,
        capture_state: snapshot.capture_state.map(|state| text(state.as_str())),
    })
}

fn capture_choice(
    source: &Option<v5::LosslessString>,
    microphone: Option<bool>,
) -> Result<Option<CaptureChoice>, Failure> {
    let Some(source) = optional(source)? else {
        return if microphone.is_some() {
            Err(Failure::Invalid(
                "Select a capture source before including a microphone".into(),
            ))
        } else {
            Ok(None)
        };
    };
    Ok(Some(CaptureChoice {
        source: CaptureSource::parse(&source)
            .ok_or_else(|| Failure::Invalid("Unknown Meeting capture source".into()))?,
        include_mic: microphone.unwrap_or(false),
    }))
}

async fn capture_host(
    invocation: &Invocation,
    query: &v5::LocationQuery,
) -> Result<Option<Arc<LocationMeeting>>, Failure> {
    let services = invocation.location_async(query.location.as_ref()).await?;
    let host = services
        .production
        .as_ref()
        .and_then(|production| production.meeting.clone())
        .ok_or_else(|| {
            Failure::Unavailable("Meeting capture is unavailable for this Location".into())
        })?;
    if let Some(issue) = host.settings().await.setup_issue() {
        return Err(Failure::Unavailable(issue));
    }
    Ok((!invocation.remote).then_some(host))
}

async fn capture_result(
    coordinator: &Coordinator,
    snapshot: Snapshot,
    request: &str,
    host: Option<Arc<LocationMeeting>>,
) -> Result<v5::MeetingSnapshot, Failure> {
    if let Some(host) = host
        && snapshot.capture_state == Some(CaptureState::Pending)
    {
        coordinator
            .runtime()
            .present_capture(&snapshot.meeting_id, request, async |key| {
                host.present_capture_page(key).await
            })
            .await;
        let current = coordinator
            .snapshot(Some(&snapshot.meeting_id))
            .map_err(failed)?
            .ok_or_else(|| Failure::Conflict("Meeting changed".into()))?;
        return wire(current, false);
    }
    wire(snapshot, false)
}

struct MediaActivation<'a> {
    meeting: &'a LocationMeeting,
    owner: String,
    token: u64,
    committed: bool,
}

impl<'a> MediaActivation<'a> {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for MediaActivation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.meeting.release_private_media(&self.owner, self.token);
        }
    }
}

fn activate_local_media<'a>(
    remote: bool,
    connection_id: &str,
    meeting: Option<&'a LocationMeeting>,
) -> Result<Option<MediaActivation<'a>>, Failure> {
    if remote {
        return Ok(None);
    }
    let Some(meeting) = meeting else {
        return Ok(None);
    };
    let owner = local_media_owner(connection_id).ok_or_else(|| {
        Failure::Invalid("Select a valid local client connection before activating media".into())
    })?;
    let Some(token) = meeting
        .activate_private_media(&owner)
        .map_err(|error| match error.code {
            "media_busy" | "media_host_mismatch" | "media_superseded" => {
                Failure::Conflict(error.message.into())
            }
            "shutdown" | "media_exhausted" | "host_unavailable" => {
                Failure::Unavailable(error.message.into())
            }
            _ => Failure::Invalid(error.message.into()),
        })?
    else {
        return Ok(None);
    };
    Ok(Some(MediaActivation {
        meeting,
        owner,
        token,
        committed: false,
    }))
}

async fn start(
    invocation: Invocation,
    request: v5::MeetingStartRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let capture = capture_choice(&request.capture_source, request.include_mic)?;
    let target = target_or_start(&invocation, &request.query).await?;
    let host = if capture.is_some() {
        capture_host(&invocation, &request.query).await?
    } else {
        None
    };
    let remote = invocation.remote;
    let connection_id = invocation.connection_id.clone();
    let media = if capture.is_some() {
        activate_local_media(remote, &connection_id, target.meeting.as_deref())?
    } else {
        None
    };
    let request_id = read(&request.request_id)?;
    let title = optional(&request.title)?.unwrap_or_else(|| "Meeting".into());
    let checked = session_create::session_title(title.as_str().into())?;
    let session_id = ids::session_id()
        .map_err(|_| Failure::Unavailable("Session ID generation failed".into()))?;
    let start = Start {
        capture,
        request_id: request_id.clone(),
        session_id: session_id.clone(),
        title,
        engineering_model: request
            .engineering_model
            .as_ref()
            .map(session_ingress::model_ref)
            .transpose()?,
        live: Overrides {
            provider: optional(&request.live_provider)?,
            model: optional(&request.live_model)?,
            profile: optional(&request.live_profile)?,
            voice: optional(&request.voice)?,
        },
    };
    let location = if invocation.remote {
        None
    } else {
        target
            .location
            .workspace_id
            .as_ref()
            .map(|id| v5::LocationRef {
                directory: convert::wire(target.location.directory.as_lossless()),
                workspace_id: Some(convert::wire(id.as_lossless())),
            })
    };
    let create = async move {
        let result = session_create::create(
            invocation,
            v5::SessionCreateRequest {
                payload: v5::SessionCreateRequestPayload {
                    id: Some(convert::wire(session_id.as_lossless())),
                    title: Some(convert::wire(&checked)),
                    location,
                    model: request.engineering_model,
                    ..Default::default()
                },
            },
        )
        .await
        .map_err(|_| {
            Error::Unavailable("Engineering Session creation failed; check model and Location")
        })?;
        convert::identifier(&result.data.id)
            .map_err(|_| Error::Unavailable("Invalid engineering Session identity"))
    };
    let snapshot = target
        .coordinator
        .start(start, create)
        .await
        .map_err(failed)?;
    let snapshot = capture_result(&target.coordinator, snapshot, &request_id, host).await?;
    if let Some(guard) = media {
        guard.commit();
    }
    Ok(snapshot)
}

fn capture_wire(meeting: CaptureMeeting) -> v5::MeetingSnapshot {
    let reason = match meeting.phase {
        Phase::Reconnecting => {
            Some("Capture was interrupted. Retry continues this meeting; Stop ends it")
        }
        _ => meeting.paused.then_some("Paused"),
    };
    v5::MeetingSnapshot {
        meeting_id: Some(text(&meeting.meeting_id)),
        session_id: Some(text(&meeting.session_id)),
        title: Some(text(&meeting.title)),
        phase: text(meeting.phase.as_str()),
        mode: text(Mode::Listen.as_str()),
        muted: meeting.paused,
        capture_state: meeting.capture_state.map(|state| text(state.as_str())),
        revision: meeting.revision,
        reason: reason.map(text),
        ..Default::default()
    }
}

fn idle() -> v5::MeetingSnapshot {
    v5::MeetingSnapshot {
        phase: text(Phase::Idle.as_str()),
        mode: text(Mode::DEFAULT.as_str()),
        ..Default::default()
    }
}

async fn capture_of(
    runtime: Arc<MeetingRuntime>,
    id: Option<String>,
) -> Result<Option<CaptureMeeting>, Failure> {
    ycoding_core::exec::spawn_blocking(move || runtime.capture_meeting(id.as_deref()))
        .await
        .map_err(|_| Failure::Unavailable("Meeting history task failed".into()))?
        .map_err(|error| Failure::Unavailable(error.0))
}

#[derive(Clone, Copy)]
enum CaptureAction {
    Stop,
    Retry,
    Pause(bool),
}

async fn capture_apply(
    invocation: &Invocation,
    query: &v5::LocationQuery,
    id: &str,
    action: CaptureAction,
) -> Result<Option<v5::MeetingSnapshot>, Failure> {
    let (runtime, meeting) = match resolve(invocation, query).await? {
        Some(Resolved::Ready { coordinator, .. }) => {
            let runtime = coordinator.runtime().clone();
            let Some(meeting) = capture_of(runtime.clone(), Some(id.into())).await? else {
                return Ok(None);
            };
            (runtime, meeting)
        }
        Some(Resolved::Lazy { meeting, .. }) => {
            if meeting
                .capture_meeting(Some(id.into()))
                .await
                .map_err(Failure::Unavailable)?
                .is_none()
            {
                return Ok(None);
            }
            let runtime = meeting
                .start()
                .await
                .map_err(Failure::Unavailable)?
                .runtime()
                .clone();
            let Some(meeting) = capture_of(runtime.clone(), Some(id.into())).await? else {
                return Ok(None);
            };
            (runtime, meeting)
        }
        None => return Ok(None),
    };
    let conflict = |error: ycoding_core::meeting::runtime::RuntimeError| Failure::Conflict(error.0);
    match action {
        CaptureAction::Pause(paused) => {
            return runtime
                .pause_capture(id, paused)
                .await
                .map(|meeting| Some(capture_wire(meeting)))
                .map_err(conflict);
        }
        CaptureAction::Stop if meeting.phase == Phase::Left => {}
        CaptureAction::Stop => runtime.stop_capture(id).await.map_err(conflict)?,
        CaptureAction::Retry => runtime.retry_capture(id).await.map_err(conflict)?,
    }
    Ok(capture_of(runtime, Some(id.into()))
        .await?
        .map(capture_wire))
}

async fn snapshot(
    invocation: Invocation,
    request: v5::MeetingSnapshotRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let target = match resolve(&invocation, &request.query).await? {
        Some(Resolved::Ready {
            coordinator,
            location,
            meeting,
        }) => Target {
            coordinator,
            location,
            meeting,
        },
        Some(Resolved::Lazy { meeting, .. }) => {
            let wanted = optional(&request.meeting_id)?;
            let running = meeting
                .capture_meeting(None)
                .await
                .map_err(Failure::Unavailable)?;
            if running.is_some()
                && let Err(error) = meeting.start().await
            {
                tracing::warn!(%error, "Meeting service did not start for the running meeting");
            }
            return match running {
                Some(running) if wanted.as_ref().is_none_or(|id| *id == running.meeting_id) => {
                    Ok(capture_wire(running))
                }
                _ if wanted.is_none() => Ok(idle()),
                _ => Err(failed(Error::Conflict(
                    "Select the current meeting before continuing",
                ))),
            };
        }
        None => {
            return Err(Failure::Unavailable(
                "Enable Meeting with ycoding-runtime serve --meeting".into(),
            ));
        }
    };
    let wanted = optional(&request.meeting_id)?;
    let participant = target.coordinator.snapshot(None).map_err(failed)?;
    let selected = wanted.as_ref().map_or_else(
        || {
            participant
                .as_ref()
                .is_some_and(|snapshot| !Coordinator::ended(snapshot))
        },
        |id| {
            participant
                .as_ref()
                .is_some_and(|snapshot| snapshot.meeting_id == *id)
        },
    );
    if !selected {
        let running = capture_of(target.coordinator.runtime().clone(), None).await?;
        if let Some(running) = running
            && wanted.as_ref().is_none_or(|id| *id == running.meeting_id)
        {
            return Ok(capture_wire(running));
        }
    }
    match target
        .coordinator
        .snapshot(wanted.as_deref())
        .map_err(failed)?
    {
        Some(mut s) => {
            if let Some(info) = invocation
                .core()?
                .sessions
                .get_cached_async(&s.session_id)
                .await
                .map_err(|_| Failure::Unavailable("Session state unavailable".into()))?
                && info.info.location == target.location
            {
                s.engineering_model = info.info.model.clone()
            }
            wire(s, request.include_transcript_channels == Some(true))
        }
        None => Ok(idle()),
    }
}

async fn join(
    invocation: Invocation,
    request: v5::MeetingJoinRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let target = target(&invocation, &request.query).await?;
    let source = match optional(&request.source)? {
        Some(value) => Some(
            CaptureSource::parse(&value)
                .ok_or_else(|| Failure::Invalid("Unknown Meeting capture source".into()))?,
        ),
        None => None,
    };
    let join = Join {
        meet: read(&request.meet)?,
        mode: request
            .mode
            .as_ref()
            .map(mode)
            .transpose()?
            .unwrap_or(Mode::DEFAULT),
        speaking_enabled: request.speaking_enabled,
        source,
        include_mic: request.include_mic,
    };
    let media = activate_local_media(
        invocation.remote,
        &invocation.connection_id,
        target.meeting.as_deref(),
    )?;
    let snapshot = target
        .coordinator
        .join(
            &read(&request.meeting_id)?,
            &read(&request.request_id)?,
            join,
        )
        .await
        .map_err(failed)?;
    let denied = snapshot.phase == Phase::Denied;
    let result = wire(snapshot, false)?;
    if !denied && let Some(guard) = media {
        guard.commit();
    }
    Ok(result)
}

async fn apply(
    invocation: Invocation,
    query: v5::LocationQuery,
    meeting: v5::LosslessString,
    request: v5::LosslessString,
    action: Control,
) -> Result<v5::MeetingSnapshot, Failure> {
    let target = target(&invocation, &query).await?;
    let id = read(&meeting)?;
    let request = read(&request)?;
    let sharing = matches!(action, Control::Capture(_))
        || matches!(action, Control::Retry)
            && target
                .coordinator
                .snapshot(Some(&id))
                .map_err(failed)?
                .is_some_and(|room| room.capture_state.is_some());
    let host = if sharing {
        capture_host(&invocation, &query).await?
    } else {
        None
    };
    let snapshot = target
        .coordinator
        .control(&id, &request, action)
        .await
        .map_err(failed)?;
    capture_result(&target.coordinator, snapshot, &request, host).await
}

async fn control(
    invocation: Invocation,
    request: v5::MeetingControlRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let name = read(&request.action)?;
    let choice = capture_choice(&request.capture_source, request.include_mic)?;
    if name != "capture" && choice.is_some() {
        return Err(Failure::Invalid(
            "A source and microphone apply only to capture".into(),
        ));
    }
    let capture = match (name.as_str(), request.mode.as_ref()) {
        ("pause", None) => Some(CaptureAction::Pause(true)),
        ("resume", None) => Some(CaptureAction::Pause(false)),
        ("retry", None) => Some(CaptureAction::Retry),
        _ => None,
    };
    if let Some(action) = capture
        && let Some(snapshot) = capture_apply(
            &invocation,
            &request.query,
            &read(&request.meeting_id)?,
            action,
        )
        .await?
    {
        return Ok(snapshot);
    }
    let action = match (name.as_str(), request.mode.as_ref()) {
        ("capture", None) => Control::Capture(
            choice.ok_or_else(|| Failure::Invalid("Select a capture source".into()))?,
        ),
        ("mute", None) => Control::Mute(true),
        ("unmute", None) => Control::Mute(false),
        ("pause", None) => Control::Pause,
        ("resume", None) => Control::Resume,
        ("retry", None) => Control::Retry,
        ("interrupt", None) => Control::Interrupt,
        ("enable-speaking", None) => Control::EnableSpeaking(true),
        ("disable-speaking", None) => Control::EnableSpeaking(false),
        ("mode", Some(value)) => Control::Mode(mode(value)?),
        _ => {
            return Err(Failure::Invalid(
                "Unknown or incomplete Meeting control".into(),
            ));
        }
    };
    apply(
        invocation,
        request.query,
        request.meeting_id,
        request.request_id,
        action,
    )
    .await
}
async fn speak(
    invocation: Invocation,
    request: v5::MeetingSpeakRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    apply(
        invocation,
        request.query,
        request.meeting_id,
        request.request_id,
        Control::Speak {
            reviewed: request.reviewed,
            text: read(&request.text)?,
        },
    )
    .await
}
async fn leave(
    invocation: Invocation,
    request: v5::MeetingLeaveRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let release_owner = (!invocation.remote)
        .then(|| local_media_owner(&invocation.connection_id))
        .flatten();
    let release_meeting = if release_owner.is_some() {
        match resolve(&invocation, &request.query).await? {
            Some(Resolved::Ready { meeting, .. }) => meeting,
            _ => None,
        }
    } else {
        None
    };
    if let Some(snapshot) = capture_apply(
        &invocation,
        &request.query,
        &read(&request.meeting_id)?,
        CaptureAction::Stop,
    )
    .await?
    {
        if let (Some(meeting), Some(owner)) = (release_meeting, release_owner) {
            meeting.release_private_media_owner(&owner);
        }
        return Ok(snapshot);
    }
    let snapshot = apply(
        invocation,
        request.query,
        request.meeting_id,
        request.request_id,
        Control::Leave,
    )
    .await?;
    if let (Some(meeting), Some(owner)) = (release_meeting, release_owner) {
        meeting.release_private_media_owner(&owner);
    }
    Ok(snapshot)
}

async fn prompt(
    invocation: Invocation,
    request: v5::MeetingPromptRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let target = target(&invocation, &request.query).await?;
    let id = read(&request.meeting_id)?;
    let prompt = target
        .coordinator
        .prompt(
            &id,
            &read(&request.request_id)?,
            read(&request.text)?,
            request.include_transcript.unwrap_or(false),
        )
        .await
        .map_err(failed)?;
    let core = invocation.core()?;
    let info = core
        .sessions
        .get_async(&prompt.session_id)
        .await
        .map_err(|_| Failure::Unavailable("Session state unavailable".into()))?
        .ok_or_else(|| Failure::Conflict("Engineering Session was removed".into()))?;
    if info.location != target.location
        || info.parent_id.is_some()
        || info.time.archived.is_some()
        || info.revert.is_some()
    {
        return Err(Failure::Conflict(
            "Engineering Session is no longer available at this Location".into(),
        ));
    }
    if invocation.remote {
        crate::remote_derived::target::verify_async(core, &prompt.session_id).await?;
    }
    let input = pending::Request {
        id: prompt.input_id,
        session_id: prompt.session_id,
        input: session_pending::Message::User(session_pending::UserMessage {
            data: session_pending::UserData {
                text: prompt.text.into(),
                agents: None,
                files: None,
                metadata: None,
            },
            delivery: session_delivery::Delivery::Steer,
        }),
        event_id: ids::event_id()
            .map_err(|_| Failure::Unavailable("Event identity unavailable".into()))?,
        created: ids::now_millis(),
    };
    core.execution.prompt_meeting(input,target.location).await.map_err(|_|Failure::Conflict("Engineering prompt admission failed; check the Session before retrying with the same request ID".into()))?;
    wire(
        target
            .coordinator
            .snapshot(Some(&id))
            .map_err(failed)?
            .ok_or_else(|| Failure::Conflict("Meeting changed".into()))?,
        false,
    )
}

fn bounded(value: &str, max: usize) -> v5::LosslessString {
    let mut remaining = max;
    let count = value
        .chars()
        .take_while(|ch| {
            if let Some(n) = remaining.checked_sub(ch.len_utf16()) {
                remaining = n;
                true
            } else {
                false
            }
        })
        .map(char::len_utf8)
        .sum::<usize>();
    text(&value[..count])
}
fn wire_summary(summary: Summary) -> v5::MeetingSummary {
    v5::MeetingSummary {
        meeting_id: text(&summary.meeting_id),
        session_id: summary.session_id.as_deref().map(text),
        title: bounded(&summary.title, 256),
        status: text(&summary.status),
        updated_at: text(&summary.updated_at),
        created_at: text(&summary.created_at),
        elapsed_ms: summary.elapsed_ms,
    }
}

fn length_prefixed(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        out.push_str(&part.len().to_string());
        out.push(':');
        out.push_str(part);
        out.push(';');
    }
    out
}

fn rename_document(value: JsonValue) -> Result<Document<domain::Json>, Failure> {
    let json = domain::Json::new(value)
        .map_err(|_| Failure::Unavailable("Meeting rename receipt unavailable".into()))?;
    Document::from_domain(&json)
        .map_err(|_| Failure::Unavailable("Meeting rename receipt unavailable".into()))
}

fn encode_summary_outcome(summary: &Summary) -> Result<Document<domain::Json>, Failure> {
    let session_id = summary.session_id.as_deref().map(LosslessString::from);
    let elapsed_ms = summary.elapsed_ms.map(|value| value as f64);
    rename_document(
        ObjectEncoder::new()
            .field("type", "completed")
            .field("meeting_id", summary.meeting_id.as_str())
            .optional("session_id", &session_id)
            .field("title", summary.title.as_str())
            .field("status", summary.status.as_str())
            .field("created_at", summary.created_at.as_str())
            .field("updated_at", summary.updated_at.as_str())
            .optional("elapsed_ms", &elapsed_ms)
            .finish(),
    )
}

fn encode_failed_outcome(error: Error) -> Result<Document<domain::Json>, Failure> {
    let (kind, message) = match error {
        Error::Invalid(message) => ("invalid", message),
        Error::Conflict(message) => ("conflict", message),
        Error::Unavailable(message) => ("unavailable", message),
    };
    rename_document(
        ObjectEncoder::new()
            .field("type", "failed")
            .field("kind", kind)
            .field("message", message)
            .finish(),
    )
}

fn decode_summary_outcome(row: &ExternalInvocation) -> Result<Summary, Failure> {
    let outcome = row
        .outcome
        .as_ref()
        .ok_or_else(|| Failure::Conflict("Meeting rename receipt is incomplete".into()))?
        .domain()
        .map_err(|_| Failure::Conflict("Meeting rename receipt is unreadable".into()))?;
    let path = JsonPath::default();
    let object = ObjectDecoder::new(outcome.as_value(), &path)
        .map_err(|_| Failure::Conflict("Meeting rename receipt is unreadable".into()))?;
    let text_field = |key: &str| -> Result<String, Failure> {
        object
            .field::<LosslessString>(key)
            .map_err(|_| Failure::Conflict("Meeting rename receipt is unreadable".into()))?
            .to_utf8()
            .map_err(|_| Failure::Conflict("Meeting rename receipt is unreadable".into()))
    };
    let session_id = match object.optional::<LosslessString>("session_id") {
        Ok(Some(value)) => Some(
            value
                .to_utf8()
                .map_err(|_| Failure::Conflict("Meeting rename receipt is unreadable".into()))?,
        ),
        Ok(None) => None,
        Err(_) => {
            return Err(Failure::Conflict(
                "Meeting rename receipt is unreadable".into(),
            ));
        }
    };
    let elapsed_ms = match object.optional::<f64>("elapsed_ms") {
        Ok(Some(value)) if value.is_finite() && value >= 0.0 => Some(value as u64),
        Ok(None) => None,
        _ => {
            return Err(Failure::Conflict(
                "Meeting rename receipt is unreadable".into(),
            ));
        }
    };
    Ok(Summary {
        meeting_id: text_field("meeting_id")?,
        session_id,
        title: text_field("title")?,
        status: text_field("status")?,
        created_at: text_field("created_at")?,
        updated_at: text_field("updated_at")?,
        elapsed_ms,
    })
}

fn decode_failed_outcome(row: &ExternalInvocation) -> Failure {
    let decoded = row
        .outcome
        .as_ref()
        .and_then(|doc| doc.domain().ok())
        .and_then(|value| {
            let path = JsonPath::default();
            let object = ObjectDecoder::new(value.as_value(), &path).ok()?;
            let kind = object
                .field::<LosslessString>("kind")
                .ok()?
                .to_utf8()
                .ok()?;
            let message = object
                .field::<LosslessString>("message")
                .ok()?
                .to_utf8()
                .ok()?;
            Some((kind, message))
        });
    match decoded {
        Some((kind, message)) if kind == "invalid" => Failure::Invalid(message),
        Some((_, message)) => Failure::Conflict(message),
        None => Failure::Conflict(
            "Previous meeting rename failed; refresh meetings before retrying".into(),
        ),
    }
}

async fn history_target(
    invocation: &Invocation,
    query: &v5::LocationQuery,
) -> Result<
    Option<(
        Option<Arc<Coordinator>>,
        MeetingDatabase,
        Option<async_lock::MutexGuardArc<()>>,
        location::Ref,
    )>,
    Failure,
> {
    match resolve(invocation, query).await? {
        Some(Resolved::Ready {
            coordinator,
            location,
            ..
        }) => {
            let database = coordinator.database();
            Ok(Some((Some(coordinator), database, None, location)))
        }
        Some(Resolved::Lazy { meeting, location }) => {
            let guard = meeting.history_guard().await;
            if let Some(coordinator) = meeting.coordinator() {
                let database = coordinator.database();
                return Ok(Some((Some(coordinator), database, None, location)));
            }
            let Some(database) =
                ycoding_core::exec::spawn_blocking(move || meeting.history_database())
                    .await
                    .map_err(|_| Failure::Unavailable("Meeting history task failed".into()))?
                    .map_err(Failure::Unavailable)?
            else {
                return Ok(None);
            };
            Ok(Some((None, database, Some(guard), location)))
        }
        None => Err(Failure::Unavailable(
            "Enable Meeting with ycoding-runtime serve --meeting".into(),
        )),
    }
}

async fn list(
    invocation: Invocation,
    request: v5::MeetingListRequest,
) -> Result<v5::MeetingList, Failure> {
    let search = optional(&request.search)?.unwrap_or_default();
    if search.encode_utf16().count() > 256 {
        return Err(Failure::Invalid(
            "Meeting search must be at most 256 characters".into(),
        ));
    }
    let limit = match request.limit {
        Some(0) => {
            return Err(Failure::Invalid(
                "Meeting list limit must be between 1 and 100".into(),
            ));
        }
        Some(value) => value.clamp(1, 100) as usize,
        None => 50,
    };
    let Some((_, database, transient, _)) = history_target(&invocation, &request.query).await?
    else {
        return Ok(v5::MeetingList {
            meetings: Vec::new(),
        });
    };
    let result = list_from_database(&database, &search, limit).await;
    if transient.is_some() {
        let _ = database.close().await;
    }
    let meetings = result
        .map_err(failed)?
        .into_iter()
        .map(wire_summary)
        .collect();
    Ok(v5::MeetingList { meetings })
}

async fn rename(
    invocation: Invocation,
    request: v5::MeetingRenameRequest,
) -> Result<v5::MeetingSummary, Failure> {
    let id = read(&request.meeting_id)?;
    let id = id.trim().to_owned();
    if id.is_empty() || id.encode_utf16().count() > 128 {
        return Err(Failure::Invalid(
            "Meeting ID must be 1 to 128 characters".into(),
        ));
    }
    let request_id = read(&request.request_id)?;
    let request_id = request_id.trim().to_owned();
    if request_id.is_empty() || request_id.encode_utf16().count() > 128 {
        return Err(Failure::Invalid(
            "Meeting rename request ID must be 1 to 128 characters".into(),
        ));
    }
    let title = read(&request.title)?;
    let checked = session_create::session_title(title.as_str().into())?;
    let title = checked
        .to_utf8()
        .map_err(|_| Failure::Invalid("Meeting title must be valid Unicode".into()))?;
    let Some((coordinator, database, transient, location)) =
        history_target(&invocation, &request.query).await?
    else {
        return Err(failed(Error::Conflict(
            "Select the current meeting before continuing",
        )));
    };
    let core = match invocation.core() {
        Ok(core) => core,
        Err(error) => {
            if transient.is_some() {
                let _ = database.close().await;
            }
            return Err(error);
        }
    };
    let directory = location
        .directory
        .as_lossless()
        .to_utf8()
        .unwrap_or_default();
    let workspace_id = location
        .workspace_id
        .as_ref()
        .and_then(|value| value.as_lossless().to_utf8().ok())
        .unwrap_or_default();
    let receipt_id: LosslessString = sha256(&length_prefixed(&[
        "ycoding.meeting.rename.v1",
        &workspace_id,
        &directory,
        &id,
        &request_id,
    ]))
    .into();
    let request_digest: LosslessString =
        sha256(&length_prefixed(&["meeting.rename", &id, &title])).into();
    let now = ids::now_millis().max(0);
    let source = match rename_document(
        ObjectEncoder::new()
            .field("kind", "meeting_rename")
            .field("directory", directory.as_str())
            .field("workspace_id", workspace_id.as_str())
            .finish(),
    ) {
        Ok(source) => source,
        Err(error) => {
            if transient.is_some() {
                let _ = database.close().await;
            }
            return Err(error);
        }
    };
    let nested = match rename_document(JsonValue::Object(Default::default())) {
        Ok(nested) => nested,
        Err(error) => {
            if transient.is_some() {
                let _ = database.close().await;
            }
            return Err(error);
        }
    };
    let existing = match core
        .sessions
        .admit_external_invocation(ExternalInvocation {
            id: receipt_id.clone(),
            source,
            target_session_id: None,
            name: "meeting.rename".into(),
            request_digest,
            state: "admitted".into(),
            cancel_requested: 0,
            nested,
            outcome: None,
            time_created: now,
            time_updated: now,
        })
        .await
    {
        Ok(row) => row,
        Err(error) => {
            if transient.is_some() {
                let _ = database.close().await;
            }
            return Err(match error {
                ycoding_core::ycoding_store::Error::Rejected(_) => {
                    Failure::Conflict("Conflicting meeting rename request ID".into())
                }
                _ => Failure::Unavailable("Meeting rename receipt unavailable".into()),
            });
        }
    };
    match existing.state.as_str() {
        Some("completed") => {
            if transient.is_some() {
                let _ = database.close().await;
            }
            return decode_summary_outcome(&existing).map(wire_summary);
        }
        Some("failed") => {
            if transient.is_some() {
                let _ = database.close().await;
            }
            return Err(decode_failed_outcome(&existing));
        }
        Some("dispatched" | "outcome_unknown") => {
            if transient.is_some() {
                let _ = database.close().await;
            }
            return Err(Failure::Conflict(
                "Previous meeting rename outcome is uncertain; refresh meetings before retrying"
                    .into(),
            ));
        }
        Some("admitted") => {}
        _ => {
            if transient.is_some() {
                let _ = database.close().await;
            }
            return Err(Failure::Conflict(
                "Meeting rename receipt state is invalid".into(),
            ));
        }
    }
    let dispatched = match core
        .sessions
        .dispatch_external_invocation(receipt_id.clone(), ids::now_millis().max(now))
        .await
    {
        Ok(value) => value,
        Err(_) => {
            if transient.is_some() {
                let _ = database.close().await;
            }
            return Err(Failure::Unavailable(
                "Meeting rename receipt unavailable".into(),
            ));
        }
    };
    if !dispatched {
        if transient.is_some() {
            let _ = database.close().await;
        }
        return Err(Failure::Conflict(
            "Meeting rename is already in progress".into(),
        ));
    }
    let result = match coordinator {
        Some(coordinator) => coordinator.rename(&id, &title).await,
        None => rename_in_database(&database, &id, &title).await,
    };
    if transient.is_some() {
        let _ = database.close().await;
    }
    let settled_at = ids::now_millis().max(now);
    match result {
        Ok(summary) => {
            if let Ok(outcome) = encode_summary_outcome(&summary) {
                let _ = core
                    .sessions
                    .settle_external_invocation(
                        receipt_id,
                        "completed".into(),
                        Some(outcome),
                        settled_at,
                    )
                    .await;
            }
            Ok(wire_summary(summary))
        }
        Err(error @ (Error::Invalid(_) | Error::Conflict(_))) => {
            if let Ok(outcome) = encode_failed_outcome(error) {
                let _ = core
                    .sessions
                    .settle_external_invocation(
                        receipt_id,
                        "failed".into(),
                        Some(outcome),
                        settled_at,
                    )
                    .await;
            }
            Err(failed(error))
        }
        Err(error @ Error::Unavailable(_)) => {
            if let Ok(outcome) = encode_failed_outcome(error) {
                let _ = core
                    .sessions
                    .settle_external_invocation(
                        receipt_id,
                        "outcome_unknown".into(),
                        Some(outcome),
                        settled_at,
                    )
                    .await;
            }
            Err(failed(error))
        }
    }
}

async fn intelligence(
    invocation: Invocation,
    request: v5::MeetingIntelligenceRequest,
) -> Result<v5::MeetingIntelligence, Failure> {
    let Some((coordinator, database, transient, _)) =
        history_target(&invocation, &request.query).await?
    else {
        return Err(failed(Error::Conflict(
            "Select the current meeting before continuing",
        )));
    };
    let id = read(&request.meeting_id)?;
    let capture = {
        let (database, id) = (database.clone(), id.clone());
        ycoding_core::exec::spawn_blocking(move || database.capture_meeting(&id, false, None))
            .await
            .map_err(|_| Failure::Unavailable("Meeting history task failed".into()))?
            .map_err(|error| Failure::Unavailable(error.0))?
            .is_some()
    };
    let result = match coordinator {
        _ if capture => capture_evidence_from_database(&database, &id).await,
        Some(coordinator) => coordinator.evidence(&id).await,
        None => evidence_from_database(&database, &id).await,
    };
    if transient.is_some() {
        let _ = database.close().await;
    }
    let evidence = result.map_err(failed)?;
    let ids = |ids: Vec<String>| ids.iter().map(|v| text(v)).collect::<Vec<_>>();
    let content =
        |value: Option<String>| value.filter(|s| !s.is_empty()).map(|s| bounded(&s, 32768));
    let include_channels = request.include_transcript_channels == Some(true);
    let channel = |value: Option<String>, limit| {
        value
            .filter(|s| {
                include_channels && !s.trim().is_empty() && s.encode_utf16().count() <= limit
            })
            .map(|s| text(&s))
    };
    Ok(v5::MeetingIntelligence {
        meeting_id: request.meeting_id,
        segments: evidence
            .segments
            .into_iter()
            .map(|v| v5::MeetingSegment {
                id: text(&v.id),
                text: bounded(&v.text, 16384),
                source: Some(text(&v.source)),
                start_ms: Some(v.start_ms),
                end_ms: Some(v.end_ms),
                original_text: channel(v.original_text, 16384),
                translated_text: channel(v.translated_text, 16384),
                target_language: channel(v.target_language, 64),
                provider: channel(v.provider, 32),
                model: channel(v.model, 256),
            })
            .collect(),
        summary: content(evidence.summary),
        plan: content(evidence.plan),
        findings: evidence
            .findings
            .into_iter()
            .map(|v| v5::MeetingFinding {
                id: text(&v.id),
                text: bounded(&v.text, 4096),
                status: text(&v.status),
                segment_ids: ids(v.segment_ids),
            })
            .collect(),
        proposals: evidence
            .proposals
            .into_iter()
            .map(|v| v5::MeetingProposal {
                id: text(&v.id),
                text: bounded(&v.text, 4096),
                status: text(&v.status),
                segment_ids: ids(v.segment_ids),
            })
            .collect(),
    })
}
