use crate::{
    convert::{self, text},
    dispatch::{Dispatcher, Failure, Invocation, RegistrationError},
    ids,
    production::meeting::LocationMeeting,
    session_create, session_ingress,
};
use std::sync::Arc;
use ycoding_core::{
    meeting::participant::{Control, Coordinator, Error, Join, Overrides, Snapshot, Start},
    session::pending,
    ycoding_schema::{
        DomainDecode, DomainEncode, JsonValue, location,
        meeting::{Mode, Phase},
        session_delivery, session_pending,
    },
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
    dispatcher.handle("meeting.intelligence", intelligence)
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
    location: location::Ref,
}

enum Resolved {
    Ready {
        coordinator: Arc<Coordinator>,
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
            location,
        }) => Ok(Target {
            coordinator,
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
            location,
        }) => Ok(Target {
            coordinator,
            location,
        }),
        Some(Resolved::Lazy { meeting, location }) => {
            let coordinator = meeting.start().await.map_err(Failure::Unavailable)?;
            Ok(Target {
                coordinator,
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
    let (has_meeting, configuration) = match services.production.as_ref() {
        Some(production) => (
            production.participant.is_some() || production.meeting.is_some(),
            Some(production.configuration.clone()),
        ),
        None => (false, None),
    };
    let (meeting, voice) = match configuration {
        Some(configuration) => {
            let fallback = configuration.clone();
            let snapshot = ycoding_core::exec::spawn_blocking(move || configuration.snapshot())
                .await
                .ok()
                .and_then(Result::ok);
            let active = snapshot.as_ref().unwrap_or(&fallback);
            (active.meeting(), active.voice())
        }
        None => (Default::default(), Default::default()),
    };
    let meeting_route = meeting.selected();
    let meeting_profile = meeting.profile();
    let voice_profile = voice.profile();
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
        voice_configured: Some(voice.is_configured()),
        voice_provider: Some(text(voice.provider.as_str())),
        voice_profile: voice_profile.map(text),
        voice_setup_issue: voice.setup_issue().as_deref().map(text),
    })
}

fn wire(snapshot: Snapshot) -> Result<v5::MeetingSnapshot, Failure> {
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
        speaking: snapshot.speaking,
    })
}

async fn start(
    invocation: Invocation,
    request: v5::MeetingStartRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let target = target_or_start(&invocation, &request.query).await?;
    let title = optional(&request.title)?.unwrap_or_else(|| "Meeting".into());
    let checked = session_create::session_title(title.as_str().into())?;
    let session_id = ids::session_id()
        .map_err(|_| Failure::Unavailable("Session ID generation failed".into()))?;
    let start = Start {
        request_id: read(&request.request_id)?,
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
    wire(
        target
            .coordinator
            .start(start, create)
            .await
            .map_err(failed)?,
    )
}

async fn snapshot(
    invocation: Invocation,
    request: v5::MeetingSnapshotRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let target = match resolve(&invocation, &request.query).await? {
        Some(Resolved::Ready {
            coordinator,
            location,
        }) => Target {
            coordinator,
            location,
        },
        Some(Resolved::Lazy { .. }) => {
            if optional(&request.meeting_id)?.is_some() {
                return Err(failed(Error::Conflict(
                    "Select the current meeting before continuing",
                )));
            }
            return Ok(v5::MeetingSnapshot {
                phase: text(Phase::Idle.as_str()),
                mode: text(Mode::DEFAULT.as_str()),
                ..Default::default()
            });
        }
        None => {
            return Err(Failure::Unavailable(
                "Enable Meeting with ycoding-runtime serve --meeting".into(),
            ));
        }
    };
    match target
        .coordinator
        .snapshot(optional(&request.meeting_id)?.as_deref())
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
            wire(s)
        }
        None => Ok(v5::MeetingSnapshot {
            phase: text(Phase::Idle.as_str()),
            mode: text(Mode::DEFAULT.as_str()),
            ..Default::default()
        }),
    }
}

async fn join(
    invocation: Invocation,
    request: v5::MeetingJoinRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let target = target(&invocation, &request.query).await?;
    let join = Join {
        meet: read(&request.meet)?,
        mode: request
            .mode
            .as_ref()
            .map(mode)
            .transpose()?
            .unwrap_or(Mode::DEFAULT),
        speaking_enabled: request.speaking_enabled,
    };
    wire(
        target
            .coordinator
            .join(
                &read(&request.meeting_id)?,
                &read(&request.request_id)?,
                join,
            )
            .await
            .map_err(failed)?,
    )
}

async fn apply(
    invocation: Invocation,
    query: v5::LocationQuery,
    meeting: v5::LosslessString,
    request: v5::LosslessString,
    action: Control,
) -> Result<v5::MeetingSnapshot, Failure> {
    let target = target(&invocation, &query).await?;
    wire(
        target
            .coordinator
            .control(&read(&meeting)?, &read(&request)?, action)
            .await
            .map_err(failed)?,
    )
}

async fn control(
    invocation: Invocation,
    request: v5::MeetingControlRequest,
) -> Result<v5::MeetingSnapshot, Failure> {
    let action = match (read(&request.action)?.as_str(), request.mode.as_ref()) {
        ("mute", None) => Control::Mute(true),
        ("unmute", None) => Control::Mute(false),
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
    apply(
        invocation,
        request.query,
        request.meeting_id,
        request.request_id,
        Control::Leave,
    )
    .await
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
async fn intelligence(
    invocation: Invocation,
    request: v5::MeetingIntelligenceRequest,
) -> Result<v5::MeetingIntelligence, Failure> {
    let target = target(&invocation, &request.query).await?;
    let evidence = target
        .coordinator
        .evidence(&read(&request.meeting_id)?)
        .await
        .map_err(failed)?;
    let ids = |ids: Vec<String>| ids.iter().map(|v| text(v)).collect::<Vec<_>>();
    let content =
        |value: Option<String>| value.filter(|s| !s.is_empty()).map(|s| bounded(&s, 32768));
    Ok(v5::MeetingIntelligence {
        meeting_id: request.meeting_id,
        segments: evidence
            .segments
            .into_iter()
            .map(|v| v5::MeetingSegment {
                id: text(&v.id),
                text: bounded(&v.text, 16384),
                source: Some(text("remote")),
                start_ms: Some(v.start_ms),
                end_ms: Some(v.end_ms),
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
