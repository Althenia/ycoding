use super::{
    App, Call, Job, Op, Outcome, Phase, Scope, Value, client_name, current, field, json, session,
};
use async_channel::{Receiver, Sender};
use compio::runtime::{Runtime, spawn_blocking};
use futures_util::{FutureExt, select_biased};
use std::{
    collections::VecDeque,
    future::pending,
    io,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use ycoding_client::{
    interaction::{
        PillVoiceClaim, claim_pill, claim_pill_voice, pill_claim, pill_claims, speech_settings,
    },
    voice_device::{LiveControl, LiveVoice, LiveVoiceEvent, LiveVoiceSettings},
};
use ycoding_schema::{DomainDecode, JsonValue, interaction::Generation};

pub(super) const OWNER_CHANGED: &str = "The microphone owner changed. Nothing was sent.";
const CLAIM_FAILED: &str = "Could not reserve the microphone. Reopen Live control on this Mac.";

#[derive(Default)]
pub(super) struct State {
    requested: Option<Target>,
    active: Option<Box<Listener>>,
    work: Option<(u64, Receiver<Local>)>,
    #[cfg(test)]
    fake: Option<TestDevice>,
}

struct Target {
    generation: String,
    attached: bool,
}

impl Target {
    fn matches(&self, data: &Value) -> bool {
        if !self.attached {
            return matches!(field(data, "state"), Some("unavailable" | "stopped"))
                && data["generation"] != self.generation;
        }
        super::read_status(data).is_some_and(|status| {
            status.platform == "macOS"
                && status.generation == self.generation
                && matches!(status.phase, Phase::Active | Phase::Paused(_))
                && status.task.is_none_or(|task| task.decisions == 0)
                && data["task"]["voice"] != "off"
        })
    }
}

struct Listener {
    serial: u64,
    target: Target,
    claim: Arc<PillVoiceClaim>,
    lifetime: Arc<()>,
    queue: VecDeque<Command>,
    flight: Option<(u64, Command)>,
    checked: bool,
    start: Option<LiveVoiceSettings>,
    device: Option<Device>,
    ready: bool,
    last_utterance: Option<u64>,
    owner_lost: Receiver<()>,
}

enum Command {
    Detail,
    Capabilities,
    Preparing(LiveVoiceSettings),
    Listening,
    Failure(String),
    Inhibit,
    Spoken { id: String, text: String },
}

struct Device {
    _voice: Option<LiveVoice>,
    events: Receiver<LiveVoiceEvent>,
    safety: Arc<Safety>,
    wake: Receiver<()>,
}

struct Safety {
    wake: Sender<()>,
    stop: AtomicBool,
}

impl LiveControl for Safety {
    fn inhibit(&self) {
        let _ = self.wake.try_send(());
    }

    fn stop_control(&self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
    }
}

pub(super) struct Permit {
    claim: Weak<PillVoiceClaim>,
    lifetime: Weak<()>,
}

impl Permit {
    fn new(claim: &Arc<PillVoiceClaim>, lifetime: &Arc<()>) -> Self {
        Self {
            claim: Arc::downgrade(claim),
            lifetime: Arc::downgrade(lifetime),
        }
    }

    pub(super) async fn current(&self) -> bool {
        let claim = self.claim.clone();
        spawn_blocking(move || claim.upgrade().is_some_and(|claim| claim.is_current()))
            .await
            .unwrap_or(false)
            && self.lifetime.strong_count() != 0
    }
}

fn monitor(permit: Permit) -> Receiver<()> {
    let (send, receive) = async_channel::bounded(1);
    if Runtime::try_current().is_some() {
        compio::runtime::spawn(async move {
            loop {
                select_biased! {
                    _ = send.closed().fuse() => return,
                    _ = compio::time::sleep(Duration::from_millis(500)).fuse() => {}
                }
                if !permit.current().await {
                    let _ = send.try_send(());
                    return;
                }
            }
        })
        .detach();
    }
    receive
}

enum Local {
    Opened(io::Result<()>),
    Settings(bool),
    Claimed(io::Result<Option<PillVoiceClaim>>),
    Ready(Result<LiveVoiceSettings, String>),
}

enum Update {
    Local(Option<Local>),
    Revoked,
    Inhibit,
    Audio(LiveVoiceEvent),
}

pub(crate) struct Event(u64, Update);

fn offload(app: &mut App, task: impl FnOnce() -> Local + Send + 'static) {
    if Runtime::try_current().is_none() {
        local(app, task());
        return;
    }
    let state = &mut app.interaction;
    state.serial = state.serial.wrapping_add(1);
    let (send, receive) = async_channel::bounded(1);
    state.voice.work = Some((state.serial, receive));
    spawn_blocking(move || {
        if !send.is_closed() {
            let _ = send.try_send(task());
        }
    })
    .detach();
}

fn selected(app: &App) -> bool {
    let Some(id) = app.id.as_deref() else {
        return false;
    };
    let info = app.session_info();
    cfg!(target_os = "macos")
        && app.online
        && app.fresh
        && !app.remote_runtime()
        && app.interaction.session.as_deref() == Some(id)
        && app.interaction.pending != Some(Op::Stop)
        && field(info, "id").is_none_or(|selected| selected == id)
        && info["scope"] != "standalone"
        && info["parentID"].is_null()
        && !info["time"]["archived"].is_number()
        && !crate::switcher::is_removed(info)
        && !crate::switcher::suppressed(app, id)
}

pub(super) fn in_use(app: &App) -> bool {
    let voice = &app.interaction.voice;
    voice.active.is_some() || voice.requested.is_some() || voice.work.is_some()
}

pub(crate) fn cancel(app: &mut App) {
    let voice = &mut app.interaction.voice;
    voice.active = None;
    voice.requested = None;
    voice.work = None;
}

pub(super) fn check_owner(app: &mut App) {
    if in_use(app)
        && (!selected(app)
            || (Runtime::try_current().is_none()
                && app
                    .interaction
                    .voice
                    .active
                    .as_ref()
                    .is_some_and(|active| !active.claim.is_current())))
    {
        cancel(app);
    }
}

pub(super) fn opened(app: &mut App, id: String) {
    if app.id.as_ref() != Some(&id) || !selected(app) {
        return;
    }
    app.interaction.opened = None;
    let claims = app.interaction.claims.clone();
    offload(app, move || {
        Local::Opened(
            claims
                .or_else(pill_claims)
                .ok_or_else(|| io::Error::other("No local home directory"))
                .and_then(|path| claim_pill(&path, &id, &client_name())),
        )
    });
}

pub(super) fn press(app: &mut App, generation: &str, action: &str) {
    if !selected(app) || Generation::decode(&JsonValue::String(generation.into())).is_err() {
        return;
    }
    let opened = app.interaction.opened == app.id;
    let attached = match current(app) {
        Some(status)
            if status.platform == "macOS"
                && status.generation == generation
                && matches!(status.phase, Phase::Active | Phase::Paused(_)) =>
        {
            true
        }
        None => !opened,
        Some(status)
            if opened
                && matches!(status.phase, Phase::Stopped { .. })
                && status.generation != generation =>
        {
            false
        }
        _ => return,
    };
    let voice = &app.interaction.voice;
    match action {
        "listen" if !in_use(app) && app.interaction.step.is_none() => {
            app.interaction.voice.requested = Some(Target {
                generation: generation.into(),
                attached,
            });
        }
        "end_voice"
            if voice
                .active
                .as_ref()
                .is_some_and(|v| v.target.generation == generation)
                || voice
                    .requested
                    .as_ref()
                    .is_some_and(|t| t.generation == generation) =>
        {
            cancel(app)
        }
        "settings" if opened && voice.work.is_none() => {
            let claims = app.interaction.claims.clone();
            let id = app.id.clone().unwrap();
            offload(app, move || {
                Local::Settings(
                    claims
                        .or_else(pill_claims)
                        .and_then(|path| pill_claim(&path, &id))
                        == Some(client_name()),
                )
            });
        }
        _ => {}
    }
}

pub(super) fn status(app: &mut App, data: &Value) {
    check_owner(app);
    let voice = &mut app.interaction.voice;
    if let Some(active) = &mut voice.active {
        if !active.target.matches(data) {
            cancel(app);
        } else if !active.target.attached {
            active.checked = false;
        }
        return;
    }
    let Some(target) = &mut voice.requested else {
        return;
    };
    if app.interaction.stale {
        return;
    }
    if data["generation"] == target.generation {
        target.attached = true;
    }
    if !target.matches(data) {
        cancel(app);
        return;
    }
    if voice.work.is_some() {
        return;
    }
    let id = app.id.clone().unwrap();
    let generation = target.generation.clone();
    let attached = target.attached;
    let claims = app.interaction.claims.clone();
    offload(app, move || {
        Local::Claimed(
            claims
                .or_else(pill_claims)
                .ok_or_else(|| io::Error::other("No local home directory"))
                .and_then(|path| {
                    let client = client_name();
                    if !attached && pill_claim(&path, &id).as_ref() != Some(&client) {
                        return Ok(None);
                    }
                    claim_pill_voice(&path, &id, &generation, &client)
                }),
        )
    });
}

fn local(app: &mut App, work: Local) {
    if !selected(app) {
        return cancel(app);
    }
    let state = &mut app.interaction;
    match work {
        Local::Opened(Ok(())) => state.opened.clone_from(&app.id),
        Local::Opened(Err(error)) => {
            state.notice = Some(format!(
                "The floating control opened, but its buttons cannot reach this terminal: {error}"
            ))
        }
        Local::Settings(true) => {
            crate::controls::open_page(app, crate::pages::PageId::LiveControl);
        }
        Local::Settings(false) => {}
        Local::Claimed(result) => {
            let Some(target) = state.voice.requested.take() else {
                return;
            };
            let claim = match result {
                Ok(Some(claim)) => Arc::new(claim),
                Ok(None) => return,
                Err(_) => {
                    state.notice = Some(CLAIM_FAILED.into());
                    return;
                }
            };
            state.serial = state.serial.wrapping_add(1);
            let lifetime = Arc::new(());
            state.voice.active = Some(Box::new(Listener {
                serial: state.serial,
                target,
                owner_lost: monitor(Permit::new(&claim, &lifetime)),
                claim,
                lifetime,
                queue: VecDeque::from([Command::Capabilities]),
                flight: None,
                checked: false,
                start: None,
                device: None,
                ready: false,
                last_utterance: None,
            }));
        }
        Local::Ready(Ok(settings)) => {
            if let Some(active) = &mut state.voice.active {
                active.start = Some(settings);
            }
        }
        Local::Ready(Err(reason)) if reason == OWNER_CHANGED => cancel(app),
        Local::Ready(Err(reason)) => fail(app, &reason),
    }
}

fn fail(app: &mut App, reason: &str) {
    let Some(active) = &mut app.interaction.voice.active else {
        return;
    };
    active.device = None;
    active.ready = false;
    active.start = None;
    active.queue.clear();
    let caption: String = crate::terminal::safe(reason)
        .chars()
        .take(super::NOTICE_CHARS)
        .collect();
    app.interaction.notice = Some(caption.clone());
    active.queue.push_back(Command::Failure(caption));
}

fn prepare(app: &mut App, settings: LiveVoiceSettings) {
    let Some(active) = &app.interaction.voice.active else {
        return;
    };
    let claim = Arc::downgrade(&active.claim);
    #[cfg(test)]
    if app.interaction.voice.fake.is_some() {
        return local(app, Local::Ready(Ok(settings)));
    }
    offload(app, move || {
        #[cfg(target_os = "macos")]
        if !ycoding_client::voice_device::microphone_granted() {
            return Local::Ready(Err("Microphone access is off. Allow this terminal in System Settings → Privacy & Security → Microphone, then start voice again.".into()));
        }
        let ready = LiveVoice::readiness(&settings).and_then(|()| {
            if !claim.upgrade().is_some_and(|claim| claim.is_current()) {
                return Err(OWNER_CHANGED.into());
            }
            Ok(settings)
        });
        Local::Ready(ready)
    });
}

pub(super) fn start(app: &mut App) -> bool {
    check_owner(app);
    let state = &mut app.interaction;
    if state.stale || state.pending.is_some() {
        return false;
    }
    let Some(active) = &mut state.voice.active else {
        return false;
    };
    let Some(settings) = active.start.take() else {
        return false;
    };
    if app.voice.is_active() {
        fail(app, "End voice chat before starting Live control speech.");
        return false;
    }
    let (send, wake) = async_channel::bounded(1);
    let safety = Arc::new(Safety {
        wake: send,
        stop: AtomicBool::new(false),
    });
    #[cfg(test)]
    if let Some(fake) = state.voice.fake.take() {
        assert!(fake.started.try_send((settings, safety.clone())).is_ok());
        active.device = Some(Device {
            _voice: None,
            events: fake.events,
            safety,
            wake,
        });
        return true;
    }
    match LiveVoice::start_granted_at_rate(settings, 100, safety.clone()) {
        Ok(voice) => {
            active.device = Some(Device {
                events: voice.events(),
                _voice: Some(voice),
                safety,
                wake,
            });
            true
        }
        Err(reason) => {
            fail(app, &reason);
            false
        }
    }
}

pub(crate) async fn next(state: &super::State) -> Event {
    let work = async {
        let Some((serial, receive)) = &state.voice.work else {
            return pending().await;
        };
        Event(*serial, Update::Local(receive.recv().await.ok()))
    };
    let stream = async {
        let Some(active) = &state.voice.active else {
            return pending().await;
        };
        let input = async {
            let Some(device) = &active.device else {
                return pending().await;
            };
            select_biased! {
                _ = device.wake.recv().fuse() => if device.safety.stop.load(Ordering::Acquire) {
                    Update::Audio(LiveVoiceEvent::StopPhrase)
                } else { Update::Inhibit },
                event = device.events.recv().fuse() => Update::Audio(event.unwrap_or(LiveVoiceEvent::Ended)),
            }
        };
        let revoked = async {
            if active.owner_lost.recv().await.is_err() {
                return pending().await;
            }
            Update::Revoked
        };
        let update = select_biased! {
            revoked = revoked.fuse() => revoked,
            input = input.fuse() => input,
        };
        Event(active.serial, update)
    };
    select_biased! {
        event = stream.fuse() => event,
        event = work.fuse() => event,
    }
}

pub(crate) fn apply(app: &mut App, Event(serial, update): Event) {
    check_owner(app);
    let state = &mut app.interaction.voice;
    if let Update::Local(work) = update {
        if state.work.take_if(|(id, _)| *id == serial).is_none() {
            return;
        }
        match work {
            Some(work) => local(app, work),
            None => {
                cancel(app);
                app.interaction.notice = Some(CLAIM_FAILED.into());
            }
        }
        return;
    }
    let Some(active) = state.active.as_mut().filter(|a| a.serial == serial) else {
        return;
    };
    if matches!(update, Update::Revoked) {
        return cancel(app);
    }
    if active.device.is_none() {
        return;
    }
    match update {
        Update::Inhibit if active.target.attached && active.ready => {
            if !active
                .queue
                .iter()
                .any(|cmd| matches!(cmd, Command::Inhibit))
            {
                active.queue.push_front(Command::Inhibit);
            }
        }
        Update::Audio(LiveVoiceEvent::StopPhrase) => {
            if active.target.attached {
                super::stop(app);
            } else {
                cancel(app);
            }
        }
        Update::Audio(LiveVoiceEvent::Listening) if !active.ready => {
            active.ready = true;
            active.queue.push_back(Command::Listening);
        }
        Update::Audio(LiveVoiceEvent::Instruction { utterance, text }) if active.ready => {
            if active.last_utterance.is_some_and(|seen| utterance <= seen) {
                return;
            }
            active.last_utterance = Some(utterance);
            let text = text.trim();
            if text.is_empty() {
                return;
            }
            if text.chars().count() > super::CORRECTION_CHARS || text.chars().any(char::is_control)
            {
                return fail(
                    app,
                    "That correction was not sent. Use up to 4096 characters on one line.",
                );
            }
            if active.queue.len() >= 8 {
                return fail(
                    app,
                    "Voice is busy. Check your last correction before starting again.",
                );
            }
            let Ok(id) = session::new_id("spoken") else {
                return fail(app, "Could not identify the correction. Nothing sent.");
            };
            active.queue.push_back(Command::Spoken {
                id,
                text: text.into(),
            });
            if !active.target.attached {
                active.device = None;
            }
        }
        Update::Audio(LiveVoiceEvent::Failed(reason) | LiveVoiceEvent::SpeechFailed(reason)) => {
            fail(app, &reason)
        }
        Update::Audio(LiveVoiceEvent::Ended) => fail(
            app,
            "Voice ended unexpectedly. Check microphone access and start again.",
        ),
        _ => {}
    }
}

pub(super) fn due(app: &mut App) -> Option<Job> {
    let state = &mut app.interaction;
    if state.stale || state.pending.is_some() {
        return None;
    }
    let active = state.voice.active.as_mut()?;
    if active.flight.is_some() || active.queue.is_empty() {
        return None;
    }
    let id = state.session.as_deref()?;
    let target = &active.target;
    let command = if !target.attached && !std::mem::take(&mut active.checked) {
        Command::Detail
    } else {
        active.queue.pop_front()?
    };
    let read = |operation| Call {
        operation,
        scope: Scope::Session(id.into()),
        request: json!({"params":{"sessionID":id}}),
    };
    let request = || {
        session::session_call(
            "session.interaction.request",
            id,
            json!({"platform":"macos","control":"attended"}),
        )
    };
    let generation = &target.generation;
    let call = match &command {
        Command::Capabilities => read("session.interaction.capabilities"),
        Command::Detail => read("session.interaction.detail"),
        Command::Inhibit => session::session_call(
            "session.interaction.control",
            id,
            json!({"generation":generation,"action":"inhibit"}),
        ),
        Command::Spoken { id: key, text } if target.attached => session::session_call(
            "session.interaction.control",
            id,
            json!({"generation":generation,"action":"steer","source":"spoken","text":text,"requestID":key}),
        ),
        Command::Spoken { text, .. } => {
            let mut call = request();
            call.request["firstSpoken"] = json!(text);
            call
        }
        audio => {
            let (phase, caption) = match audio {
                Command::Preparing(_) => ("preparing", "Starting voice…"),
                Command::Listening => ("listening", "Listening"),
                Command::Failure(reason) => ("failed", reason.as_str()),
                _ => unreachable!(),
            };
            let mut call = request();
            let mut audio = json!({"phase":phase, "text":caption});
            if target.attached {
                audio["generation"] = json!(generation);
            }
            call.request["pillAudio"] = audio;
            call
        }
    };
    state.serial = state.serial.wrapping_add(1);
    active.flight = Some((state.serial, command));
    Some(Job {
        serial: state.serial,
        call,
        pill: true,
        permit: Some(Permit::new(&active.claim, &active.lifetime)),
    })
}

pub(super) fn owns(app: &App, serial: u64) -> bool {
    app.interaction
        .voice
        .active
        .as_ref()
        .and_then(|active| active.flight.as_ref())
        .is_some_and(|(id, _)| *id == serial)
}

pub(super) fn settle(app: &mut App, outcome: Outcome) {
    check_owner(app);
    let Some(active) = &mut app.interaction.voice.active else {
        return;
    };
    let Some((_, command)) = active.flight.take() else {
        return;
    };
    let result = match outcome.result {
        Ok(value) => value,
        Err(error) => {
            if error == OWNER_CHANGED || matches!(command, Command::Detail | Command::Failure(_)) {
                cancel(app);
                app.interaction.notice = Some(super::bounded(&error, super::NOTICE_CHARS));
            } else {
                let reason = if outcome.lost {
                    format!("Not confirmed, and not sent again · {error}")
                } else {
                    error
                };
                fail(app, &reason);
            }
            return;
        }
    };
    let data = &result["data"];
    match command {
        Command::Detail => {
            let expected = app
                .interaction
                .status
                .as_ref()
                .map(|s| s.generation.as_str());
            if data["revealed"] == active.target.generation && field(data, "generation") == expected
            {
                active.checked = true;
            } else {
                cancel(app);
            }
        }
        Command::Capabilities => {
            if data["pill"] != true {
                return fail(app, super::NO_PILL);
            }
            if app.voice.is_active() {
                return fail(app, "End voice chat before starting Live control speech.");
            }
            let Some(speech) = data["speech"]
                .as_object()
                .filter(|s| s.contains_key("input") && s.contains_key("output"))
            else {
                return fail(
                    app,
                    "Speech settings are unavailable. Reopen Live control on this Mac.",
                );
            };
            match speech_settings(Some(speech)) {
                Ok(settings) => active.queue.push_back(Command::Preparing(settings)),
                Err(reason) => fail(app, &reason),
            }
        }
        Command::Failure(_) => cancel(app),
        Command::Spoken { .. } if !active.target.attached => cancel(app),
        _ if !active.target.matches(data) => cancel(app),
        Command::Preparing(settings) => prepare(app, settings),
        _ => {}
    }
}

#[cfg(test)]
struct TestDevice {
    started: Sender<(LiveVoiceSettings, Arc<dyn LiveControl>)>,
    events: Receiver<LiveVoiceEvent>,
}

#[cfg(all(test, target_os = "macos"))]
pub(super) struct Fake {
    pub(super) started: Receiver<(LiveVoiceSettings, Arc<dyn LiveControl>)>,
    pub(super) events: Sender<LiveVoiceEvent>,
}

#[cfg(all(test, target_os = "macos"))]
pub(super) fn fake(app: &mut App) -> Fake {
    let (started, starts) = async_channel::bounded(1);
    let (send, events) = async_channel::bounded(16);
    app.interaction.voice.fake = Some(TestDevice { started, events });
    Fake {
        started: starts,
        events: send,
    }
}
