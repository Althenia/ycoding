use crate::{Boxed, Core, LocationServices};
use std::sync::{Arc, OnceLock};
pub use ycoding_core::ycoding_schema::voice::{
    VoiceCommand, VoiceError, VoiceEvent, VoiceOptions, VoicePersona, VoiceProvider, VoiceStart,
    VoiceStatus,
};
use ycoding_core::ycoding_schema::{session, voice::Playback};

pub struct VoiceContext {
    pub core: Core,
    pub session: Option<session::Info>,
    pub services: Option<Arc<LocationServices>>,
    pub remote: bool,
    pub conversation_id: String,
}

pub const SESSIONLESS_PREVIEW_ID: &str = "__preview__";

pub struct VoiceDuplex {
    pub commands: async_channel::Receiver<VoiceCommand>,
    pub events: async_channel::Sender<VoiceEvent>,
}

pub trait VoiceHandler: Send + Sync + 'static {
    fn run(
        &self,
        context: VoiceContext,
        start: VoiceStart,
        stream: VoiceDuplex,
    ) -> Boxed<Result<(), VoiceError>>;
}

#[derive(Default)]
pub(crate) struct Registry {
    handler: OnceLock<Arc<dyn VoiceHandler>>,
    epochs: Mutex<Epochs>,
}

impl Registry {
    pub(crate) fn active(&self) -> bool {
        !self
            .epochs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
            .is_empty()
    }
}

impl Core {
    pub fn register_voice_handler(&self, handler: Arc<dyn VoiceHandler>) -> Result<(), VoiceError> {
        self.voice_media
            .handler
            .set(handler)
            .map_err(|_| VoiceError::Invalid)
    }
}

use crate::{connector::Peer, remote_derived::target};
use futures_util::FutureExt;
use std::{
    collections::{HashSet, VecDeque},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};
use ycoding_core::{
    event_feed::{Scope, Subscriber},
    exec,
};
use ycoding_moq::{
    Carrier, PublishDoneCode, REQUEST_ERROR_INTERNAL_ERROR, REQUEST_ERROR_NOT_SUPPORTED,
    REQUEST_ERROR_UNAUTHORIZED, TrackEvent, TrackPublisher, TrackReceiver, TrackRequest,
};
use ycoding_protocol::{
    v5::{self, voice_packet::Body},
    voice::{self, Direction},
};

const QUEUE: usize = 16;
const START_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Epochs {
    active: HashSet<String>,
    recent: VecDeque<String>,
}

struct Lease {
    registry: Arc<Registry>,
    epoch: String,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut epochs = self
            .registry
            .epochs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        epochs.active.remove(&self.epoch);
        if epochs.recent.len() == 256 {
            epochs.recent.pop_front();
        }
        epochs.recent.push_back(std::mem::take(&mut self.epoch));
    }
}

pub(crate) fn dispatch(
    carrier: &Carrier,
    request: TrackRequest,
    core: Option<&Core>,
    peer: Option<Peer>,
    stop: see::sync::Receiver<bool>,
) {
    let Some(epoch) = request
        .track()
        .strip_prefix("voice/v1/")
        .and_then(|s| s.strip_suffix("/out"))
        .filter(|s| voice::valid_epoch(s))
        .map(str::to_owned)
    else {
        request.reject(REQUEST_ERROR_NOT_SUPPORTED, "unsupported voice track");
        return;
    };
    let Some(core) = core.filter(|core| core.voice_media.handler.get().is_some()) else {
        request.reject(REQUEST_ERROR_NOT_SUPPORTED, "voice unavailable");
        return;
    };
    if peer.as_ref().is_some_and(|p| !p.authorized()) {
        request.reject(REQUEST_ERROR_UNAUTHORIZED, "unauthorized");
        return;
    }
    let registry = core.voice_media.clone();
    {
        let mut epochs = registry
            .epochs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if epochs.active.len() >= 8
            || epochs.recent.contains(&epoch)
            || !epochs.active.insert(epoch.clone())
        {
            request.reject(REQUEST_ERROR_INTERNAL_ERROR, "voice admission refused");
            return;
        }
    }
    let lease = Lease { registry, epoch };
    let publisher = request.accept_bounded(1, QUEUE);
    let Ok(input) = carrier.subscribe_track(format!("voice/v1/{}/in", lease.epoch)) else {
        publisher.end(PublishDoneCode::TooFarBehind, "voice queue full");
        return;
    };
    let core = core.clone();
    let output = Output {
        publisher,
        conversation: String::new(),
        sequence: 0,
        lease,
    };
    exec::spawn_on_pool(serve(core, peer, stop, input, output)).detach();
}

struct Output {
    publisher: TrackPublisher,
    conversation: String,
    sequence: u64,
    lease: Lease,
}

impl Output {
    fn send(&mut self, body: Body) -> Result<(), VoiceError> {
        let sequence = self.sequence.checked_add(1).ok_or(VoiceError::Invalid)?;
        let packet = v5::VoicePacket {
            client_epoch: self.lease.epoch.clone(),
            conversation_id: self.conversation.clone(),
            sequence,
            body: Some(body),
        };
        let bytes = voice::encode(&packet, Direction::Out).ok_or(VoiceError::Invalid)?;
        if !self.publisher.send(bytes) {
            return Err(VoiceError::Overloaded);
        }
        self.sequence = sequence;
        Ok(())
    }
}

async fn serve(
    core: Core,
    peer: Option<Peer>,
    mut stop: see::sync::Receiver<bool>,
    mut input: TrackReceiver,
    mut output: Output,
) {
    let started = Instant::now();
    let result = futures_util::select_biased! {
        _ = stop.wait_for(|value| *value).fuse() => Err(VoiceError::Unavailable),
        result = conversation(core, peer, &mut input, &mut output).fuse() => result,
    };
    let terminal = match result {
        Ok(()) => Body::End(v5::Empty {}),
        Err(error) => Body::Error(wire_error(error) as i32),
    };
    tracing::info!(initiator = "runtime", cause = ?result, uptime_ms = started.elapsed().as_millis() as u64, "voice track ended");
    if output.send(terminal).is_err() {
        output
            .publisher
            .end(PublishDoneCode::TooFarBehind, "voice delivery failed");
        return;
    }
    let Output {
        publisher, lease, ..
    } = output;
    publisher
        .end_after_queued(PublishDoneCode::TrackEnded, "voice ended")
        .await;
    drop(lease);
    let _ = exec::timeout(Duration::from_secs(1), async {
        futures_util::select_biased! {
            _ = stop.wait_for(|value| *value).fuse() => {},
            _ = async { while input.recv().await.is_some() {} }.fuse() => {},
        }
    })
    .await;
}

fn wire_error(error: VoiceError) -> v5::VoiceError {
    match error {
        VoiceError::Invalid => v5::VoiceError::Invalid,
        VoiceError::Denied => v5::VoiceError::Denied,
        VoiceError::Overloaded => v5::VoiceError::Overloaded,
        VoiceError::Provider => v5::VoiceError::Provider,
        VoiceError::Unavailable => v5::VoiceError::Unavailable,
        VoiceError::Unsupported => v5::VoiceError::Unsupported,
        VoiceError::ProfileRequired => v5::VoiceError::ProfileRequired,
        VoiceError::Disabled => v5::VoiceError::Disabled,
    }
}

async fn receive(input: &mut TrackReceiver) -> Result<v5::VoicePacket, VoiceError> {
    match input.recv().await {
        Some(TrackEvent::Frame {
            subgroup: 0,
            payload,
        }) => voice::decode(&payload, Direction::In).ok_or(VoiceError::Invalid),
        Some(TrackEvent::Oversized { .. } | TrackEvent::Frame { .. }) => Err(VoiceError::Invalid),
        _ => Err(VoiceError::Unavailable),
    }
}

struct Admission {
    context: VoiceContext,
    start: VoiceStart,
    _watch: Option<Subscriber>,
    moved: Option<async_channel::Receiver<()>>,
}

async fn admit(
    core: Core,
    remote: bool,
    input: &mut TrackReceiver,
    epoch: &str,
) -> Result<Admission, VoiceError> {
    let packet = receive(input).await?;
    let Some(Body::Start(params)) = packet.body else {
        return Err(VoiceError::Invalid);
    };
    if packet.client_epoch != epoch {
        return Err(VoiceError::Invalid);
    }
    let provider = match params.provider() {
        v5::VoiceProvider::GeminiLive => VoiceProvider::GeminiLive,
        v5::VoiceProvider::OpenAiRealtime => VoiceProvider::OpenAIRealtime,
    };
    let options = VoiceOptions {
        persona: match params.persona.map(v5::VoicePersona::try_from) {
            None => None,
            Some(Ok(v5::VoicePersona::Direct)) => Some(VoicePersona::Direct),
            Some(Ok(v5::VoicePersona::Guide)) => Some(VoicePersona::Guide),
            Some(Ok(v5::VoicePersona::Coach)) => Some(VoicePersona::Coach),
            Some(Err(_)) => return Err(VoiceError::Invalid),
        },
        voice: params.voice,
        locale: params.locale,
        speed_percent: params
            .speed_percent
            .map(u16::try_from)
            .transpose()
            .map_err(|_| VoiceError::Invalid)?,
        preview: params.preview.unwrap_or(false),
        profile: params.profile,
        route_token: params.route_token,
        live_generation: params.live_generation,
        live_intent: params.live_intent,
        check: params.check.unwrap_or(false),
    };
    options.check(provider)?;
    if params.session_id == SESSIONLESS_PREVIEW_ID {
        if !options.preview || options.live() || options.check {
            return Err(VoiceError::Invalid);
        }
        let conversation_id = crate::ids::prefixed("voice_")
            .map_err(|_| VoiceError::Unavailable)?
            .to_utf8()
            .map_err(|_| VoiceError::Unavailable)?;
        return Ok(Admission {
            context: VoiceContext {
                core,
                session: None,
                services: None,
                remote,
                conversation_id,
            },
            start: VoiceStart {
                session_id: params.session_id,
                provider,
                client_epoch: packet.client_epoch,
                options,
            },
            _watch: None,
            moved: None,
        });
    }
    let id = session::Id::new(params.session_id.as_str()).map_err(|_| VoiceError::Invalid)?;
    let (signal, moved) = async_channel::bounded(1);
    let watch = core
        .events
        .subscribe_types(
            Scope::Session(id.clone()),
            &["session.moved.1", "session.deleted.2", "session.archived.2"],
            move || {
                let _ = signal.try_send(());
            },
        )
        .map_err(|_| VoiceError::Overloaded)?;
    let (session, services) = if remote {
        target::verify_recorded_async(&core, &id)
            .await
            .map_err(|_| VoiceError::Denied)?;
        target::verify_async(&core, &id).await
    } else {
        core.locations.session_async(&id).await
    }
    .map_err(|_| VoiceError::Denied)?;
    if session.parent_id.is_some() || session.time.archived.is_some() || !moved.is_empty() {
        return Err(VoiceError::Denied);
    }
    let conversation_id = crate::ids::prefixed("voice_")
        .map_err(|_| VoiceError::Unavailable)?
        .to_utf8()
        .map_err(|_| VoiceError::Unavailable)?;
    Ok(Admission {
        context: VoiceContext {
            core,
            session: Some(session),
            services: Some(services),
            remote,
            conversation_id,
        },
        start: VoiceStart {
            session_id: params.session_id,
            provider,
            client_epoch: packet.client_epoch,
            options,
        },
        _watch: Some(watch),
        moved: Some(moved),
    })
}

async fn conversation(
    core: Core,
    peer: Option<Peer>,
    input: &mut TrackReceiver,
    output: &mut Output,
) -> Result<(), VoiceError> {
    let admission = futures_util::select_biased! {
        _ = output.publisher.closed().fuse() => return Err(VoiceError::Unavailable),
        start = exec::timeout(START_TIMEOUT, admit(core, peer.is_some(), input, &output.lease.epoch)).fuse() => start.map_err(|_| VoiceError::Unavailable)??,
    };
    let Admission {
        context,
        start,
        _watch,
        moved,
    } = admission;
    if peer.as_ref().is_some_and(|p| !p.authorized()) {
        return Err(VoiceError::Denied);
    }
    let handler = output
        .lease
        .registry
        .handler
        .get()
        .ok_or(VoiceError::Unavailable)?
        .clone();
    let (commands, receive_commands) = async_channel::bounded(QUEUE);
    let (send_events, events) = async_channel::bounded(QUEUE);
    let conversation_id = context.conversation_id.clone();
    if start.options.check {
        exec::timeout(
            START_TIMEOUT,
            handler.run(
                context,
                start,
                VoiceDuplex {
                    commands: receive_commands,
                    events: send_events,
                },
            ),
        )
        .await
        .map_err(|_| VoiceError::Unavailable)??;
        output.conversation = conversation_id;
        output.send(Body::Ready(v5::Empty {}))?;
        return Ok(());
    }
    output.conversation = conversation_id;
    output.send(Body::Ready(v5::Empty {}))?;
    let mut run = handler
        .run(
            context,
            start,
            VoiceDuplex {
                commands: receive_commands,
                events: send_events,
            },
        )
        .fuse();
    let mut state = State::default();
    let mut sequence = 1;
    loop {
        if peer.as_ref().is_some_and(|p| !p.authorized()) {
            return Err(VoiceError::Denied);
        }
        enum Next {
            Input(Result<v5::VoicePacket, VoiceError>),
            Output(VoiceEvent),
            Done(Result<(), VoiceError>),
        }
        let next = futures_util::select_biased! {
            _ = output.publisher.closed().fuse() => return Err(VoiceError::Unavailable),
            _ = async {
                match moved.as_ref() {
                    Some(receiver) => {
                        let _ = receiver.recv().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            }.fuse() => return Err(VoiceError::Denied),
            result = run => Next::Done(result),
            item = async { futures_util::select! {
                packet = receive(input).fuse() => Next::Input(packet),
                event = events.recv().fuse() => match event {
                    Ok(event) => Next::Output(event),
                    Err(_) => Next::Done(Err(VoiceError::Unavailable)),
                },
            }}.fuse() => item,
        };
        match next {
            Next::Input(packet) => {
                let packet = packet?;
                if packet.client_epoch != output.lease.epoch
                    || packet.conversation_id != output.conversation
                    || packet.sequence <= sequence
                {
                    continue;
                }
                sequence = packet.sequence;
                if let Some(command) = state.input(packet.body)? {
                    let stop = matches!(command, VoiceCommand::Stop);
                    commands
                        .try_send(command)
                        .map_err(|_| VoiceError::Overloaded)?;
                    if stop {
                        commands.close();
                        return exec::timeout(Duration::from_secs(1), run)
                            .await
                            .map_err(|_| VoiceError::Unavailable)?;
                    }
                }
            }
            Next::Output(event) => {
                if state.output(event, output)? {
                    return Ok(());
                }
            }
            Next::Done(result) => {
                while let Ok(event) = events.try_recv() {
                    if state.output(event, output)? {
                        return Ok(());
                    }
                }
                return result;
            }
        }
    }
}

#[derive(Default)]
struct State {
    muted: bool,
    playback: Playback,
}

impl State {
    fn input(&mut self, body: Option<Body>) -> Result<Option<VoiceCommand>, VoiceError> {
        Ok(Some(match body {
            Some(Body::Muted(muted)) => {
                self.muted = muted;
                VoiceCommand::Mute(muted)
            }
            Some(Body::Audio(audio)) => {
                if self.muted {
                    return Ok(None);
                }
                VoiceCommand::Audio(audio.pcm)
            }
            Some(Body::Interrupt(value)) => {
                if !self
                    .playback
                    .interrupt(&value.output_id, value.played_samples)
                {
                    return Ok(None);
                }
                VoiceCommand::Interrupt {
                    output_id: value.output_id,
                    played_samples: value.played_samples,
                }
            }
            Some(Body::Stop(_)) => VoiceCommand::Stop,
            _ => return Err(VoiceError::Invalid),
        }))
    }

    fn output(&mut self, event: VoiceEvent, output: &mut Output) -> Result<bool, VoiceError> {
        if !self.playback.accept(&event)? {
            return Ok(false);
        }
        let body = match event {
            VoiceEvent::Audio { output_id, pcm } => Body::Audio(v5::VoiceAudio {
                output_id: Some(output_id),
                pcm,
            }),
            VoiceEvent::Status(status) => Body::Status(match status {
                VoiceStatus::Speaking => v5::VoiceStatus::Speaking,
                VoiceStatus::Thinking => v5::VoiceStatus::Thinking,
                VoiceStatus::Interrupted => v5::VoiceStatus::Interrupted,
                VoiceStatus::Listening => v5::VoiceStatus::Listening,
            } as i32),
            VoiceEvent::Error(error) => return Err(error),
            VoiceEvent::End => return Ok(true),
        };
        output.send(body)?;
        Ok(false)
    }
}
