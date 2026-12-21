use crate::{
    Client, Error,
    driver::{self, Owner},
};
use async_channel::{Receiver, Sender};
use compio::time::timeout;
use futures_channel::oneshot;
use futures_util::{FutureExt, future::LocalBoxFuture, select_biased};
use std::{
    collections::VecDeque,
    future::pending,
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};
use ycoding_moq::{
    Carrier, PublishDoneCode, TrackEvent, TrackPublisher, TrackReceiver, TrackRequest,
};
use ycoding_protocol::{
    limits,
    v5::{self, voice_packet::Body},
    voice::{
        Direction::{In, Out},
        decode, encode,
    },
};
use ycoding_schema::voice::Playback;
pub use ycoding_schema::voice::{
    VoiceError, VoiceEvent, VoiceOptions, VoicePersona, VoiceProvider, VoiceStart, VoiceStatus,
};

const QUEUE: usize = 16;

pub struct VoiceStream {
    owner: Owner,
    client_epoch: String,
    ready: Ready,
    output: Receiver<()>,
}

struct Ready {
    conversation_id: String,
    input: Weak<TrackPublisher>,
    state: Arc<Mutex<State>>,
}

struct State {
    sequence: u64,
    playback: Playback,
    buffered: VecDeque<VoiceEvent>,
    muted: bool,
    stopped: bool,
}

impl State {
    fn offer(&mut self, mut event: VoiceEvent) -> bool {
        if self.stopped {
            return true;
        }
        match self.playback.accept(&event) {
            Ok(false) => return false,
            Ok(true) => {}
            Err(error) => event = VoiceEvent::Error(error),
        }
        if self.buffered.len() >= QUEUE && !matches!(event, VoiceEvent::End | VoiceEvent::Error(_))
        {
            event = VoiceEvent::Error(VoiceError::Overloaded);
        }
        if matches!(event, VoiceEvent::Error(_)) {
            self.buffered.clear();
        }
        self.stopped = matches!(event, VoiceEvent::End | VoiceEvent::Error(_));
        self.buffered.push_back(event);
        self.stopped
    }
}

pub(crate) struct Open {
    epoch: String,
    start: Vec<u8>,
    selected: bool,
    ready: oneshot::Sender<Result<Ready, Error>>,
    output: Sender<()>,
}

impl Client {
    pub async fn start_voice(&self, start: VoiceStart) -> Result<VoiceStream, Error> {
        if !self.supports_tracks() {
            return Err(Error::Transport(crate::TRACK_NOT_SUPPORTED));
        }
        let client_epoch = start.client_epoch;
        let options = start.options;
        let selected = VoiceOptions {
            check: false,
            ..options.clone()
        } != VoiceOptions::default();
        let provider = match start.provider {
            VoiceProvider::GeminiLive => v5::VoiceProvider::GeminiLive,
            VoiceProvider::OpenAIRealtime => v5::VoiceProvider::OpenAiRealtime,
        };
        let start = encode(
            &v5::VoicePacket {
                client_epoch: client_epoch.clone(),
                sequence: 1,
                conversation_id: String::new(),
                body: Some(Body::Start(v5::VoiceStart {
                    session_id: start.session_id,
                    provider: provider as i32,
                    voice: options.voice,
                    persona: options.persona.map(|persona| {
                        (match persona {
                            VoicePersona::Direct => v5::VoicePersona::Direct,
                            VoicePersona::Guide => v5::VoicePersona::Guide,
                            VoicePersona::Coach => v5::VoicePersona::Coach,
                        }) as i32
                    }),
                    locale: options.locale,
                    speed_percent: options.speed_percent.map(u32::from),
                    preview: options.preview.then_some(true),
                    profile: options.profile,
                    route_token: options.route_token,
                    live_generation: options.live_generation,
                    live_intent: options.live_intent,
                    check: options.check.then_some(true),
                })),
            },
            In,
        )
        .ok_or(Error::Domain("invalid voice start"))?;
        let (ready, answer) = oneshot::channel();
        let (send, output) = async_channel::bounded(QUEUE + 1);
        self.owner.open_voice(Open {
            epoch: client_epoch.clone(),
            start,
            selected,
            ready,
            output: send,
        })?;
        let ready = answer.await.map_err(|_| Error::StreamInterrupted)??;
        Ok(VoiceStream {
            owner: self.owner.clone(),
            client_epoch,
            ready,
            output,
        })
    }
}

impl Client {
    pub async fn check_voice(&self, mut start: VoiceStart) -> Result<(), Error> {
        start.options.check = true;
        let stream = self.start_voice(start).await?;
        let verdict = stream.recv().await;
        let _ = stream.stop();
        match verdict {
            Some(VoiceEvent::End) => {
                while stream.recv().await.is_some() {}
                Ok(())
            }
            Some(VoiceEvent::Error(error)) => Err(Error::Transport(refusal(error, false))),
            _ => Err(Error::Domain("voice route not confirmed")),
        }
    }
}

impl VoiceStream {
    pub fn conversation_id(&self) -> &str {
        &self.ready.conversation_id
    }

    pub fn send_audio(&self, pcm: &[u8]) -> Result<(), Error> {
        if pcm.len() > ycoding_schema::voice::FRAME_BYTES {
            return Err(Error::Domain("invalid voice audio"));
        }
        self.send(Body::Audio(v5::VoiceAudio {
            pcm: pcm.to_vec(),
            output_id: None,
        }))
    }

    pub fn mute(&self, muted: bool) -> Result<(), Error> {
        self.send(Body::Muted(muted))
    }

    pub fn interrupt(&self, output_id: &str, played_samples: u64) -> Result<(), Error> {
        self.send(Body::Interrupt(v5::VoiceInterrupt {
            output_id: output_id.into(),
            played_samples,
        }))
    }

    pub fn stop(&self) -> Result<(), Error> {
        self.send(Body::Stop(v5::Empty {}))
    }

    fn send(&self, body: Body) -> Result<(), Error> {
        let mut state = self
            .ready
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.stopped && matches!(body, Body::Stop(_)) {
            return Ok(());
        }
        if self.owner.stopping() || state.stopped || self.output.is_closed() {
            return Err(Error::StreamInterrupted);
        }
        if state.muted && matches!(body, Body::Audio(_)) {
            return Ok(());
        }
        let input = self.ready.input.upgrade().ok_or(Error::StreamInterrupted)?;
        let next = state
            .sequence
            .checked_add(1)
            .ok_or(Error::StreamInterrupted)?;
        let packet = v5::VoicePacket {
            client_epoch: self.client_epoch.clone(),
            sequence: next,
            conversation_id: self.ready.conversation_id.clone(),
            body: Some(body),
        };
        let bytes = encode(&packet, In).ok_or(Error::Domain("invalid voice input"))?;
        let signalled = state.playback.signalled();
        if let Some(Body::Interrupt(value)) = &packet.body
            && !state
                .playback
                .interrupt(&value.output_id, value.played_samples)
        {
            return Ok(());
        }
        if !input.send(bytes) {
            state.stopped = true;
            state.buffered.clear();
            self.output.close();
            return Err(if input.is_closed() {
                Error::StreamInterrupted
            } else {
                Error::Transport("voice input queue full")
            });
        }
        state.sequence = next;
        match packet.body {
            Some(Body::Stop(_)) => {
                state.buffered.clear();
                state.offer(VoiceEvent::End);
                self.output.close();
            }
            Some(Body::Muted(muted)) => state.muted = muted,
            Some(Body::Interrupt(interrupt)) => {
                state.buffered.retain(|event| !matches!(event, VoiceEvent::Audio { output_id, .. } if *output_id == interrupt.output_id));
                if signalled
                    && let Some(index) = state.buffered.iter().rposition(|event| {
                        matches!(event, VoiceEvent::Status(VoiceStatus::Interrupted))
                    })
                {
                    state.buffered.remove(index);
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub async fn recv(&self) -> Option<VoiceEvent> {
        loop {
            {
                let mut state = self
                    .ready
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if self.owner.stopping() || (self.output.is_closed() && !state.stopped) {
                    state.buffered.clear();
                    return None;
                }
                if let Some(event) = state.buffered.pop_front() {
                    return Some(event);
                }
                if state.stopped {
                    return None;
                }
            }
            let _ = self.output.recv().await;
        }
    }
}

pub(crate) struct Tracks {
    requests: Option<Receiver<TrackRequest>>,
    active: Option<LocalBoxFuture<'static, ()>>,
}

impl Tracks {
    pub(crate) fn new(carrier: &mut Carrier) -> Self {
        Self {
            requests: carrier.take_track_requests(),
            active: None,
        }
    }

    pub(crate) fn open(&mut self, carrier: &Carrier, open: Open) {
        if open.ready.is_canceled() {
            return;
        }
        if let Some(active) = &mut self.active
            && active.now_or_never().is_none()
        {
            return open.reject(Error::Transport("voice already active"));
        }
        self.active = None;
        let Some(requests) = self.requests.clone() else {
            return open.reject(Error::Transport(crate::TRACK_NOT_SUPPORTED));
        };
        let Ok(receiver) = carrier.subscribe_track(format!("voice/v1/{}/out", open.epoch)) else {
            return open.reject(Error::Transport("voice subscribe failed"));
        };
        self.active = Some(open.run(receiver, requests).boxed_local());
    }

    pub(crate) async fn progress(&mut self) {
        if let Some(active) = &mut self.active {
            active.await;
            self.active = None;
        } else if let Some(requests) = &self.requests {
            if requests.recv().await.is_err() {
                self.requests = None;
            }
        } else {
            pending::<()>().await;
        }
    }
}

impl Open {
    pub(crate) fn reject(self, error: Error) {
        let _ = self.ready.send(Err(error));
    }

    async fn run(self, mut receiver: TrackReceiver, requests: Receiver<TrackRequest>) {
        let Self {
            epoch,
            start,
            selected,
            ready,
            output,
        } = self;
        let handshake = timeout(
            Duration::from_millis(limits::DELIVERY_TIMEOUT_MS),
            negotiate(&mut receiver, &requests, &epoch, start, selected),
        );
        let result = select_biased! {
            _ = output.closed().fuse() => return,
            result = handshake.fuse() => result.unwrap_or(Err(Error::Transport("voice start timed out"))),
        };
        let (input, conversation_id) = match result {
            Ok(pair) => pair,
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        };
        let input = Arc::new(input);
        let state = Arc::new(Mutex::new(State {
            sequence: 1,
            playback: Playback::default(),
            buffered: VecDeque::new(),
            muted: false,
            stopped: false,
        }));
        if ready
            .send(Ok(Ready {
                conversation_id: conversation_id.clone(),
                input: Arc::downgrade(&input),
                state: state.clone(),
            }))
            .is_err()
        {
            return;
        }
        let mut sequence = 1;
        loop {
            let packet = select_biased! {
                _ = output.closed().fuse() => None,
                packet = receive(&mut receiver).fuse() => Some(packet),
                _ = input.closed().fuse() => Some(Err(Error::StreamInterrupted)),
                request = requests.recv().fuse() => {
                    if request.is_err() { return; }
                    continue;
                },
            };
            let Some(packet) = packet else {
                return release(input).await;
            };
            let event = match packet {
                Ok(packet)
                    if packet.client_epoch != epoch
                        || packet.conversation_id != conversation_id
                        || packet.sequence <= sequence =>
                {
                    continue;
                }
                Ok(packet) => {
                    sequence = packet.sequence;
                    event(packet.body).unwrap_or(VoiceEvent::Error(VoiceError::Invalid))
                }
                Err(Error::Domain(_)) => VoiceEvent::Error(VoiceError::Invalid),
                Err(_) => VoiceEvent::Error(VoiceError::Unavailable),
            };
            let terminal = state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .offer(event);
            let _ = output.try_send(());
            if terminal {
                return;
            }
        }
    }
}

async fn negotiate(
    receiver: &mut TrackReceiver,
    requests: &Receiver<TrackRequest>,
    epoch: &str,
    start: Vec<u8>,
    selected: bool,
) -> Result<(TrackPublisher, String), Error> {
    let accepted = receiver.take_accepted().ok_or(Error::StreamInterrupted)?;
    if accepted.await.is_err() {
        return Err(receive(receiver)
            .await
            .err()
            .unwrap_or(Error::StreamInterrupted));
    }
    let expected = format!("voice/v1/{epoch}/in");
    let input = loop {
        select_biased! {
            packet = receive(receiver).fuse() => return Err(packet.err().unwrap_or(Error::Domain("unexpected early voice packet"))),
            request = requests.recv().fuse() => {
                let request = request.map_err(|_| Error::StreamInterrupted)?;
                if request.track() == expected {
                    break request.accept_bounded(1, QUEUE);
                }
            }
        }
    };
    if !input.send(start) {
        return Err(Error::StreamInterrupted);
    }
    loop {
        let packet = select_biased! {
            packet = receive(receiver).fuse() => packet?,
            _ = input.closed().fuse() => return Err(Error::StreamInterrupted),
            request = requests.recv().fuse() => {
                request.map_err(|_| Error::StreamInterrupted)?;
                continue;
            }
        };
        if packet.client_epoch != epoch {
            continue;
        }
        return match packet.body {
            Some(Body::Ready(_)) => Ok((input, packet.conversation_id)),
            Some(Body::Error(code)) if packet.conversation_id.is_empty() => {
                Err(Error::Transport(refusal(
                    voice_error(code).unwrap_or(VoiceError::Unavailable),
                    selected,
                )))
            }
            _ => Err(Error::Domain("expected voice ready")),
        };
    }
}

async fn receive(receiver: &mut TrackReceiver) -> Result<v5::VoicePacket, Error> {
    match receiver.recv().await {
        Some(TrackEvent::Frame {
            subgroup: 0,
            payload,
        }) => decode(&payload, Out).ok_or(Error::Domain("invalid voice packet")),
        Some(TrackEvent::Rejected { code, reason }) => Err(Error::Transport(
            driver::track_rejected_reason(code, &reason),
        )),
        Some(TrackEvent::Done { code, reason }) => {
            Err(Error::Transport(driver::publish_done_reason(code, &reason)))
        }
        Some(TrackEvent::Frame { .. } | TrackEvent::Oversized { .. }) => {
            Err(Error::Domain("invalid voice object"))
        }
        _ => Err(Error::StreamInterrupted),
    }
}

async fn release(input: Arc<TrackPublisher>) {
    if let Ok(input) = Arc::try_unwrap(input) {
        input
            .end_after_queued(PublishDoneCode::TrackEnded, "")
            .await;
    }
}

fn refusal(error: VoiceError, selected: bool) -> &'static str {
    match error {
        VoiceError::Denied => "voice denied",
        VoiceError::Unsupported => {
            "the selected voice settings are not supported by this provider route"
        }
        VoiceError::Invalid if selected => {
            "the voice service rejected the selected voice settings; it may predate voice selection"
        }
        VoiceError::Invalid => "invalid voice request",
        VoiceError::Overloaded => "voice overloaded",
        VoiceError::Provider => "voice provider failed",
        VoiceError::ProfileRequired => {
            "Voice requires an API-key profile. Add one in Integrations, then set voice.openai.profile or voice.google.profile in ycoding.json."
        }
        VoiceError::Disabled => {
            "Voice is off. Set voice.enable to true and voice.<provider>.profile to an API-key profile in ycoding.json."
        }
        VoiceError::Unavailable => "voice unavailable",
    }
}

fn voice_error(code: i32) -> Option<VoiceError> {
    Some(match v5::VoiceError::try_from(code).ok()? {
        v5::VoiceError::Unavailable => VoiceError::Unavailable,
        v5::VoiceError::Denied => VoiceError::Denied,
        v5::VoiceError::Invalid => VoiceError::Invalid,
        v5::VoiceError::Overloaded => VoiceError::Overloaded,
        v5::VoiceError::Provider => VoiceError::Provider,
        v5::VoiceError::Unsupported => VoiceError::Unsupported,
        v5::VoiceError::ProfileRequired => VoiceError::ProfileRequired,
        v5::VoiceError::Disabled => VoiceError::Disabled,
    })
}

fn event(body: Option<Body>) -> Option<VoiceEvent> {
    Some(match body? {
        Body::Audio(audio) => VoiceEvent::Audio {
            output_id: audio.output_id?,
            pcm: audio.pcm,
        },
        Body::Status(code) => VoiceEvent::Status(match v5::VoiceStatus::try_from(code).ok()? {
            v5::VoiceStatus::Listening => VoiceStatus::Listening,
            v5::VoiceStatus::Speaking => VoiceStatus::Speaking,
            v5::VoiceStatus::Thinking => VoiceStatus::Thinking,
            v5::VoiceStatus::Interrupted => VoiceStatus::Interrupted,
        }),
        Body::Error(code) => VoiceEvent::Error(voice_error(code)?),
        Body::End(_) => VoiceEvent::End,
        _ => return None,
    })
}
