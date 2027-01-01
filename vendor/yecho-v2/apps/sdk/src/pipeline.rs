use crate::{
    engine::{INVALID_TEXT, Inner, Output, Session, Shared, level, lock},
    translate::Live,
    *,
};
use std::{
    collections::BTreeMap,
    sync::{
        MutexGuard,
        mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};
use yecho_core::{
    TurnGate,
    diagnostics::DeliveryLayer,
    pause_guard::{PauseDecision, PauseGuard, PauseGuardConfig},
    safe_text,
    turn::{TurnDetector, TurnEvent},
    wake::{WakeConfig, WakeDecision, WakeDetector, WakeInput},
};

const FEATURE: Error = Error::new(
    "feature_disabled",
    "Enable the corresponding SDK feature for this destination.",
);
const SETUP: Error = Error::new("setup", "Configure this destination before trying to join.");
const NO_AUDIO: Error = Error::new(
    "no_audio",
    "The selected voice did not produce playable audio.",
);
const TICK: Duration = Duration::from_millis(10);
const MAX_AGE: Duration = Duration::from_millis(1500);

pub(crate) struct Input {
    pub reply: Cancellation,
    pub epoch: u64,
    pub speaker: Option<String>,
    pub pcm: Vec<i16>,
    pub at: Instant,
    pub finish: bool,
}

pub(crate) struct Work {
    pub request: Request,
    pub cancel: Cancellation,
    pub started: Instant,
}
pub(crate) enum Request {
    Exact(String),
    Reply(String),
    Playback(Vec<i16>),
}

pub(crate) fn check_transport(
    shared: &Shared,
    target: &Target,
    options: &Options,
    profile: &Profile,
) -> Result<()> {
    let _ = (shared, options, profile, FEATURE, SETUP);
    match target {
        Target::Rehearsal => Ok(()),
        Target::Tab if cfg!(feature = "meet") => Ok(()),
        #[cfg(feature = "meet")]
        Target::Meet { .. } => {
            meet::preflight(options.meet.as_ref().ok_or(SETUP)?, target)?;
            shared.host()?.resolve("attendee", "default")?;
            Ok(())
        }
        #[cfg(feature = "discord")]
        Target::Discord { .. } => {
            let mut config = options.discord.clone().ok_or(SETUP)?;
            config.provider = profile.provider.clone();
            discord::preflight(&config, target)?;
            shared.host()?.resolve("discord", "default")?;
            Ok(())
        }
        _ => Err(FEATURE),
    }
}

fn connect(shared: &Shared, session: &Session) -> Result<Option<Box<dyn Transport>>> {
    session.valid()?;
    if !session.target.public() {
        return Ok(None);
    }
    let host = shared.host()?;
    let p = &session.profile;
    let key = shared.resolve(&p.provider, &p.account, &session.stop)?;
    provider::preflight(p, &key, &session.stop)?;
    session.valid()?;
    host.claim_room(&session.claim())?;
    session
        .claimed
        .store(true, std::sync::atomic::Ordering::Release);
    session.valid()?;
    let _ = &session.options;
    match &session.target {
        #[cfg(feature = "meet")]
        Target::Meet { .. } => {
            let token = shared.resolve("attendee", "default", &session.stop)?;
            meet::join(
                session.options.meet.as_ref().ok_or(SETUP)?,
                &session.target,
                &token,
                &session.stop,
            )
            .map(Some)
        }
        #[cfg(feature = "discord")]
        Target::Discord { .. } => {
            let token = shared.resolve("discord", "default", &session.stop)?;
            let mut config = session.options.discord.clone().ok_or(SETUP)?;
            config.provider = p.provider.clone();
            config.retain = session.grant.retain;
            let mut permit = session.stop.clone();
            permit.retention = config.retain.then(|| session.speakers.clone());
            discord::join(&config, &session.target, &token, &permit).map(Some)
        }
        _ => Err(FEATURE),
    }
}

fn synthesize(shared: &Shared, p: &Profile, text: &str, cancel: &Cancellation) -> Result<Vec<i16>> {
    cancel.check()?;
    if !safe_text(text, 2000) {
        return Err(INVALID_TEXT);
    }
    p.validate()?;
    let pcm = if p.provider == "system" {
        shared.host()?.system_voice(&p.voice, text, cancel)?
    } else {
        let key = shared.resolve(&p.provider, &p.account, cancel)?;
        provider::synthesize(p, &key, text, cancel)?
    };
    cancel.check()?;
    if pcm.len() > OUTPUT_HZ as usize * 120 || !pcm.iter().any(|v| *v != 0) {
        return Err(NO_AUDIO);
    }
    Ok(pcm)
}

pub(crate) fn preview(
    shared: &Shared,
    profile: &Profile,
    text: &str,
    cancel: &Cancellation,
) -> Result<()> {
    let start = Instant::now();
    let audio = synthesize(shared, profile, text, cancel)?;
    play_local(shared, &PrivateAudio::complete(audio), cancel, start)
}

pub(crate) fn play_local(
    shared: &Shared,
    audio: &PrivateAudio,
    cancel: &Cancellation,
    start: Instant,
) -> Result<()> {
    cancel.check()?;
    let mut first = true;
    let result = shared.host()?.play_private(audio, cancel, &mut |level| {
        let mut d = lock(&shared.inner);
        if !cancel.cancelled() && level.is_finite() {
            if first && level > 0.0 {
                first = false;
                let ms = start.elapsed().as_millis() as u64;
                d.diagnostics.record_time_to_first_audio(ms);
                d.diagnostics
                    .record_layer_send(DeliveryLayer::LocalPlayback, ms);
                d.view.previewing = true;
                d.health();
            }
            d.view.output_level = level.clamp(0., 1.);
        }
    });
    let mut d = lock(&shared.inner);
    if !first && result.is_ok() {
        d.diagnostics.record_layer_ack(DeliveryLayer::LocalPlayback);
    }
    if cancel.cancelled()
        && let Some(at) = d.stop_playback.take()
    {
        d.diagnostics
            .record_interrupt_to_local_silence(at.elapsed().as_millis() as u64);
    }
    result
}

pub(crate) fn run(
    shared: &Shared,
    session: &Session,
    input: Receiver<Input>,
    work: Receiver<Work>,
) -> Result<()> {
    let mut sources = Sources::new();
    let mut transport = match connect(shared, session) {
        Ok(t) => t,
        Err(e) => {
            let mut d = lock(&shared.inner);
            drain(&mut d, &mut sources, &input);
            return if e.code == "cancelled" && d.leave_reason.is_some() {
                Ok(())
            } else {
                Err(e)
            };
        }
    };
    thread::scope(|scope| {
        let (tx, rx) = sync_channel(4);
        scope.spawn(|| {
            let _watch = Watch(session);
            recognize(shared, session, rx);
        });
        scope.spawn(|| {
            let _watch = Watch(session);
            speak(shared, session, work);
        });
        let mut live = Live::start(scope, shared, session);
        let result = pump(
            shared,
            session,
            &mut transport,
            &input,
            tx,
            &mut sources,
            &mut live,
        );
        session.stop.cancel();
        {
            let mut d = lock(&shared.inner);
            match live.as_mut() {
                Some(live) => live.drain(&mut d, &input),
                None => drain(&mut d, &mut sources, &input),
            }
            d.recognizer.cancel();
            d.cut();
            d.view.listening = false;
            d.input = None;
            d.work = None;
        }
        if let Some(t) = transport.as_mut() {
            let _ = t.interrupt();
            let left = t.leave();
            lock(&session.speakers).settle(t.recap_permissions());
            left?;
        }
        if matches!(
            result,
            Err(Error {
                code: "cancelled",
                ..
            })
        ) && lock(&shared.inner).leave_reason.is_some()
        {
            return Ok(());
        }
        result
    })
}

pub(crate) struct Watch<'a>(pub &'a Session);
impl Drop for Watch<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.stop.cancel();
        }
    }
}

#[derive(Default)]
struct Source {
    detector: TurnDetector,
    last: Option<Instant>,
    onset: Option<Instant>,
}
type Sources = BTreeMap<Option<String>, Source>;

struct QueuedTurn {
    input: Input,
    queued: Instant,
}

fn discard(d: &mut Inner, sources: &mut Sources, block: Input) {
    if !allowed(&d.view, &block.speaker) {
        return;
    }
    let source = sources.entry(block.speaker).or_default();
    for chunk in block.pcm.chunks(320) {
        if let Some(TurnEvent::Speech(_)) = source.detector.push(chunk, false) {
            d.missed();
        }
    }
}

fn drain(d: &mut Inner, sources: &mut Sources, input: &Receiver<Input>) {
    for block in input.try_iter() {
        discard(d, sources, block);
    }
    abandon(d, sources);
}

fn abandon(d: &mut Inner, sources: &mut Sources) {
    for source in sources.values_mut() {
        if source.detector.finish().is_some() {
            d.missed();
        }
    }
    sources.clear();
}

fn pump(
    shared: &Shared,
    s: &Session,
    transport: &mut Option<Box<dyn Transport>>,
    rx: &Receiver<Input>,
    tx: SyncSender<QueuedTurn>,
    sources: &mut Sources,
    live: &mut Option<Live<'_, '_>>,
) -> Result<()> {
    let mut voice_epoch = lock(&shared.inner).voice_epoch;
    let mut input_epoch = lock(&shared.inner).input_epoch;
    let mut listening = true;
    let mut transport_epoch = input_epoch;
    let since = Instant::now();
    loop {
        if s.stop.cancelled() {
            return if lock(&shared.inner).leave_reason.is_some() {
                Ok(())
            } else {
                Err(EXPIRED)
            };
        }
        if let Some(t) = transport.as_mut() {
            let (epoch, capture_epoch, enabled, ready) = {
                let d = lock(&shared.inner);
                (
                    d.voice_epoch,
                    d.input_epoch,
                    d.view.listening,
                    d.view.state == State::Ready,
                )
            };
            if epoch != voice_epoch {
                t.interrupt()?;
                voice_epoch = epoch;
                let mut d = lock(&shared.inner);
                if d.voice_epoch == epoch && d.view.stopping {
                    d.view.stopping = false;
                    d.health();
                }
            }
            if ready && (enabled != listening || capture_epoch != transport_epoch) {
                if listening && enabled {
                    t.set_listening(false)?;
                }
                t.set_listening(enabled)?;
                listening = enabled;
                transport_epoch = capture_epoch;
            }
            if !ready && since.elapsed() > Duration::from_secs(180) {
                return Err(Error::new(
                    "admission_timeout",
                    "The room did not admit and ready the voice connection in time.",
                ));
            }
            let poll = lock(&shared.inner)
                .output
                .as_ref()
                .map(|o| o.due.saturating_duration_since(Instant::now()).min(TICK))
                .unwrap_or(TICK);
            if let Some(event) = t.poll(poll)? {
                handle(shared, s, event, capture_epoch)?;
            }
            output(shared, t.as_mut())?;
        }
        let wait = if transport.is_some() {
            Duration::ZERO
        } else {
            TICK
        };
        match rx.recv_timeout(wait) {
            Ok(block) => {
                let mut d = lock(&shared.inner);
                if block.epoch != d.input_epoch {
                    d.dropped(1);
                    input_epoch = block.epoch;
                    match live.as_mut() {
                        Some(live) => live.discard(&mut d, block),
                        None => discard(&mut d, sources, block),
                    }
                    continue;
                }
                if input_epoch != d.input_epoch {
                    abandon(&mut d, sources);
                    input_epoch = d.input_epoch;
                }
                let age = block.at.elapsed();
                d.view.queue_age_ms = age.as_millis() as u64;
                d.diagnostics.record_queue_age(age.as_millis() as u64);
                if age > MAX_AGE {
                    d.diagnostics.record_late_frames(1);
                }
                if !allowed(&d.view, &block.speaker) {
                    d.dropped(1);
                    continue;
                }
                if age > MAX_AGE {
                    d.lost(&block.pcm);
                    continue;
                }
                if let Some(live) = live.as_mut() {
                    live.accept(&mut d, block);
                    continue;
                }
                if sources.len() >= 16 && !sources.contains_key(&block.speaker) {
                    d.lost(&block.pcm);
                    continue;
                }
                let source = sources.entry(block.speaker.clone()).or_default();
                source.last = Some(block.at);
                if block.finish {
                    if let (Some(at), Some(samples)) =
                        (source.onset.take(), source.detector.finish())
                    {
                        queue(&tx, &mut d, block.speaker, samples, at);
                    }
                } else {
                    for chunk in block.pcm.chunks(320) {
                        if source.detector.idle() {
                            source.onset = Some(block.at);
                        }
                        match source
                            .detector
                            .push(chunk, d.processing || d.view.speaking || d.view.previewing)
                        {
                            Some(TurnEvent::Interrupt) => {
                                d.cut();
                                d.cancel_preview();
                                d.health();
                            }
                            Some(TurnEvent::Speech(samples)) => {
                                let at = source.onset.take().unwrap_or(block.at);
                                queue(&tx, &mut d, block.speaker.clone(), samples, at)
                            }
                            None => (),
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => (),
        }
        let mut d = lock(&shared.inner);
        if input_epoch != d.input_epoch {
            abandon(&mut d, sources);
            input_epoch = d.input_epoch;
        }
        if let Some(live) = live.as_mut() {
            live.sweep(&mut d);
        }
        sources.retain(|speaker, src| {
            if src
                .last
                .is_some_and(|at| at.elapsed() > Duration::from_millis(820))
            {
                if let (Some(at), Some(samples)) = (src.onset, src.detector.finish()) {
                    queue(&tx, &mut d, speaker.clone(), samples, at);
                }
                return false;
            }
            true
        });
        if d.last_error == Some(FULL) {
            return Err(FULL);
        }
    }
}

#[test]
fn queued_turns_keep_their_original_capture_time_for_saving() {
    let target = Target::Discord {
        guild_id: "1".into(),
        channel_id: "2".into(),
    };
    let session = Session {
        id: "call".into(),
        generation: 1,
        stop: Cancellation::for_call(&target, now_ms() + 60000, "call", false),
        target: target.clone(),
        profile: Profile::system(),
        options: Options::default(),
        grant: Grant::private(),
        claimed: Default::default(),
        speakers: Default::default(),
    };
    let shared = Shared {
        inner: Default::default(),
        host: None,
    };
    let (send, input) = sync_channel(4);
    let (tx, turns) = sync_channel(2);
    let speech = |level: i16| Input {
        reply: Cancellation::default(),
        epoch: 0,
        speaker: Some("one".into()),
        pcm: (0..8000)
            .map(|i| if i % 40 < 20 { level } else { -level })
            .collect(),
        at: Instant::now(),
        finish: false,
    };
    let first = speech(5000);
    let onset = first.at;
    send.send(first).unwrap();
    {
        let mut d = lock(&shared.inner);
        d.view.destination = Some(target);
        d.view.encrypted = true;
        d.view.consented = vec!["one".into()];
        d.saving("one".into(), true);
    }
    send.send(speech(5000)).unwrap();
    send.send(speech(0)).unwrap();
    send.send(speech(0)).unwrap();
    drop(send);
    pump(
        &shared,
        &session,
        &mut None,
        &input,
        tx,
        &mut Sources::new(),
        &mut None,
    )
    .unwrap();
    let turn = turns.try_recv().unwrap();
    assert_eq!(turn.input.at, onset, "saving would cover pre-grant speech");
    assert!(
        turn.queued > onset,
        "queue expiry starts when the whole turn is ready"
    );
    assert!(turns.try_recv().is_err());
}

fn queue(
    tx: &SyncSender<QueuedTurn>,
    d: &mut Inner,
    speaker: Option<String>,
    pcm: Vec<i16>,
    at: Instant,
) {
    d.missed();
    let input = Input {
        reply: d.voice.clone(),
        epoch: d.input_epoch,
        speaker,
        pcm,
        at,
        finish: true,
    };
    if tx
        .try_send(QueuedTurn {
            input,
            queued: Instant::now(),
        })
        .is_err()
    {
        d.dropped(1);
        d.issue(Error::new(
            "turn_capacity",
            "Transcription is behind. A turn could not be accepted.",
        ));
    }
}

pub(crate) fn allowed(view: &Snapshot, speaker: &Option<String>) -> bool {
    match view.destination.as_ref() {
        Some(Target::Discord { .. }) => {
            view.encrypted
                && speaker
                    .as_ref()
                    .is_some_and(|id| view.consented.contains(id))
        }
        Some(_) => speaker.is_none(),
        None => false,
    }
}

pub(crate) fn handle(
    shared: &Shared,
    s: &Session,
    event: TransportEvent,
    capture_epoch: u64,
) -> Result<()> {
    let mut d = lock(&shared.inner);
    if s.stop.cancelled() {
        return Ok(());
    }
    match event {
        TransportEvent::Admitted
            if matches!(d.view.state, State::Connecting | State::Recovering) =>
        {
            d.state(State::Admitted)
        }
        TransportEvent::Ready if d.view.state == State::Admitted => {
            d.view.listening = true;
            d.view.encrypted = matches!(s.target, Target::Discord { .. });
            d.state(State::Ready);
            d.controls();
        }
        TransportEvent::Media if d.view.state == State::Ready => {
            d.view.media = true;
            d.health();
        }
        TransportEvent::Consent { speaker, granted } => {
            if !matches!(s.target, Target::Discord { .. })
                || !safe_text(&speaker, 64)
                || speaker.contains('@')
            {
                return Err(Error::new(
                    "consent_source",
                    "Unrecognized speaker authorization.",
                ));
            }
            if granted {
                if !d.view.consented.contains(&speaker) && d.view.consented.len() < 16 {
                    d.view.consented.push(speaker.clone());
                } else {
                    return Ok(());
                }
            } else {
                d.view.consented.retain(|id| id != &speaker);
                if translate::continuous(s) {
                    d.withdraw(&speaker);
                } else {
                    d.clear_input();
                    d.cut();
                }
            }
            d.emit(EventKind::Consent { speaker, granted });
        }
        TransportEvent::Saving { speaker, granted } => {
            if !matches!(s.target, Target::Discord { .. }) || !safe_text(&speaker, 64) {
                return Err(Error::new(
                    "consent_source",
                    "Unrecognized speaker authorization.",
                ));
            }
            d.saving(speaker, granted);
            #[cfg(feature = "discord")]
            if granted {
                // The reader timestamps the grant before the pump sees it. Audio
                // already in the pipe after that grant belongs to this interval.
                let speakers = lock(&s.speakers);
                for (id, at) in &mut d.saving_since {
                    if let Some(since) = speakers.since(id) {
                        *at = since;
                    }
                }
            }
        }
        TransportEvent::Audio { speaker, pcm } => {
            if d.view.state != State::Ready
                || capture_epoch != d.input_epoch
                || !d.view.listening
                || !allowed(&d.view, &speaker)
                || pcm.is_empty()
                || pcm.len() > INPUT_HZ as usize
            {
                d.dropped(1);
                return Ok(());
            }
            d.view.input_level = level(&pcm);
            d.last_input = Some(Instant::now());
            let at = Instant::now();
            #[cfg(feature = "discord")]
            let at = lock(&s.speakers).captured.take().unwrap_or(at);
            let input = Input {
                reply: d.voice.clone(),
                epoch: d.input_epoch,
                speaker,
                pcm,
                at,
                finish: false,
            };
            let sent = d.input.as_ref().ok_or(NOT_READY)?.try_send(input);
            if let Err(TrySendError::Full(input) | TrySendError::Disconnected(input)) = sent {
                d.lost(&input.pcm);
            }
        }
        TransportEvent::Encryption(ready) if matches!(s.target, Target::Discord { .. }) => {
            d.view.encrypted = ready;
            if !ready {
                d.view.media = false;
            }
            d.clear_input();
            d.cut();
            d.health();
        }
        TransportEvent::Muted(muted) => {
            if d.view.host_muted != muted {
                d.cut();
            }
            d.view.host_muted = muted;
            d.controls();
        }
        TransportEvent::Recovering => {
            d.diagnostics.record_reconnect();
            d.missed();
            d.clear_input();
            d.cut();
            d.view.listening = false;
            d.view.media = false;
            d.view.consented.clear();
            d.view.encrypted = false;
            d.state(State::Recovering);
        }
        TransportEvent::Disconnected(reason) => {
            return Err(Error::new("disconnected", reason));
        }
        TransportEvent::Dropped(n) => {
            d.dropped(n);
        }
        _ => {
            return Err(Error::new(
                "transport_order",
                "The room reported readiness out of order.",
            ));
        }
    }
    Ok(())
}

fn output(shared: &Shared, t: &mut dyn Transport) -> Result<()> {
    let mut d = lock(&shared.inner);
    if !d.public() {
        return Ok(());
    }
    let Some(block) = d.output.as_mut() else {
        return Ok(());
    };
    if Instant::now() < block.due || block.cancel.cancelled() {
        return Ok(());
    }
    if block.due.elapsed() > MAX_AGE {
        d.cut();
        d.dropped(1);
        return Err(Error::new(
            "playback_stalled",
            "Queued speech expired before delivery.",
        ));
    }
    if block.offset == block.pcm.len() {
        d.output = None;
        d.view.output_level = 0.;
        d.view.speaking = false;
        d.health();
        return Ok(());
    }
    let end = (block.offset + 480).min(block.pcm.len());
    let mut frame = [0i16; 480];
    frame[..end - block.offset].copy_from_slice(&block.pcm[block.offset..end]);
    let queued = block.due.elapsed().as_millis() as u64;
    let start = Instant::now();
    if let Err(err) = t.play(&frame) {
        if err.code != "frame_stale" {
            return Err(err);
        }
        d.cut();
        d.dropped(1);
        d.health();
        return Ok(());
    }
    block.offset = end;
    block.due = (block.due + Duration::from_millis(20)).max(Instant::now());
    let elapsed = block.started.elapsed().as_millis() as u64;
    d.view.queue_age_ms = queued;
    d.diagnostics.record_queue_age(queued);
    d.diagnostics.record_layer_send(
        DeliveryLayer::ConnectorSend,
        start.elapsed().as_millis() as u64,
    );
    d.view.output_level = level(&frame);
    if !d.view.speaking && d.view.output_level > 0.0 {
        d.diagnostics.record_time_to_first_audio(elapsed);
        d.view.speaking = true;
        d.health();
    }
    Ok(())
}

struct Conversation {
    wake: WakeDetector,
    gate: TurnGate,
    pause: PauseGuard,
    waiting: BTreeMap<String, (Option<String>, Cancellation)>,
    previous: Option<(String, String)>,
}
impl Conversation {
    fn new(s: &Session) -> Self {
        let config = WakeConfig {
            aliases: s.profile.preferences.aliases.clone(),
            addressed_only: s.grant.addressed_only,
            follow_up_window_ms: if matches!(s.target, Target::Discord { .. }) {
                8000
            } else {
                0
            },
        };
        Self {
            wake: WakeDetector::new(config).expect("validated profile"),
            gate: TurnGate::default(),
            pause: PauseGuard::new(PauseGuardConfig {
                incomplete_pause_ms: 12_000,
                ellipsis_pause_ms: 12_000,
                max_hold_ms: 16_000,
                max_buffer_bytes: 32_768,
                ..Default::default()
            }),
            waiting: BTreeMap::new(),
            previous: None,
        }
    }
    fn turn(&mut self, shared: &Shared, s: &Session, epoch: u64) {
        let now = now_ms();
        self.waiting.retain(|name, (speaker, reply)| {
            if reply.cancelled() {
                self.pause.reset_speaker(name);
                return false;
            }
            let PauseDecision::Ready { text, .. } = self.pause.poll(name, now) else {
                return true;
            };
            let mut d = lock(&shared.inner);
            if d.input_epoch != epoch
                || reply.cancelled()
                || !allowed(&d.view, speaker)
                || s.valid().is_err()
                || d.view.takeover
            {
                return false;
            }
            self.wake.reset_on_speaker_change(name);
            let wake = self.wake.evaluate(WakeInput {
                speaker: name,
                text: &text,
                timestamp_ms: now,
                is_speaking: d.view.speaking,
            });
            if matches!(wake, WakeDecision::BargeIn { .. }) {
                d.cut();
                return false;
            }
            let addressed = matches!(
                wake,
                WakeDecision::Addressed {
                    has_request: true,
                    ..
                } | WakeDecision::FollowUp { .. }
            );
            if (s.grant.mode != Mode::Copilot && !addressed)
                || !self.gate.admit(&s.profile.preferences, &text, false, now)
            {
                return false;
            }
            if s.grant.mode == Mode::Participant && !d.public() {
                return false;
            }
            if d.view.review_id.is_some() {
                return false;
            }
            if d.processing || d.output.is_some() {
                d.cut();
            }
            let followup = matches!(wake, WakeDecision::FollowUp { .. }) && speaker.is_some();
            let request = match &self.previous {
                Some((id, last)) if followup && id == name => format!(
                    "Previous utterance from this speaker: {last}\nCurrent utterance: {text}"
                ),
                _ => text.clone(),
            };
            if let Err(e) = d.submit(Request::Reply(request)) {
                d.issue(e);
            } else {
                self.previous = speaker.as_ref().map(|id| (id.clone(), text));
            }
            false
        });
    }
}

pub(crate) fn settle(
    shared: &Shared,
    s: &Session,
    mut d: MutexGuard<'_, Inner>,
    segment: &Segment,
    captured: Instant,
) -> Result<()> {
    let emitted = d.transcript(segment.clone());
    let saving = match &segment.speaker {
        Some(id) if matches!(s.target, Target::Discord { .. }) => {
            let granted = d
                .saving_since
                .get(id)
                .is_some_and(|since| captured >= *since);
            let mut speakers = lock(&s.speakers);
            #[cfg(feature = "discord")]
            let granted = granted && speakers.covers(id, captured);
            speakers.spoke(id, granted);
            granted
        }
        _ => true,
    };
    drop(d);
    let saved = match emitted {
        Ok(()) if s.grant.retain && saving => shared.host().and_then(|h| h.append(&s.id, segment)),
        result => result,
    };
    let mut d = lock(&shared.inner);
    if let Err(err) = saved {
        d.unsaved |= emitted.is_ok();
        d.last_error = Some(err);
        d.issue(err);
        s.stop.cancel();
        return Err(err);
    }
    if segment.finalised {
        d.unsettled = d.unsettled.saturating_sub(1);
    }
    Ok(())
}

fn recognize(shared: &Shared, s: &Session, rx: Receiver<QueuedTurn>) {
    let mut policy = Conversation::new(s);
    let mut epoch = lock(&shared.inner).input_epoch;
    let mut segment_id = 0;
    while !s.stop.cancelled() {
        let next = lock(&shared.inner).input_epoch;
        if next != epoch {
            policy = Conversation::new(s);
            epoch = next;
        }
        policy.turn(shared, s, epoch);
        let QueuedTurn {
            input: block,
            queued,
        } = match rx.recv_timeout(Duration::from_millis(25)) {
            Ok(data) => data,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => continue,
        };
        let cancel = {
            let mut d = lock(&shared.inner);
            if block.epoch != d.input_epoch
                || queued.elapsed() > Duration::from_secs(15)
                || !allowed(&d.view, &block.speaker)
            {
                d.dropped(1);
                continue;
            }
            if !d.events.room() {
                d.last_error = Some(FULL);
                d.issue(FULL);
                s.stop.cancel();
                break;
            }
            if block.epoch != epoch {
                policy = Conversation::new(s);
                epoch = block.epoch;
            }
            d.recognizer.clone()
        };
        if s.profile.provider == "system" {
            let mut d = lock(&shared.inner);
            if !cancel.cancelled()
                && !block.reply.cancelled()
                && !d.view.takeover
                && d.preview.is_none()
                && let Err(e) =
                    d.submit(Request::Playback(resample(&block.pcm, INPUT_HZ, OUTPUT_HZ)))
            {
                d.issue(e);
            }
            continue;
        }
        segment_id += 1;
        let mut segment = Segment {
            id: segment_id,
            speaker: block.speaker.clone(),
            text: String::new(),
            finalised: false,
            at_ms: now_ms(),
        };
        let result = (|| {
            cancel.check()?;
            s.valid()?;
            let key = shared.resolve(&s.profile.provider, &s.profile.account, &cancel)?;
            provider::transcribe(&s.profile, &key, &block.pcm, &cancel, &mut |text| {
                if !safe_text(text, 8192) {
                    return;
                }
                let mut d = lock(&shared.inner);
                if !cancel.cancelled()
                    && d.input_epoch == block.epoch
                    && allowed(&d.view, &block.speaker)
                {
                    segment.text = text.into();
                    let _ = d.transcript(segment.clone());
                }
            })
        })();
        let mut d = lock(&shared.inner);
        if cancel.cancelled() || d.input_epoch != block.epoch || !allowed(&d.view, &block.speaker) {
            continue;
        }
        let text = match result {
            Ok(text) if safe_text(&text, 8192) => text,
            other => {
                d.view.segments.retain(|t| t.id != segment.id);
                d.cut();
                d.issue(other.err().unwrap_or(INVALID_TEXT));
                continue;
            }
        };
        segment.text = text;
        segment.finalised = true;
        if settle(shared, s, d, &segment, block.at).is_err() {
            break;
        }
        if block.reply.cancelled() {
            continue;
        }
        let name = segment.speaker.as_deref().unwrap_or("mixed");
        if !cancel.cancelled() {
            if policy.waiting.get(name).is_some_and(|(_, r)| r.cancelled()) {
                policy.pause.reset_speaker(name);
            }
            policy.pause.push_fragment(name, &segment.text, now_ms());
            policy
                .waiting
                .insert(name.into(), (block.speaker, block.reply));
        }
    }
}

fn speak(shared: &Shared, s: &Session, rx: Receiver<Work>) {
    while !s.stop.cancelled() {
        let job = match rx.recv_timeout(TICK) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if job.cancel.cancelled() {
            continue;
        }
        let result = respond(shared, s, &job);
        let mut d = lock(&shared.inner);
        if !job.cancel.cancelled() {
            d.processing = false;
            if let Err(err) = result {
                d.cut();
                d.issue(err);
            }
        }
    }
}

fn respond(shared: &Shared, s: &Session, work: &Work) -> Result<()> {
    work.cancel.check()?;
    s.valid()?;
    let p = &s.profile;
    let text = match &work.request {
        Request::Playback(audio) => {
            let result = play_local(
                shared,
                &PrivateAudio::complete(audio.clone()),
                &work.cancel,
                work.started,
            );
            let mut d = lock(&shared.inner);
            d.view.previewing = false;
            d.view.output_level = 0.;
            d.health();
            return result;
        }
        Request::Exact(text) => text.clone(),
        Request::Reply(input) => {
            let key = shared.resolve(&p.provider, &p.account, &work.cancel)?;
            let instructions = p.instructions(Some(&s.grant.reviewed_context));
            let reply = provider::reply(p, &key, &instructions, input, &work.cancel)?;
            work.cancel.check()?;
            let text = p.dictionary.preview_text(&reply, false).rendered;
            if !safe_text(&text, 2000) {
                return Err(INVALID_TEXT);
            }
            if s.grant.mode != Mode::Participant {
                let mut d = lock(&shared.inner);
                work.cancel.check()?;
                s.valid()?;
                d.draft(text, s.grant.mode == Mode::Delegate);
                return Ok(());
            }
            text
        }
    };
    if !lock(&shared.inner).public() {
        return Err(NOT_READY);
    }
    let pcm = synthesize(shared, p, &text, &work.cancel)?;
    let mut d = lock(&shared.inner);
    work.cancel.check()?;
    if !d.public() {
        return Err(NOT_READY);
    }
    d.output = Some(Output {
        pcm,
        offset: 0,
        due: Instant::now(),
        started: work.started,
        cancel: work.cancel.clone(),
    });
    Ok(())
}

pub fn resample(samples: &[i16], from: u32, to: u32) -> Vec<i16> {
    if samples.is_empty() || from == 0 || to == 0 {
        return vec![];
    }
    let size = (samples.len() as u64 * u64::from(to) / u64::from(from)) as usize;
    (0..size)
        .map(|i| {
            let at = i as u64 * u64::from(from);
            let j = (at / u64::from(to)) as usize;
            let rem = (at % u64::from(to)) as i64;
            let a = i64::from(samples[j]);
            let b = i64::from(*samples.get(j + 1).unwrap_or(&samples[j]));
            (a + (b - a) * rem / i64::from(to)) as i16
        })
        .collect()
}
