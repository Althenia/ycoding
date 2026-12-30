use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Effect {
    Notify(String),
    Sound(&'static str, f64),
    Cue(
        ycoding_client::voice_device::Cue,
        ycoding_client::voice_device::CueKind,
        f64,
    ),
    Stop,
}

struct Request {
    serial: u64,
    event: Value,
    checking: bool,
    available_at: u64,
    notified: bool,
    sound_delivered: bool,
}

#[derive(Default)]
pub(crate) struct Sessions {
    pub(crate) states: BTreeMap<String, State>,
    quotas: BTreeMap<String, (String, bool)>,
    quota_order: std::collections::VecDeque<String>,
    quota_ready: BTreeSet<String>,
    pub(crate) masters: Option<Vec<String>>,
    pub(crate) quiet: Vec<(String, &'static str)>,
}

impl Sessions {
    pub(crate) fn available(&mut self) {
        self.quota_ready.extend(self.quotas.keys().cloned());
        for state in self.states.values_mut() {
            state.available();
        }
    }

    pub(crate) fn reconnect(&mut self) {
        for state in self.states.values_mut() {
            state.checks.clear();
            for request in state.requests.values_mut() {
                request.checking = false;
            }
            if state.waiting {
                state.settlement = Some((state.generation, state.completed));
            }
        }
        self.available();
    }

    pub(crate) fn event(
        &mut self,
        settings: &Value,
        event: &Value,
        focused: bool,
        mut effect: impl FnMut(Effect) -> bool,
    ) -> bool {
        if event["type"] == "provider.quota.pace" {
            let (Some(id), Some(body)) = (event["id"].as_str(), event["data"]["body"].as_str())
            else {
                return false;
            };
            let fresh = !self.quotas.contains_key(id);
            if fresh {
                self.quotas.insert(id.to_owned(), (body.to_owned(), false));
                self.quota_order.push_back(id.to_owned());
                if self.quota_order.len() > 32
                    && let Some(old) = self.quota_order.pop_front()
                {
                    self.quotas.remove(&old);
                }
            }
            self.quota_ready.insert(id.to_owned());
            return fresh;
        }
        let data = &event["data"];
        let owner = data["form"]["sessionID"]
            .as_str()
            .or_else(|| data["rootSessionID"].as_str())
            .or_else(|| data["sessionID"].as_str());
        if let Some(owner) = owner {
            if owner == "global" && !event["location"].is_object() {
                for (key, state) in &mut self.states {
                    if key.starts_with("global\0") {
                        state.event(owner, settings, event, focused, &mut effect);
                    }
                }
                return false;
            }
            let key = if owner == "global" {
                format!(
                    "global\0{}\0{}",
                    event["location"]["directory"].as_str().unwrap_or_default(),
                    event["location"]["workspaceID"]
                        .as_str()
                        .unwrap_or_default()
                )
            } else {
                owner.to_owned()
            };
            let state = self.states.entry(key).or_default();
            if owner == "global" {
                state.set_location(event["location"].clone());
            }
            state.masters = self.masters.clone();
            state.quiet = self.quiet.clone();
            state.event(owner, settings, event, focused, effect);
        }
        false
    }

    pub(crate) fn deliver_quotas(
        &mut self,
        settings: &Value,
        focused: bool,
        mut effect: impl FnMut(Effect) -> bool,
    ) {
        if self.quota_ready.is_empty() {
            return;
        }
        let ready = std::mem::take(&mut self.quota_ready);
        if settings["enabled"] == false {
            return;
        }
        for id in &self.quota_order {
            if !ready.contains(id) {
                continue;
            }
            let Some((body, delivered)) = self.quotas.get_mut(id) else {
                continue;
            };
            if !*delivered {
                if body.trim().is_empty() {
                    continue;
                }
                if settings["notifications"] != false && !focused {
                    *delivered = effect(Effect::Notify(body.clone()));
                }
                if settings["sound"] != false {
                    effect(cue(settings, "default"));
                }
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    session: String,
    pub(crate) location: Value,
    pub(crate) masters: Option<Vec<String>>,
    pub(crate) quiet: Vec<(String, &'static str)>,
    requests: BTreeMap<(String, String), Request>,
    completion_calls: BTreeSet<String>,
    completed: bool,
    active: bool,
    terminal: bool,
    checks: Vec<(String, String, Value, u64)>,
    request_serial: u64,
    availability: u64,
    settlement: Option<(u64, bool)>,
    generation: u64,
    initial_generation: u64,
    initial_checks: Vec<u64>,
    failure: Option<(u64, Value)>,
    waiting: bool,
}

fn external_allowed(
    settings: &Value,
    masters: Option<&[String]>,
    session: &str,
    kind: &str,
) -> bool {
    if session == "global" {
        return true;
    }
    let filter = &settings["coordination"];
    if let Some(categories) = filter["categories"].as_array()
        && !categories.iter().any(|category| category == kind)
    {
        return false;
    }
    match filter["scope"].as_str().unwrap_or("all") {
        "all" => true,
        "coordinators" => masters.is_some_and(|masters| masters.iter().any(|id| id == session)),
        "selected" => {
            masters.is_some_and(|masters| masters.iter().any(|id| id == session))
                && filter["sessionIDs"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == session))
        }
        _ => false,
    }
}

impl State {
    fn quieted(&self, kind: &str) -> bool {
        self.quiet
            .iter()
            .any(|(session, quiet)| *session == self.session && *quiet == kind)
    }
    pub(crate) fn set_location(&mut self, location: Value) {
        if self.location != location {
            self.location = location;
            self.requests.clear();
            self.checks.clear();
        }
    }
    pub(crate) fn event(
        &mut self,
        session: &str,
        settings: &Value,
        event: &Value,
        focused: bool,
        effect: impl FnMut(Effect) -> bool,
    ) {
        if self.session != session {
            self.session = session.to_owned();
            self.requests.clear();
            self.checks.clear();
            self.completion_calls.clear();
            self.completed = false;
            self.active = false;
            self.terminal = false;
            self.settlement = None;
            self.initial_checks.clear();
            self.failure = None;
            self.waiting = false;
            self.generation += 1;
        }
        let data = &event["data"];
        let kind = event["type"].as_str().unwrap_or_default();
        if kind.starts_with("session.") {
            if data["sessionID"].as_str() != Some(session) {
                return;
            }
            match kind {
                "session.execution.started" => {
                    self.generation += 1;
                    self.settlement = None;
                    if !self.active && !self.waiting {
                        self.initial_generation = self.generation;
                        self.initial_checks.push(self.initial_generation);
                    }
                    self.waiting = false;
                    self.active = true;
                    self.terminal = false;
                    self.completed = false;
                    self.completion_calls.clear();
                    return;
                }
                "session.tool.input.started" if self.active && data["name"] == "task_complete" => {
                    if let Some(id) = data["callID"].as_str() {
                        self.completion_calls.insert(id.to_owned());
                    }
                    return;
                }
                "session.tool.success" if self.active => {
                    if data["callID"]
                        .as_str()
                        .is_some_and(|id| self.completion_calls.remove(id))
                    {
                        self.completed = true;
                    }
                    return;
                }
                "session.tool.failed" => {
                    if let Some(id) = data["callID"].as_str() {
                        self.completion_calls.remove(id);
                    }
                    return;
                }
                "session.work.completed" => {
                    if self.active {
                        self.completed = true;
                    }
                    return;
                }
                "session.execution.succeeded" => {
                    if self.terminal || self.waiting {
                        return;
                    }
                    if data["taskCompleted"] == true {
                        self.completed = true;
                    }
                    if !self.active {
                        self.initial_generation = self.generation;
                        self.initial_checks.push(self.initial_generation);
                    }
                    self.waiting = true;
                    self.active = false;
                    self.settlement = Some((self.generation, self.completed));
                    return;
                }
                "session.execution.failed" => {
                    if self.terminal {
                        return;
                    }
                    self.terminal = true;
                    self.settlement = None;
                    self.generation += 1;
                    self.active = false;
                    self.waiting = false;
                    self.completed = false;
                    self.failure = Some((self.generation, event.clone()));
                    return;
                }
                "session.execution.interrupted" => {
                    self.settlement = None;
                    self.generation += 1;
                    self.active = false;
                    self.waiting = false;
                    self.completed = false;
                    if data["reason"] == "shutdown" {
                        self.terminal = true;
                        self.failure = Some((
                            self.generation,
                            serde_json::json!({"type":"session.execution.failed","data":{"error":{"message":"Session interrupted"}}}),
                        ));
                    }
                    return;
                }
                _ => return,
            }
        }
        let (category, opening) = match kind {
            "question.asked" => ("question", true),
            "question.replied" | "question.rejected" | "question.timed_out" => ("question", false),
            "permission.asked" => ("permission", true),
            "permission.replied" => ("permission", false),
            "guardrail.asked" => ("guardrail", true),
            "guardrail.replied" | "guardrail.cancelled" => ("guardrail", false),
            "form.created" => ("form", true),
            "form.replied" | "form.cancelled" | "form.timed_out" => ("form", false),
            _ => {
                dispatch(settings, event, focused, effect);
                return;
            }
        };
        let owner = if category == "form" && opening {
            data["form"]["sessionID"].as_str()
        } else if category == "guardrail" {
            data["rootSessionID"].as_str()
        } else if category == "permission" {
            data["rootSessionID"]
                .as_str()
                .or(data["sessionID"].as_str())
        } else {
            data["sessionID"].as_str()
        };
        let global = category == "form" && owner == Some("global");
        if global
            && ((opening && !event["location"].is_object())
                || (event["location"].is_object()
                    && (event["location"]["directory"] != self.location["directory"]
                        || event["location"]["workspaceID"] != self.location["workspaceID"])))
        {
            return;
        }
        if owner != Some(session) && !global {
            return;
        }
        let id = if category == "form" && opening {
            data["form"]["id"].as_str()
        } else if opening || category == "form" {
            data["id"].as_str()
        } else {
            data["requestID"].as_str()
        };
        let Some(id) = id else { return };
        let key = (category.to_owned(), id.to_owned());
        if opening {
            let target = match category {
                "form" | "question" => "question",
                "guardrail" => "review",
                _ => "permission",
            };
            if !external_allowed(settings, self.masters.as_deref(), session, target) {
                return;
            }
            if !self.requests.contains_key(&key) {
                self.request_serial += 1;
                self.requests.insert(
                    key,
                    Request {
                        serial: self.request_serial,
                        event: event.clone(),
                        checking: true,
                        available_at: self.availability,
                        notified: false,
                        sound_delivered: false,
                    },
                );
                self.checks.push((
                    category.to_owned(),
                    id.to_owned(),
                    event.clone(),
                    self.request_serial,
                ));
            } else if let Some(request) = self.requests.get_mut(&key)
                && !request.checking
                && !request.notified
            {
                request.checking = true;
                request.available_at = self.availability;
                self.checks.push((
                    category.to_owned(),
                    id.to_owned(),
                    request.event.clone(),
                    request.serial,
                ));
            }
        } else {
            self.requests.remove(&key);
        }
    }

    pub(crate) fn settlement(&mut self) -> Option<(u64, bool)> {
        self.settlement.take()
    }

    pub(crate) fn initial_checks(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.initial_checks)
    }

    pub(crate) fn initial_generation(&self) -> u64 {
        self.initial_generation
    }

    pub(crate) fn refresh_initial(&mut self) {
        self.initial_checks.push(self.initial_generation);
    }

    pub(crate) fn failure(&mut self) -> Option<(u64, Value)> {
        self.failure.take()
    }

    pub(crate) fn settlement_failed(&mut self, generation: u64) {
        if generation == self.generation {
            self.waiting = false;
            self.terminal = true;
        }
    }

    pub(crate) fn confirm_failure(
        &self,
        generation: u64,
        event: &Value,
        session: &Value,
        settings: &Value,
        focused: bool,
        effect: impl FnMut(Effect) -> bool,
    ) {
        if generation == self.generation
            && self.terminal
            && session["id"].as_str() == Some(&self.session)
            && !session["parentID"].is_string()
            && external_allowed(settings, self.masters.as_deref(), &self.session, "failure")
            && !self.quieted("failure")
        {
            let status = if event["data"]["error"]["message"] == "Session interrupted" {
                "Session interrupted"
            } else {
                "Session failed"
            };
            deliver(settings, session, focused, "error", status, effect);
        }
    }

    pub(crate) fn finish(
        &mut self,
        generation: u64,
        completed: bool,
        snapshot: &Value,
        settings: &Value,
        focused: bool,
        effect: impl FnMut(Effect) -> bool,
    ) {
        if generation != self.generation || self.terminal {
            return;
        }
        if snapshot["session"]["id"].as_str() != Some(&self.session)
            || snapshot["session"]["parentID"].is_string()
            || !snapshot["initial"].is_object()
            || !snapshot["final"].is_object()
        {
            self.settlement_failed(generation);
            return;
        }
        let initial = snapshot["initial"]["goal"]["status"].as_str();
        let goal = snapshot["final"]["goal"]["status"].as_str();
        if goal == Some("active") {
            return;
        }
        self.settlement_failed(generation);
        if initial != Some("active") && !completed {
            return;
        }
        if snapshot["subagents"]["summary"]["active"].as_u64() != Some(0)
            || snapshot["shells"].as_array().is_none_or(|shells| {
                shells.iter().any(|shell| {
                    shell["status"] == "running" && shell["metadata"]["sessionID"] == self.session
                })
            })
        {
            return;
        }
        let (sound, message) = if initial == Some("active") {
            match goal {
                Some("completed") => ("done", "Session done"),
                Some("stopped") => ("error", "Goal stopped"),
                Some("exhausted") => ("error", "Goal exhausted"),
                _ => ("error", "Goal state missing"),
            }
        } else {
            ("done", "Session done")
        };
        let kind = if sound == "error" {
            "failure"
        } else {
            "completion"
        };
        if self.quieted(kind)
            || !external_allowed(settings, self.masters.as_deref(), &self.session, kind)
        {
            return;
        }
        deliver(
            settings,
            &snapshot["session"],
            focused,
            sound,
            message,
            effect,
        );
    }

    pub(crate) fn checks(&mut self) -> Vec<(String, String, Value, u64)> {
        std::mem::take(&mut self.checks)
    }

    pub(crate) fn available(&mut self) {
        self.availability += 1;
        for ((category, id), request) in &mut self.requests {
            if !request.checking && !request.notified {
                request.checking = true;
                request.available_at = self.availability;
                self.checks.push((
                    category.clone(),
                    id.clone(),
                    request.event.clone(),
                    request.serial,
                ));
            }
        }
    }

    pub(crate) fn check_failed(&mut self, category: &str, id: &str, serial: u64) {
        if let Some(request) = self.requests.get_mut(&(category.to_owned(), id.to_owned()))
            && request.serial == serial
        {
            request.checking = false;
            if request.available_at != self.availability {
                request.checking = true;
                request.available_at = self.availability;
                self.checks.push((
                    category.to_owned(),
                    id.to_owned(),
                    request.event.clone(),
                    serial,
                ));
            }
        }
    }

    pub(crate) fn confirm(
        &mut self,
        session: &str,
        check: (&str, &str, u64),
        pending: Option<&Value>,
        settings: &Value,
        focused: bool,
        mut effect: impl FnMut(Effect) -> bool,
    ) {
        let (category, id, serial) = check;
        let key = (category.to_owned(), id.to_owned());
        if self.session != session
            || self
                .requests
                .get(&key)
                .is_none_or(|request| request.serial != serial)
        {
            return;
        }
        if let Some(owner) = pending {
            let request = self.requests.get_mut(&key).expect("request exists");
            request.checking = false;
            let global = request.event["data"]["form"]["sessionID"] == "global";
            if !global && owner["id"] != session {
                return;
            }
            if !alert_enabled(settings, "question") {
                if request.available_at != self.availability {
                    request.checking = true;
                    request.available_at = self.availability;
                    self.checks.push((
                        category.to_owned(),
                        id.to_owned(),
                        request.event.clone(),
                        serial,
                    ));
                }
                return;
            }
            let (sound, message) = match category {
                "question" => ("question", "Question needs input"),
                "form" => ("question", "Input needs response"),
                "guardrail" => ("permission", "Guardrail approval needed"),
                _ => ("permission", "Permission needs input"),
            };
            let child = !global && owner["parentID"].is_string();
            request.notified = !child
                && settings["notifications"] != false
                && !focused
                && effect(notification(
                    settings,
                    if global { &Value::Null } else { owner },
                    message,
                ));
            if settings["sound"] != false && !request.sound_delivered {
                request.sound_delivered = effect(cue(settings, sound));
            }
            if child {
                request.notified = request.sound_delivered;
            }
            if !request.notified && request.available_at != self.availability {
                request.checking = true;
                request.available_at = self.availability;
                self.checks.push((
                    category.to_owned(),
                    id.to_owned(),
                    request.event.clone(),
                    serial,
                ));
            }
        } else {
            self.requests.remove(&key);
        }
    }
}

fn alert_enabled(settings: &Value, sound: &str) -> bool {
    let key = match sound {
        "error" => "task_failed",
        "done" | "subagent_done" => "task_complete",
        _ => "needs_input",
    };
    settings["enabled"] != false && settings[key] != false
}

fn notification(settings: &Value, owner: &Value, status: &str) -> Effect {
    if settings["show_session_title"] == true
        && owner["time"]["removed"].is_null()
        && let Some(title) = owner["title"].as_str()
        && !title.trim().is_empty()
        && !crate::terminal_text::needs_escape(title)
    {
        return Effect::Notify(format!("{} · {status}", title.trim()));
    }
    Effect::Notify(status.into())
}

fn cue(settings: &Value, sound: &'static str) -> Effect {
    use ycoding_client::voice_device::{Cue, CueKind};
    let volume = settings["volume"].as_f64().unwrap_or(0.4).clamp(0.0, 1.0);
    let selected = match settings["cue"].as_str() {
        Some("glass") => Cue::Glass,
        Some("felt") => Cue::Felt,
        _ => return Effect::Sound(sound, volume),
    };
    let kind = match sound {
        "done" | "subagent_done" => CueKind::Done,
        "error" => CueKind::Pause,
        _ => CueKind::Listen,
    };
    Effect::Cue(selected, kind, volume)
}

fn deliver(
    settings: &Value,
    owner: &Value,
    focused: bool,
    sound: &'static str,
    message: &str,
    mut effect: impl FnMut(Effect) -> bool,
) {
    if !alert_enabled(settings, sound) {
        return;
    }
    if settings["notifications"] != false && !focused {
        effect(notification(settings, owner, message));
    }
    if settings["sound"] != false {
        effect(cue(settings, sound));
    }
}

pub(crate) fn dispatch(
    settings: &Value,
    event: &Value,
    focused: bool,
    mut effect: impl FnMut(Effect) -> bool,
) {
    if event["type"] == "provider.quota.pace" {
        if settings["enabled"] != false
            && settings["notifications"] != false
            && !focused
            && let Some(body) = event["data"]["body"].as_str()
        {
            effect(Effect::Notify(body.to_owned()));
        }
        if settings["enabled"] != false && settings["sound"] != false {
            effect(cue(settings, "default"));
        }
        return;
    }
    if settings["enabled"] == false || settings["sound"] == false {
        effect(Effect::Stop);
    }
    if settings["enabled"] == false {
        return;
    }
    let (sound, message) = match event["type"].as_str() {
        Some("form.created") => ("question", "Input needs response"),
        Some("question.asked") => ("question", "Question needs input"),
        Some("permission.asked") => ("permission", "Permission needs input"),
        Some("guardrail.asked") => ("permission", "Guardrail approval needed"),
        Some("session.execution.succeeded") => ("done", "Session done"),
        Some("session.execution.failed") => ("error", "Session failed"),
        Some("session.task.updated") if event["data"]["change"]["type"] == "completed" => {
            ("subagent_done", "Subagent done")
        }
        _ => return,
    };
    deliver(settings, &Value::Null, focused, sound, message, effect);
}

#[derive(Default)]
pub(crate) struct Player {
    #[cfg(target_os = "macos")]
    sound: *mut std::ffi::c_void,
    #[cfg(target_os = "linux")]
    linux: crate::audio_linux::Player,
}

impl Player {
    pub(crate) fn meeting_clip(bytes: &[u8]) -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        let mut player = Self::default();
        player.play_wav(bytes, 1.0).then_some(player)
    }

    pub(crate) fn apply(&mut self, effect: Effect) -> bool {
        if cfg!(test) {
            return false;
        }
        match effect {
            Effect::Notify(message) => {
                use std::io::Write;
                let mut output = std::io::stdout();
                write!(output, "\x1b]9;{}\x1b\\", crate::terminal::safe(&message))
                    .and_then(|_| output.flush())
                    .is_ok()
            }
            Effect::Stop => {
                self.stop();
                true
            }
            Effect::Sound(name, volume) => self.play(name, volume),
            Effect::Cue(cue, kind, volume) => {
                if cue == ycoding_client::voice_device::Cue::Off {
                    self.stop();
                    true
                } else {
                    let samples = ycoding_client::voice_device::cue_samples(cue, kind);
                    let bytes = ycoding_client::voice_device::wav(
                        &samples,
                        ycoding_client::voice_device::CUE_RATE,
                    );
                    self.play_wav(&bytes, volume)
                }
            }
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn play(&mut self, _: &str, _: f64) -> bool {
        false
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn play_wav(&mut self, _: &[u8], _: f64) -> bool {
        false
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn stop(&mut self) {}

    #[cfg(target_os = "linux")]
    fn play(&mut self, name: &str, volume: f64) -> bool {
        let bytes: &'static [u8] = match name {
            "question" => {
                include_bytes!("../assets/audio/bip-bop-03.mp3")
            }
            "permission" => {
                include_bytes!("../assets/audio/staplebops-06.mp3")
            }
            "error" => include_bytes!("../assets/audio/nope-03.mp3"),
            "subagent_done" => {
                include_bytes!("../assets/audio/yup-01.mp3")
            }
            _ => include_bytes!("../assets/audio/bip-bop-01.mp3"),
        };
        self.linux.play(bytes, volume)
    }
    #[cfg(target_os = "linux")]
    fn play_wav(&mut self, bytes: &[u8], volume: f64) -> bool {
        self.linux.play_wav(bytes.to_vec(), volume)
    }
    #[cfg(target_os = "linux")]
    fn stop(&mut self) {
        self.linux.stop();
    }

    #[cfg(target_os = "macos")]
    fn play(&mut self, name: &str, volume: f64) -> bool {
        let bytes: &'static [u8] = match name {
            "question" => {
                include_bytes!("../assets/audio/bip-bop-03.mp3")
            }
            "permission" => {
                include_bytes!("../assets/audio/staplebops-06.mp3")
            }
            "error" => include_bytes!("../assets/audio/nope-03.mp3"),
            "subagent_done" => {
                include_bytes!("../assets/audio/yup-01.mp3")
            }
            _ => include_bytes!("../assets/audio/bip-bop-01.mp3"),
        };
        self.play_wav(bytes, volume)
    }

    #[cfg(target_os = "macos")]
    fn play_wav(&mut self, bytes: &[u8], volume: f64) -> bool {
        use objc::*;
        self.stop();
        unsafe {
            let pool = send_id(class(c"NSAutoreleasePool"), c"new");
            let data = send_data(
                class(c"NSData"),
                c"dataWithBytes:length:",
                bytes.as_ptr().cast(),
                bytes.len(),
            );
            let allocated = send_id(class(c"NSSound"), c"alloc");
            let sound = send_arg(allocated, c"initWithData:", data);
            if sound.is_null() {
                send_void(pool, c"drain");
                return false;
            }
            send_float(sound, c"setVolume:", volume as f32);
            let playing = send_bool(sound, c"play");
            if playing {
                self.sound = sound;
            } else {
                send_void(sound, c"release");
            }
            send_void(pool, c"drain");
            playing
        }
    }

    #[cfg(target_os = "macos")]
    fn stop(&mut self) {
        use objc::*;
        if !self.sound.is_null() {
            unsafe {
                send_void(self.sound, c"stop");
                send_void(self.sound, c"release");
            }
            self.sound = std::ptr::null_mut();
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "macos")]
mod objc {
    use std::{
        ffi::{CStr, c_char, c_void},
        mem::transmute,
    };
    type Id = *mut c_void;
    type Sel = *const c_void;
    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Sel;
        fn objc_msgSend();
    }
    #[cfg(target_arch = "aarch64")]
    type Bool = bool;
    #[cfg(target_arch = "x86_64")]
    type Bool = i8;
    pub(super) unsafe fn class(name: &CStr) -> Id {
        unsafe { objc_getClass(name.as_ptr()) }
    }
    unsafe fn selector(name: &CStr) -> Sel {
        unsafe { sel_registerName(name.as_ptr()) }
    }
    pub(super) unsafe fn send_id(object: Id, name: &CStr) -> Id {
        let f: unsafe extern "C" fn(Id, Sel) -> Id =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(object, selector(name)) }
    }
    pub(super) unsafe fn send_arg(object: Id, name: &CStr, arg: Id) -> Id {
        let f: unsafe extern "C" fn(Id, Sel, Id) -> Id =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(object, selector(name), arg) }
    }
    pub(super) unsafe fn send_data(object: Id, name: &CStr, data: *const c_void, len: usize) -> Id {
        let f: unsafe extern "C" fn(Id, Sel, *const c_void, usize) -> Id =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(object, selector(name), data, len) }
    }
    pub(super) unsafe fn send_float(object: Id, name: &CStr, value: f32) {
        let f: unsafe extern "C" fn(Id, Sel, f32) = unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(object, selector(name), value) }
    }
    pub(super) unsafe fn send_bool(object: Id, name: &CStr) -> bool {
        let f: unsafe extern "C" fn(Id, Sel) -> Bool =
            unsafe { transmute(objc_msgSend as *const ()) };
        let result = unsafe { f(object, selector(name)) };
        #[cfg(target_arch = "aarch64")]
        {
            result
        }
        #[cfg(target_arch = "x86_64")]
        {
            result != 0
        }
    }
    pub(super) unsafe fn send_void(object: Id, name: &CStr) {
        let f: unsafe extern "C" fn(Id, Sel) = unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(object, selector(name)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn per_event_switches_mute_only_the_selected_category_and_never_hide_in_app_requests() {
        for (off, event, enabled) in [
            ("needs_input", "question.asked", false),
            ("needs_input", "permission.asked", false),
            ("needs_input", "guardrail.asked", false),
            ("needs_input", "form.created", false),
            ("needs_input", "session.execution.succeeded", true),
            ("task_complete", "session.execution.succeeded", false),
            ("task_complete", "session.task.updated", false),
            ("task_complete", "session.execution.failed", true),
            ("task_failed", "session.execution.failed", false),
            ("task_failed", "permission.asked", true),
            ("task_failed", "provider.quota.pace", true),
        ] {
            let mut effects = Vec::new();
            dispatch(
                &json!({(off):false}),
                &json!({"type":event,"data":{"body":"Quota","change":{"type":"completed"}}}),
                false,
                |e| {
                    effects.push(e);
                    true
                },
            );
            assert_eq!(
                effects.len(),
                if enabled { 2 } else { 0 },
                "{off}: {event} {effects:?}"
            );
        }
    }

    #[test]
    fn confirmed_input_uses_current_preferences_and_the_matching_title_once() {
        let mut state = State::default();
        let asked = json!({"type":"question.asked","data":{"sessionID":"s1","id":"q"}});
        state.event("s1", &json!({}), &asked, false, |_| true);
        let mut effects = Vec::new();
        confirm(
            &mut state,
            "s1",
            &json!({"needs_input":false}),
            &mut effects,
        );
        assert!(effects.is_empty());
        let settings = json!({"show_session_title":true,"cue":"felt","volume":0.21});
        state.available();
        let owner = json!({"id":"s1","title":"Planning"});
        for _ in 0..2 {
            for (kind, id, _, serial) in state.checks() {
                state.confirm(
                    "s1",
                    (&kind, &id, serial),
                    Some(&owner),
                    &settings,
                    false,
                    |e| {
                        effects.push(e);
                        true
                    },
                );
            }
            state.event("s1", &settings, &asked, false, |_| true);
        }
        assert_eq!(
            effects,
            vec![
                Effect::Notify("Planning · Question needs input".into()),
                Effect::Cue(
                    ycoding_client::voice_device::Cue::Felt,
                    ycoding_client::voice_device::CueKind::Listen,
                    0.21
                )
            ]
        );
    }

    #[test]
    fn notification_content_never_forwards_errors_or_unverified_titles() {
        let event = json!({"type":"session.execution.failed","data":{"sessionID":"s1","error":{"message":"private error"}}});
        for (detail, session, expected) in [
            (
                false,
                json!({"id":"s1","title":"Planning"}),
                Some("Session failed"),
            ),
            (
                true,
                json!({"id":"s1","title":"Planning"}),
                Some("Planning · Session failed"),
            ),
            (true, json!({"id":"s1","title":" "}), Some("Session failed")),
            (
                true,
                json!({"id":"s1","title":"unsafe\u{1b}"}),
                Some("Session failed"),
            ),
            (
                true,
                json!({"id":"s1","title":"Gone","time":{"removed":1}}),
                Some("Session failed"),
            ),
            (true, json!({"id":"s2","title":"Wrong session"}), None),
        ] {
            let settings = json!({"show_session_title":detail,"cue":"glass"});
            let mut state = State::default();
            state.event("s1", &settings, &event, false, |_| true);
            let (generation, failure) = state.failure().unwrap();
            let mut effects = Vec::new();
            state.confirm_failure(generation, &failure, &session, &settings, false, |e| {
                effects.push(e);
                true
            });
            let wanted = expected
                .map(|text| {
                    vec![
                        Effect::Notify(text.into()),
                        Effect::Cue(
                            ycoding_client::voice_device::Cue::Glass,
                            ycoding_client::voice_device::CueKind::Pause,
                            0.4,
                        ),
                    ]
                })
                .unwrap_or_default();
            assert_eq!(effects, wanted);
            state.confirm_failure(
                generation,
                &failure,
                &session,
                &json!({"task_failed":false}),
                false,
                |_| panic!("muted failure alerted"),
            );
        }
    }

    #[test]
    fn completed_work_and_stopped_goals_respect_separate_choices_after_settlement() {
        for (goal, settings, message) in [
            ("completed", json!({"task_complete":false}), None),
            ("stopped", json!({"task_failed":false}), None),
            (
                "completed",
                json!({"task_failed":false,"show_session_title":true,"cue":"glass"}),
                Some("Plan · Session done"),
            ),
            (
                "stopped",
                json!({"task_complete":false,"cue":"felt"}),
                Some("Goal stopped"),
            ),
        ] {
            let mut state = State::default();
            state.event(
                "s1",
                &settings,
                &json!({"type":"session.execution.succeeded","data":{"sessionID":"s1"}}),
                false,
                |_| true,
            );
            let (generation, completed) = state.settlement().unwrap();
            let snapshot = json!({"session":{"id":"s1","title":"Plan"},"initial":{"goal":{"status":"active"}},"final":{"goal":{"status":goal}},"subagents":{"summary":{"active":0}},"shells":[]});
            let mut effects = Vec::new();
            for _ in 0..2 {
                state.finish(generation, completed, &snapshot, &settings, false, |e| {
                    effects.push(e);
                    true
                });
            }
            let expected = message
                .map(|text| {
                    use ycoding_client::voice_device::{Cue, CueKind};
                    let (cue, kind) = if goal == "completed" {
                        (Cue::Glass, CueKind::Done)
                    } else {
                        (Cue::Felt, CueKind::Pause)
                    };
                    vec![Effect::Notify(text.into()), Effect::Cue(cue, kind, 0.4)]
                })
                .unwrap_or_default();
            assert_eq!(effects, expected);
        }
    }

    #[test]
    fn sessions_keep_independent_request_episodes() {
        let mut state = Sessions::default();
        let settings = json!({"enabled":true,"notifications":true,"sound":true});
        for session in ["one", "two"] {
            state.event(
                &settings,
                &json!({"type":"question.asked","data":{"sessionID":session,"id":"q"}}),
                false,
                |_| true,
            );
        }
        assert_eq!(
            state
                .states
                .values_mut()
                .map(|state| state.checks().len())
                .sum::<usize>(),
            2
        );
    }

    #[test]
    fn global_forms_in_different_locations_remain_independent() {
        let mut sessions = Sessions::default();
        let settings = json!({"enabled":true});
        for directory in ["/one", "/two"] {
            sessions.event(&settings,&json!({"type":"form.created","location":{"directory":directory},"data":{"form":{"id":"q","sessionID":"global"}}}),false,|_|true);
        }
        assert_eq!(
            sessions
                .states
                .values_mut()
                .map(|state| state.checks().len())
                .sum::<usize>(),
            2
        );
    }

    #[test]
    fn quota_alert_uses_body_and_default_sound() {
        let mut effects = Vec::new();
        dispatch(
            &json!({"enabled":true,"notifications":true,"sound":true}),
            &json!({"type":"provider.quota.pace","id":"a","data":{"title":"Quota","body":"Wait"}}),
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        assert_eq!(
            effects,
            vec![Effect::Notify("Wait".into()), Effect::Sound("default", 0.4)]
        );
    }

    #[test]
    fn coordination_category_blocks_request_effects() {
        let settings = json!({"enabled":true,"notifications":true,"sound":true,"coordination":{"scope":"all","categories":["failure"]}});
        let mut state = State::default();
        let mut effects = Vec::new();
        state.event(
            "s1",
            &settings,
            &json!({"type":"question.asked","data":{"sessionID":"s1","id":"q"}}),
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        confirm(&mut state, "s1", &settings, &mut effects);
        assert!(effects.is_empty());
    }

    #[test]
    fn coordination_scope_requires_selected_project_master() {
        let filter = json!({"coordination":{"scope":"selected","sessionIDs":["one"],"categories":["question"]}});
        let masters = vec!["one".to_owned(), "two".to_owned()];
        assert!(external_allowed(&filter, Some(&masters), "one", "question"));
        assert!(!external_allowed(
            &filter,
            Some(&masters),
            "two",
            "question"
        ));
        assert!(!external_allowed(&filter, None, "one", "question"));
        assert!(external_allowed(&filter, None, "global", "question"));
        assert!(!external_allowed(&filter, Some(&masters), "one", "failure"));
    }

    #[test]
    fn quota_retries_on_blur_and_deduplicates() {
        let mut state = Sessions::default();
        let settings = json!({"enabled":true,"notifications":true});
        let event =
            json!({"type":"provider.quota.pace","id":"q","data":{"title":"Quota","body":"Wait"}});
        let mut effects = Vec::new();
        assert!(state.event(&settings, &event, true, |_| true));
        state.deliver_quotas(&settings, true, |effect| {
            effects.push(effect);
            true
        });
        assert_eq!(effects, vec![Effect::Sound("default", 0.4)]);
        state.available();
        state.deliver_quotas(&settings, false, |effect| {
            effects.push(effect);
            true
        });
        assert!(!state.event(&settings, &event, false, |_| true));
        state.deliver_quotas(&settings, false, |effect| {
            effects.push(effect);
            true
        });
        assert_eq!(
            effects,
            vec![
                Effect::Sound("default", 0.4),
                Effect::Notify("Wait".into()),
                Effect::Sound("default", 0.4)
            ]
        );
    }

    fn confirm(state: &mut State, session: &str, settings: &Value, effects: &mut Vec<Effect>) {
        for (category, id, _, serial) in state.checks() {
            state.confirm(
                session,
                (&category, &id, serial),
                Some(&json!({"id":session})),
                settings,
                false,
                |effect| {
                    effects.push(effect);
                    true
                },
            );
        }
    }

    #[test]
    fn duplicate_request_is_one_episode() {
        let settings = json!({"enabled":true,"notifications":true,"sound":true,"volume":0.25});
        let event = json!({"type":"question.asked","data":{"id":"q1","sessionID":"s1"}});
        let mut effects = Vec::new();
        let mut state = State::default();
        for _ in 0..2 {
            state.event("s1", &settings, &event, false, |effect| {
                effects.push(effect);
                true
            });
        }
        confirm(&mut state, "s1", &settings, &mut effects);
        assert_eq!(
            effects,
            vec![
                Effect::Notify("Question needs input".into()),
                Effect::Sound("question", 0.25)
            ]
        );
    }

    #[test]
    fn episodes_scope_close_reset_and_completion() {
        let settings = json!({"enabled":true,"notifications":false,"sound":true,"volume":0.2});
        let mut state = State::default();
        let mut effects = Vec::new();
        let mut send = |state: &mut State, session: &str, event: Value| {
            state.event(session, &settings, &event, false, |effect| {
                effects.push(effect);
                true
            });
            confirm(state, session, &settings, &mut effects);
            if let Some((generation, completed)) = state.settlement() {
                state.finish(generation, completed, &json!({"session":{"id":session},"initial":{},"final":{},"subagents":{"summary":{"active":0}},"shells":[]}), &settings, false, |effect| {effects.push(effect);true});
            }
        };
        send(
            &mut state,
            "s1",
            json!({"type":"question.asked","data":{"id":"q","sessionID":"s2"}}),
        );
        send(
            &mut state,
            "s1",
            json!({"type":"question.asked","data":{"id":"q","sessionID":"s1"}}),
        );
        send(
            &mut state,
            "s1",
            json!({"type":"question.replied","data":{"requestID":"q","sessionID":"s1"}}),
        );
        send(
            &mut state,
            "s1",
            json!({"type":"question.asked","data":{"id":"q","sessionID":"s1"}}),
        );
        send(
            &mut state,
            "s2",
            json!({"type":"question.asked","data":{"id":"q","sessionID":"s2"}}),
        );
        send(
            &mut state,
            "s2",
            json!({"type":"session.execution.started","data":{"sessionID":"s2"}}),
        );
        send(
            &mut state,
            "s2",
            json!({"type":"session.execution.succeeded","data":{"sessionID":"s2"}}),
        );
        send(
            &mut state,
            "s2",
            json!({"type":"session.execution.started","data":{"sessionID":"s2"}}),
        );
        send(
            &mut state,
            "s2",
            json!({"type":"session.tool.input.started","data":{"sessionID":"s2","name":"task_complete","callID":"call"}}),
        );
        send(
            &mut state,
            "s2",
            json!({"type":"session.tool.success","data":{"sessionID":"s2","callID":"call"}}),
        );
        send(
            &mut state,
            "s2",
            json!({"type":"session.execution.succeeded","data":{"sessionID":"s2"}}),
        );
        assert_eq!(
            effects,
            vec![
                Effect::Sound("question", 0.2),
                Effect::Sound("question", 0.2),
                Effect::Sound("question", 0.2),
                Effect::Sound("done", 0.2)
            ]
        );
    }

    #[test]
    fn failure_after_request_is_not_a_completion() {
        let mut state = State::default();
        let settings = json!({"enabled":true,"notifications":true,"sound":true,"volume":0.3});
        let mut effects = Vec::new();
        for event in [
            json!({"type":"question.asked","data":{"sessionID":"s1","id":"q1"}}),
            json!({"type":"session.execution.failed","data":{"sessionID":"s1","error":{"message":"failed"}}}),
            json!({"type":"session.execution.failed","data":{"sessionID":"s1","error":{"message":"failed"}}}),
        ] {
            state.event("s1", &settings, &event, false, |effect| {
                effects.push(effect);
                true
            });
            confirm(&mut state, "s1", &settings, &mut effects);
            if let Some((generation, failure)) = state.failure() {
                state.confirm_failure(
                    generation,
                    &failure,
                    &json!({"id":"s1"}),
                    &settings,
                    false,
                    |effect| {
                        effects.push(effect);
                        true
                    },
                );
            }
        }
        assert_eq!(
            effects,
            vec![
                Effect::Notify("Question needs input".into()),
                Effect::Sound("question", 0.3),
                Effect::Notify("Session failed".into()),
                Effect::Sound("error", 0.3)
            ]
        );
    }

    #[test]
    fn failure_waits_for_session_lookup() {
        let settings = json!({"enabled":true,"sound":true});
        let mut state = State::default();
        let mut effects = Vec::new();
        let event = json!({"type":"session.execution.failed","data":{"sessionID":"s1","error":{"message":"failed"}}});
        state.event("s1", &settings, &event, false, |effect| {
            effects.push(effect);
            true
        });
        assert!(effects.is_empty());
    }

    #[test]
    fn disabled_attention_does_not_consume_request() {
        let event = json!({"type":"question.asked","data":{"sessionID":"s1","id":"q"}});
        let mut state = State::default();
        let mut effects = Vec::new();
        state.event("s1", &json!({"enabled":false}), &event, false, |effect| {
            effects.push(effect);
            true
        });
        effects.clear();
        state.event(
            "s1",
            &json!({"enabled":true,"notifications":true,"sound":true}),
            &event,
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        confirm(
            &mut state,
            "s1",
            &json!({"enabled":true,"notifications":true,"sound":true}),
            &mut effects,
        );
        assert_eq!(
            effects,
            vec![
                Effect::Notify("Question needs input".into()),
                Effect::Sound("question", 0.4)
            ]
        );
    }

    #[test]
    fn disabled_request_recovers_when_attention_becomes_available() {
        let mut state = State::default();
        let mut effects = Vec::new();
        let disabled = json!({"enabled":false});
        state.event(
            "s1",
            &disabled,
            &json!({"type":"question.asked","data":{"sessionID":"s1","id":"q"}}),
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        confirm(&mut state, "s1", &disabled, &mut effects);
        effects.clear();
        state.available();
        confirm(
            &mut state,
            "s1",
            &json!({"enabled":true,"notifications":true,"sound":true}),
            &mut effects,
        );
        assert_eq!(
            effects,
            vec![
                Effect::Notify("Question needs input".into()),
                Effect::Sound("question", 0.4)
            ]
        );
    }

    #[test]
    fn availability_during_failed_check_reschedules_request() {
        let mut state = State::default();
        let settings = json!({"enabled":true,"notifications":true,"sound":true});
        state.event(
            "s1",
            &settings,
            &json!({"type":"question.asked","data":{"sessionID":"s1","id":"q"}}),
            false,
            |_| true,
        );
        let check = state.checks().pop().unwrap();
        state.available();
        state.check_failed(&check.0, &check.1, check.3);
        let mut effects = Vec::new();
        confirm(&mut state, "s1", &settings, &mut effects);
        assert_eq!(
            effects,
            vec![
                Effect::Notify("Question needs input".into()),
                Effect::Sound("question", 0.4)
            ]
        );
    }

    #[test]
    fn reconnect_reschedules_unfinished_checks() {
        let mut sessions = Sessions::default();
        let settings = json!({"enabled":true});
        sessions.event(
            &settings,
            &json!({"type":"question.asked","data":{"sessionID":"one","id":"q"}}),
            false,
            |_| true,
        );
        assert_eq!(sessions.states.get_mut("one").unwrap().checks().len(), 1);
        sessions.reconnect();
        assert_eq!(sessions.states.get_mut("one").unwrap().checks().len(), 1);
    }

    #[test]
    fn request_closed_before_confirmation_is_silent() {
        let settings = json!({"enabled":true,"notifications":true,"sound":true});
        let mut state = State::default();
        let mut effects = Vec::new();
        for event in [
            json!({"type":"question.asked","data":{"sessionID":"s1","id":"q"}}),
            json!({"type":"question.replied","data":{"sessionID":"s1","requestID":"q"}}),
        ] {
            state.event("s1", &settings, &event, false, |effect| {
                effects.push(effect);
                true
            });
        }
        confirm(&mut state, "s1", &settings, &mut effects);
        assert!(effects.is_empty());
    }

    #[test]
    fn stale_request_confirmation_does_not_alert_reopened_episode() {
        let settings = json!({"enabled":true,"sound":true,"notifications":false});
        let mut state = State::default();
        let mut effects = Vec::new();
        let asked = json!({"type":"question.asked","data":{"sessionID":"s1","id":"q"}});
        let replied = json!({"type":"question.replied","data":{"sessionID":"s1","requestID":"q"}});
        state.event("s1", &settings, &asked, false, |effect| {
            effects.push(effect);
            true
        });
        let old = state.checks().pop().unwrap();
        state.event("s1", &settings, &replied, false, |effect| {
            effects.push(effect);
            true
        });
        state.event("s1", &settings, &asked, false, |effect| {
            effects.push(effect);
            true
        });
        state.confirm(
            "s1",
            (&old.0, &old.1, old.3),
            Some(&json!({"id":"s1"})),
            &settings,
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn focused_request_recovers_notification_without_replaying_sound() {
        let settings = json!({"enabled":true,"notifications":true,"sound":true});
        let event = json!({"type":"question.asked","data":{"sessionID":"s1","id":"q"}});
        let mut state = State::default();
        let mut effects = Vec::new();
        state.event("s1", &settings, &event, true, |effect| {
            effects.push(effect);
            true
        });
        let check = state.checks().pop().unwrap();
        state.confirm(
            "s1",
            (&check.0, &check.1, check.3),
            Some(&json!({"id":"s1"})),
            &settings,
            true,
            |effect| {
                effects.push(effect);
                true
            },
        );
        state.event("s1", &settings, &event, false, |effect| {
            effects.push(effect);
            true
        });
        let check = state.checks().pop().unwrap();
        state.confirm(
            "s1",
            (&check.0, &check.1, check.3),
            Some(&json!({"id":"s1"})),
            &settings,
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        assert_eq!(
            effects,
            vec![
                Effect::Sound("question", 0.4),
                Effect::Notify("Question needs input".into())
            ]
        );
    }

    #[test]
    fn child_request_plays_sound_without_notification() {
        let settings = json!({"enabled":true,"notifications":true,"sound":true});
        let mut state = State::default();
        let mut effects = Vec::new();
        let event = json!({"type":"question.asked","data":{"sessionID":"s1","id":"q"}});
        state.event("s1", &settings, &event, false, |effect| {
            effects.push(effect);
            true
        });
        let (kind, id, _, serial) = state.checks().pop().unwrap();
        state.confirm(
            "s1",
            (&kind, &id, serial),
            Some(&json!({"id":"s1","parentID":"root"})),
            &settings,
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        assert_eq!(effects, vec![Effect::Sound("question", 0.4)]);
    }

    #[test]
    fn completion_waits_for_session_settlement() {
        let settings = json!({"enabled":true,"notifications":false,"sound":true});
        let mut state = State::default();
        let mut effects = Vec::new();
        for event in [
            json!({"type":"session.execution.started","data":{"sessionID":"s1"}}),
            json!({"type":"session.tool.input.started","data":{"sessionID":"s1","name":"task_complete","callID":"c"}}),
            json!({"type":"session.tool.success","data":{"sessionID":"s1","callID":"c"}}),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"s1"}}),
        ] {
            state.event("s1", &settings, &event, false, |effect| {
                effects.push(effect);
                true
            });
        }
        assert!(effects.is_empty());
    }

    #[test]
    fn repeated_start_keeps_initial_goal_snapshot() {
        let mut state = State::default();
        let settings = json!({"enabled":true});
        let start = json!({"type":"session.execution.started","data":{"sessionID":"s1"}});
        let success = json!({"type":"session.execution.succeeded","data":{"sessionID":"s1"}});
        state.event("s1", &settings, &start, false, |_| true);
        let initial = state.initial_checks().pop().unwrap();
        state.event("s1", &settings, &success, false, |_| true);
        let stale = state.settlement().unwrap().0;
        state.event("s1", &settings, &start, false, |_| true);
        assert!(state.initial_checks().is_empty());
        assert_eq!(state.initial_generation(), initial);
        let mut effects = Vec::new();
        state.finish(stale,true,&json!({"session":{"id":"s1"},"initial":{},"final":{},"subagents":{"summary":{"active":0}},"shells":[]}),&settings,false,|effect|{effects.push(effect);true});
        assert!(effects.is_empty());
    }

    #[test]
    fn global_form_only_alerts_for_current_location() {
        let settings = json!({"enabled":true,"notifications":false,"sound":true});
        let mut state = State::default();
        state.set_location(json!({"directory":"/project","workspaceID":"w1"}));
        let mut effects = Vec::new();
        for location in [
            json!({"directory":"/other","workspaceID":"w1"}),
            json!({"directory":"/project","workspaceID":"w1"}),
        ] {
            let event = json!({"type":"form.created","location":location,"data":{"form":{"sessionID":"global","id":"form1"}}});
            state.event("s1", &settings, &event, false, |effect| {
                effects.push(effect);
                true
            });
        }
        confirm(&mut state, "s1", &settings, &mut effects);
        assert_eq!(effects, vec![Effect::Sound("question", 0.4)]);
    }

    #[test]
    fn settlement_respects_goal_children_and_shells() {
        let settings = json!({"enabled":true,"notifications":false,"sound":true,"volume":0.4});
        for (initial, final_goal, active, running, expected) in [
            ("active", "completed", 0, false, Some("done")),
            ("active", "stopped", 0, false, Some("error")),
            ("active", "exhausted", 0, false, Some("error")),
            ("active", "active", 0, false, None),
            ("active", "completed", 1, false, None),
            ("active", "completed", 0, true, None),
        ] {
            let mut state = State::default();
            let mut effects = Vec::new();
            for event in [
                json!({"type":"session.execution.started","data":{"sessionID":"s1"}}),
                json!({"type":"session.execution.succeeded","data":{"sessionID":"s1"}}),
            ] {
                state.event("s1", &settings, &event, false, |effect| {
                    effects.push(effect);
                    true
                });
            }
            let (generation, completed) = state.settlement().unwrap();
            let snapshot = json!({"session":{"id":"s1"},"initial":{"goal":{"status":initial}},"final":{"goal":{"status":final_goal}},"subagents":{"summary":{"active":active}},"shells":if running {vec![json!({"status":"running","metadata":{"sessionID":"s1"}})]} else {vec![]}});
            state.finish(
                generation,
                completed,
                &snapshot,
                &settings,
                false,
                |effect| {
                    effects.push(effect);
                    true
                },
            );
            assert_eq!(
                effects,
                expected
                    .into_iter()
                    .map(|name| Effect::Sound(name, 0.4))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn settlement_rejects_missing_or_child_session() {
        let settings = json!({"enabled":true,"notifications":false,"sound":true});
        for session in [json!(null), json!({"id":"s1","parentID":"parent"})] {
            let mut state = State::default();
            let mut effects = Vec::new();
            state.event(
                "s1",
                &settings,
                &json!({"type":"session.execution.started","data":{"sessionID":"s1"}}),
                false,
                |effect| {
                    effects.push(effect);
                    true
                },
            );
            state.event(
                "s1",
                &settings,
                &json!({"type":"session.execution.succeeded","data":{"sessionID":"s1"}}),
                false,
                |effect| {
                    effects.push(effect);
                    true
                },
            );
            let (generation, _) = state.settlement().unwrap();
            state.finish(generation,true,&json!({"session":session,"initial":{},"final":{},"subagents":{"summary":{"active":0}},"shells":[]}),&settings,false,|effect|{effects.push(effect);true});
            assert!(effects.is_empty());
        }
    }

    #[test]
    fn request_completion_failure_and_disable_emit_configured_effects() {
        let settings = json!({"enabled":true,"notifications":true,"sound":true,"volume":0.25});
        let mut effects = Vec::new();
        for kind in [
            "question.asked",
            "session.execution.succeeded",
            "session.execution.failed",
        ] {
            dispatch(
                &settings,
                &json!({"type":kind,"data":{"error":{"message":"failed"}}}),
                false,
                |effect| {
                    effects.push(effect);
                    true
                },
            );
        }
        assert_eq!(effects.len(), 6);
        assert!(effects.contains(&Effect::Sound("question", 0.25)));
        assert!(effects.contains(&Effect::Sound("done", 0.25)));
        assert!(effects.contains(&Effect::Sound("error", 0.25)));
        effects.clear();
        dispatch(
            &json!({"enabled":true,"sound":false}),
            &json!({"type":"question.asked"}),
            true,
            |effect| {
                effects.push(effect);
                true
            },
        );
        assert_eq!(effects, vec![Effect::Stop]);
        effects.clear();
        dispatch(
            &settings,
            &json!({"type":"session.task.updated","data":{"change":{"type":"completed"}}}),
            true,
            |effect| {
                effects.push(effect);
                false
            },
        );
        assert_eq!(effects, vec![Effect::Sound("subagent_done", 0.25)]);
    }

    #[test]
    fn a_run_that_leaves_work_unfinished_announces_nothing() {
        let settings = json!({"enabled":true,"notifications":true,"sound":true,"volume":0.4});
        let snapshot = json!({
            "session": {"id": "ses_bg"},
            "initial": {"goal": {"status": "inactive"}},
            "final": {"goal": {"status": "inactive"}},
            "subagents": {"summary": {"active": 2}},
            "shells": []
        });
        let mut sessions = Sessions::default();
        let mut effects = Vec::new();
        for kind in ["session.execution.started", "session.execution.succeeded"] {
            sessions.event(
                &settings,
                &json!({"type":kind,"data":{"sessionID":"ses_bg"}}),
                false,
                |effect| {
                    effects.push(effect);
                    true
                },
            );
        }
        let state = sessions.states.get_mut("ses_bg").unwrap();
        let (generation, completed) = state.settlement().expect("settlement queued");
        state.finish(
            generation,
            completed,
            &snapshot,
            &settings,
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::Notify(_) | Effect::Sound(..))),
            "{effects:?}"
        );
    }

    #[test]
    fn index_task_completed_flag_and_work_completed_drive_completion_without_tool_events() {
        let settings = json!({"enabled":true,"notifications":true,"sound":true,"volume":0.4});
        let snapshot = json!({
            "session": {"id": "ses_bg"},
            "initial": {"goal": {"status": "inactive"}},
            "final": {"goal": {"status": "inactive"}},
            "subagents": {"summary": {"active": 0}},
            "shells": []
        });

        let mut sessions = Sessions::default();
        let mut effects = Vec::new();
        sessions.event(
            &settings,
            &json!({"type":"session.execution.started","data":{"sessionID":"ses_bg"}}),
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        sessions.event(
            &settings,
            &json!({"type":"session.execution.succeeded","data":{"sessionID":"ses_bg","taskCompleted":true}}),
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        let state = sessions.states.get_mut("ses_bg").unwrap();
        let (generation, completed) = state.settlement().expect("settlement queued");
        assert!(completed);
        state.finish(
            generation,
            completed,
            &snapshot,
            &settings,
            false,
            |effect| {
                effects.push(effect);
                true
            },
        );
        assert!(effects.contains(&Effect::Notify("Session done".into())));
        assert!(effects.contains(&Effect::Sound("done", 0.4)));

        let mut work_sessions = Sessions::default();
        let mut work_effects = Vec::new();
        work_sessions.event(
            &settings,
            &json!({"type":"session.execution.started","data":{"sessionID":"ses_bg"}}),
            false,
            |_| true,
        );
        work_sessions.event(
            &settings,
            &json!({"type":"session.work.completed","data":{"sessionID":"ses_bg"}}),
            false,
            |_| true,
        );
        work_sessions.event(
            &settings,
            &json!({"type":"session.execution.succeeded","data":{"sessionID":"ses_bg"}}),
            false,
            |_| true,
        );
        let state = work_sessions.states.get_mut("ses_bg").unwrap();
        let (generation, completed) = state.settlement().expect("work settlement queued");
        assert!(completed);
        state.finish(
            generation,
            completed,
            &snapshot,
            &settings,
            false,
            |effect| {
                work_effects.push(effect);
                true
            },
        );
        assert!(work_effects.contains(&Effect::Notify("Session done".into())));
    }
}
