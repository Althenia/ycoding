use crate::{
    session_tools::Session,
    ui::{Page, Read, State},
    workspace::{Workspace, WorkspaceError, field, session_params, session_scope},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    net::{Ipv4Addr, Ipv6Addr},
    sync::Arc,
    time::Duration,
};
use url::{Host, Url};
pub use ycoding_schema::interaction::{
    Cleanup, Generation, MimeType, OwnedMode, PauseReason, Platform, Request, Status, StopReason,
};
use ycoding_schema::interaction::{Detail, Frame, Preview};
use ycoding_schema::{DomainDecode, parse_json};

pub(crate) const STEER_UNSENT: &str = "The correction was not sent. Check the reported status.";
pub(crate) const AUDIO_UNAVAILABLE: &str =
    "Live control is no longer available. Reopen the control.";
pub(crate) const AUDIO_PREPARING: &str = "Checking microphone settings…";
const SPEECH_UNAVAILABLE: &str =
    "Could not read the Mac speech settings. Try the microphone again.";
const STEER_UNCONFIRMED: &str =
    "The correction was not confirmed. Sending it again reuses the same request.";

#[derive(Clone, PartialEq)]
pub(crate) struct Correction {
    pub session: Session,
    pub generation: Generation,
    text: String,
    spoken: bool,
    request_id: String,
}

fn pill_claims() -> Option<std::path::PathBuf> {
    if cfg!(test) {
        return Some(
            std::env::temp_dir().join(format!("ycoding-pill-claims-{}", std::process::id())),
        );
    }
    ycoding_client::interaction::pill_claims()
}

fn pill_client() -> String {
    format!("desktop:{}", std::process::id())
}

fn claim_pill(session_id: &str) -> bool {
    pill_claims().is_some_and(|claims| {
        ycoding_client::interaction::claim_pill(&claims, session_id, &pill_client()).is_ok()
    })
}

async fn claim_opener(session: String) -> Result<(), &'static str> {
    crate::runtime::spawn_blocking(move || claim_pill(&session))
        .await
        .unwrap_or(false)
        .then_some(())
        .ok_or("Could not reserve the native control. Reopen Live control on this Mac.")
}

#[cfg(any(test, target_os = "macos"))]
pub(crate) fn takes_pill_actions(session_id: &str) -> bool {
    pill_claims()
        .and_then(|claims| ycoding_client::interaction::pill_claim(&claims, session_id))
        .is_none_or(|client| client == pill_client())
}

#[cfg(target_os = "macos")]
pub(crate) fn claim_microphone(
    session: &str,
    generation: &Generation,
) -> Result<Option<ycoding_client::interaction::PillVoiceClaim>, &'static str> {
    let claims = pill_claims().ok_or("Live control could not find the local voice owner.")?;
    let generation = generation
        .0
        .as_str()
        .ok_or("Reopen Live control on this Mac.")?;
    ycoding_client::interaction::claim_pill_voice(&claims, session, generation, &pill_client())
        .map_err(|_| "Could not reserve the microphone. Reopen Live control on this Mac.")
}

#[cfg(test)]
mod pill_tests {
    use super::*;

    #[test]
    fn a_client_stops_taking_pill_buttons_once_another_one_opens_the_pill() {
        let claims = pill_claims().unwrap();
        claim_pill("ses_pill");
        assert!(takes_pill_actions("ses_pill"));
        ycoding_client::interaction::claim_pill(&claims, "ses_pill", "tui:1").unwrap();
        assert!(!takes_pill_actions("ses_pill"));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub revision: u64,
    pub session: Session,
}

impl Owner {
    pub(crate) fn current(state: &State) -> Option<Self> {
        if state.page != Page::Chat {
            return None;
        }
        let row = state.chat.session.as_ref()?;
        let session = state.chat.tool_session.as_ref()?;
        (!row.archived && !session.standalone && row.id == session.id).then_some(Self {
            revision: state.connection.revision()?,
            session: session.clone(),
        })
    }

    pub(crate) fn local(&self, workspace: &Workspace) -> bool {
        workspace
            .lease(Some(self.revision), false)
            .ok()
            .is_some_and(|lease| {
                lease.client.origin().is_some_and(|url| match url.host() {
                    Some(Host::Domain("localhost")) => true,
                    Some(Host::Ipv4(ip)) => ip == Ipv4Addr::LOCALHOST,
                    Some(Host::Ipv6(ip)) => ip == Ipv6Addr::LOCALHOST,
                    _ => false,
                })
            })
    }

    pub(crate) fn changed(&self, event: Option<&Value>) -> Option<Option<Generation>> {
        let Some(event) = event else {
            return Some(None);
        };
        if event["type"] != "session.interaction.changed"
            || event["data"]["sessionID"] != self.session.id
        {
            return None;
        }
        decode(&event["data"]["generation"]).ok().map(Some)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Refresh,
    Request(Request),
    Reveal(Generation),
    Hide(Generation),
    Stop(Generation),
    Resume(Generation),
    OpenPill(crate::live_control::Mode),
    Listen(Generation),
    VoiceEnded(Generation),
    PillSpeech(Generation, u64, String),
    FirstSpoken(String),
    ActiveAudio(Generation, String, String, Option<f64>),
    PillAudio {
        phase: String,
        text: String,
        level: Option<f64>,
    },
    Live(Request, crate::live_control::Mode),
    Steer {
        generation: Generation,
        text: String,
        spoken: bool,
    },
    Pause(Generation),
    StopAction(Generation),
    Inhibit(Generation),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub mime: MimeType,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    pub owner: Owner,
    pub local: bool,
    pub status: Read<Status>,
    pub revealed: Option<Generation>,
    pub preview: Read<Arc<Image>>,
    pub busy: Option<Mutation>,
    pub notice: Option<&'static str>,
    pub live: Option<crate::live_control::Live>,
    pub report: Option<crate::live_control::Report>,
    pub pill_action: Option<(u64, String)>,
    pub last_engaged: Option<Generation>,
}

impl View {
    #[cfg(target_os = "macos")]
    pub(crate) fn background_pill(&self) -> bool {
        self.controlled().is_some()
            && self.pill_generation().is_some()
            && self
                .live
                .as_ref()
                .is_none_or(|live| live.mode == crate::live_control::Mode::Background)
    }

    pub(crate) fn pill_generation(&self) -> Option<&Generation> {
        if !self.local || self.busy == Some(Mutation::Stop) {
            return None;
        }
        match &self.status {
            Read::Ready(
                Status::Active {
                    platform: Platform::Macos,
                    generation,
                    ..
                }
                | Status::Paused {
                    platform: Platform::Macos,
                    generation,
                    ..
                },
            ) => Some(generation),
            Read::Ready(Status::Unavailable | Status::Stopped { .. }) if self.can_request() => {
                self.report.as_ref()?.revealed_pill.as_ref()
            }
            _ => None,
        }
    }

    pub fn visible(&self) -> bool {
        self.busy.is_some()
            || self.notice.is_some()
            || matches!(&self.status, Read::Ready(status) if *status != Status::Unavailable)
    }

    pub fn can_request(&self) -> bool {
        self.local
            && self.busy.is_none()
            && matches!(
                self.status,
                Read::Ready(Status::Unavailable | Status::Stopped { .. })
            )
    }

    fn active(&self) -> Option<&Generation> {
        match &self.status {
            Read::Ready(Status::Active { generation, .. }) => Some(generation),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mutation {
    Request,
    Stop,
    Resume,
    Steer,
    Pause,
    StopAction,
}

#[derive(Clone)]
pub(crate) enum Call {
    Status,
    Capabilities,
    PillDetail(Generation, &'static str),
    Preview(Generation),
    Mutation(Command),
    Steer(Correction),
    Inhibit(Generation),
}

pub(crate) enum Output {
    Status(Result<(Status, Option<crate::live_control::Live>), WorkspaceError>),
    Capabilities(Option<crate::live_control::Report>),
    PillDetail(Option<Detail>),
    Preview(Option<Arc<Image>>),
    Mutation(Result<(), &'static str>),
}

pub(crate) struct GrantMemory {
    live: Option<Generation>,
    retired: Vec<Generation>,
    pill_ids: VecDeque<String>,
    pill_sequence: u64,
}

pub(crate) struct Flow {
    pub view: View,
    pub flight: Option<(u64, Call, crate::runtime::AbortHandle)>,
    refresh: bool,
    capabilities: bool,
    mutation: Option<Command>,
    audio: Option<Command>,
    pending_pill: Option<(Generation, &'static str)>,
    pill_ids: VecDeque<String>,
    pill_sequence: u64,
    inhibit: Option<Generation>,
    retired: Vec<Generation>,
    pub steering: Option<Correction>,
}

impl Flow {
    pub fn new(owner: Owner, local: bool) -> Self {
        Self {
            view: View {
                owner,
                local,
                status: Read::Loading,
                revealed: None,
                preview: Read::Unavailable,
                busy: None,
                notice: None,
                live: None,
                report: None,
                pill_action: None,
                last_engaged: None,
            },
            flight: None,
            refresh: true,
            capabilities: false,
            mutation: None,
            audio: None,
            pending_pill: None,
            pill_ids: VecDeque::new(),
            pill_sequence: 0,
            inhibit: None,
            retired: Vec::new(),
            steering: None,
        }
    }

    pub fn clear_preview(&mut self) {
        if matches!(self.flight, Some((_, Call::Preview(_), _)))
            && let Some((_, _, job)) = self.flight.take()
        {
            job.abort();
        }
        self.view.preview = Read::Unavailable;
    }

    pub fn changed(&mut self, generation: Option<&Generation>) {
        if generation.is_some_and(|generation| self.retired.contains(generation)) {
            self.refresh = true;
            return;
        }
        self.clear_preview();
        if generation.is_none() || generation != self.view.active() {
            self.view.revealed = None;
        }
        let same_refresh = matches!(self.view.status, Read::Loading)
            && generation.is_some()
            && self.view.stoppable() == generation;
        if !same_refresh && (generation.is_none() || self.view.generation() != generation) {
            self.retire_voice();
            self.view.status = Read::Loading;
        }
        if let Some(generation) = generation {
            self.point_stop(Some(generation.clone()));
        }
        self.refresh = true;
    }

    fn retire(&mut self, generation: Generation) {
        if !self.retired.contains(&generation) {
            self.retired.push(generation);
        }
    }

    fn point_stop(&mut self, next: Option<Generation>) {
        if let Some(previous) = self.view.last_engaged.take()
            && next.as_ref() != Some(&previous)
        {
            self.retire(previous);
        }
        self.view.last_engaged = next;
    }

    pub(crate) fn memory(&self) -> GrantMemory {
        GrantMemory {
            live: self.view.stoppable().cloned(),
            retired: self.retired.clone(),
            pill_ids: self.pill_ids.clone(),
            pill_sequence: self.pill_sequence,
        }
    }

    pub(crate) fn recall(&mut self, memory: GrantMemory) {
        self.view.last_engaged = memory.live;
        self.retired = memory.retired;
        self.pill_ids = memory.pill_ids;
        self.pill_sequence = memory.pill_sequence;
    }

    fn cancel_listening(&mut self) {
        self.pending_pill = None;
        self.view.pill_action = None;
        self.audio = None;
        if self.view.notice == Some(AUDIO_PREPARING) {
            self.view.notice = None;
        }
        if matches!(
            self.mutation,
            Some(Command::FirstSpoken(_) | Command::Steer { spoken: true, .. })
        ) {
            self.mutation = None;
            self.view.busy = None;
        }
        if matches!(self.flight, Some((_, Call::PillDetail(..), _)))
            && let Some((_, _, job)) = self.flight.take()
        {
            job.abort();
        }
    }

    fn retire_voice(&mut self) {
        self.cancel_listening();
        self.inhibit = None;
        if matches!(self.mutation, Some(Command::Steer { .. })) {
            self.mutation = None;
            self.view.busy = None;
        }
        if let Some(report) = &mut self.view.report {
            report.revealed_pill = None;
        }
    }

    pub(crate) fn pill_notice(&mut self, generation: &Generation, action: &str, id: Option<&str>) {
        let Some(id) = id.filter(|id| !id.is_empty() && id.len() <= 128) else {
            return;
        };
        if self.pill_ids.iter().any(|seen| seen == id) {
            return;
        }
        if self.pill_ids.len() == 64 {
            self.pill_ids.pop_front();
        }
        self.pill_ids.push_back(id.to_owned());
        self.pill_event(generation, action);
    }

    pub fn pill_event(&mut self, generation: &Generation, action: &str) {
        let action = match action {
            "listen" => "listen",
            "end_voice" => "end_voice",
            "settings" => "settings",
            _ => return,
        };
        let ending_during_refresh = action == "end_voice"
            && matches!(self.view.status, Read::Loading)
            && self.view.stoppable() == Some(generation);
        if !self.view.local
            || self.view.busy == Some(Mutation::Stop)
            || self.retired.contains(generation)
            || (!self.view.can_request()
                && !ending_during_refresh
                && self.view.pill_generation() != Some(generation))
        {
            return;
        }
        if action == "listen"
            && (self.view.pill_action.as_ref().is_some_and(|(_, name)| {
                name == action && self.view.pill_generation() == Some(generation)
            }) || self
                .pending_pill
                .as_ref()
                .is_some_and(|(g, name)| g == generation && *name == action)
                || matches!(&self.flight, Some((_, Call::PillDetail(g, "listen"), _)) if g == generation))
        {
            return;
        }
        if action == "end_voice" {
            if self.view.can_request()
                && self.view.pill_generation() != Some(generation)
                && !self
                    .pending_pill
                    .as_ref()
                    .is_some_and(|(g, _)| g == generation)
                && !matches!(&self.flight, Some((_, Call::PillDetail(g, _), _)) if g == generation)
            {
                return;
            }
            self.cancel_listening();
            if self.view.pill_generation() == Some(generation) {
                self.publish_pill(action);
            }
            return;
        }
        if action == "listen"
            && self
                .view
                .live
                .as_ref()
                .and_then(|live| live.task.as_ref())
                .is_some_and(|task| task.decisions > 0)
        {
            self.view.notice = Some("Resolve the pending decision before starting the microphone.");
            return;
        }
        if !self.view.report.as_ref().is_some_and(|report| report.pill) {
            if action == "listen" && matches!(self.view.notice, None | Some(SPEECH_UNAVAILABLE)) {
                self.view.notice = Some(AUDIO_PREPARING);
            }
            self.pending_pill = Some((generation.clone(), action));
            self.capabilities = !matches!(self.flight, Some((_, Call::Capabilities, _)));
            return;
        }
        if self.view.can_request() {
            if self
                .view
                .pill_generation()
                .is_some_and(|current| current != generation)
            {
                self.retire_voice();
            }
            self.pending_pill = Some((generation.clone(), action));
        } else {
            self.publish_pill(action);
        }
    }

    fn publish_pill(&mut self, action: &'static str) {
        if matches!(
            self.view.notice,
            Some(AUDIO_UNAVAILABLE | AUDIO_PREPARING | SPEECH_UNAVAILABLE)
        ) {
            self.view.notice = None;
        }
        self.pill_sequence = self.pill_sequence.wrapping_add(1);
        self.view.pill_action = Some((self.pill_sequence, action.to_owned()));
    }

    pub fn command(&mut self, command: Command) {
        match &command {
            Command::Listen(generation) if self.view.pill_generation() == Some(generation) => {
                self.pill_event(generation, "listen");
            }
            Command::VoiceEnded(generation)
                if self.view.pill_generation() == Some(generation)
                    || matches!(self.view.status, Read::Loading)
                        && self.view.stoppable() == Some(generation) =>
            {
                self.cancel_listening();
            }
            Command::Refresh if self.view.busy.is_none() => {
                self.clear_preview();
                self.view.notice = None;
                self.refresh = true;
                self.capabilities = true;
            }
            Command::Reveal(generation)
                if self.view.busy.is_none() && self.view.active() == Some(generation) =>
            {
                self.view.revealed = Some(generation.clone());
            }
            Command::Hide(generation) if self.view.revealed.as_ref() == Some(generation) => {
                self.view.revealed = None;
                self.clear_preview();
            }
            Command::Request(proposal) if self.view.can_request() && valid_request(proposal) => {
                self.mutate(command, Mutation::Request)
            }
            Command::Stop(generation)
                if self.view.busy != Some(Mutation::Stop)
                    && self.view.stoppable() == Some(generation) =>
            {
                self.mutate(command, Mutation::Stop)
            }
            Command::Resume(generation)
                if self.view.busy.is_none()
                    && self.view.missing_control_access().is_empty()
                    && matches!(&self.view.status, Read::Ready(Status::Paused { generation: current, .. }) if current == generation) =>
            {
                self.mutate(command, Mutation::Resume)
            }
            Command::ActiveAudio(_, phase, ..) | Command::PillAudio { phase, .. }
                if self.view.local
                    && self.view.report.as_ref().is_some_and(|r| r.pill)
                    && self.view.busy != Some(Mutation::Stop) =>
            {
                if let Command::ActiveAudio(generation, ..) = &command
                    && (self.view.pill_generation() != Some(generation)
                        || (phase != "idle"
                            && matches!(&self.view.pill_action, Some((_, action)) if action == "end_voice")))
                {
                    return;
                }
                if matches!(phase.as_str(), "failed" | "idle") {
                    self.cancel_listening();
                }
                self.audio = Some(match (self.view.controlled(), command) {
                    (Some(generation), Command::PillAudio { phase, text, level }) => {
                        Command::ActiveAudio(generation.clone(), phase, text, level)
                    }
                    (None, Command::ActiveAudio(_, phase, text, level)) => {
                        Command::PillAudio { phase, text, level }
                    }
                    (_, command) => command,
                });
            }
            Command::PillSpeech(generation, sequence, text)
                if self.view.pill_generation() == Some(generation)
                    && self.view.report.as_ref().is_some_and(|report| report.pill)
                    && matches!(&self.view.pill_action, Some((seq, action)) if seq == sequence && action == "listen") =>
            {
                if self.view.can_request() {
                    self.command(Command::FirstSpoken(text.clone()));
                } else {
                    self.command(Command::Steer {
                        generation: generation.clone(),
                        text: text.clone(),
                        spoken: true,
                    });
                }
            }
            Command::FirstSpoken(text)
                if self.view.can_request()
                    && self.view.pill_generation().is_some()
                    && matches!(&self.view.pill_action, Some((_, action)) if action == "listen")
                    && !text.trim().is_empty()
                    && self.view.report.as_ref().is_some_and(|r| r.pill) =>
            {
                self.mutate(command, Mutation::Request)
            }
            Command::OpenPill(_)
                if self.view.can_request() && self.view.report.as_ref().is_some_and(|r| r.pill) =>
            {
                self.mutate(command, Mutation::Request)
            }
            Command::Live(request, _) if self.view.can_request() && valid_request(request) => {
                self.mutate(command, Mutation::Request)
            }
            Command::Steer {
                generation,
                text,
                spoken,
            } if matches!(self.view.busy, None | Some(Mutation::Steer))
                && (!*spoken
                    || !matches!(&self.view.pill_action, Some((_, action)) if action == "end_voice"))
                && !text.trim().is_empty()
                && self.view.missing_control_access().is_empty()
                && self.view.controlled() == Some(generation) =>
            {
                self.view.notice = None;
                self.view.busy = Some(Mutation::Steer);
                self.mutation = Some(command);
            }
            Command::Pause(generation)
                if matches!(self.view.busy, None | Some(Mutation::Steer))
                    && self.view.active() == Some(generation) =>
            {
                self.mutate(command, Mutation::Pause)
            }
            Command::StopAction(generation)
                if !matches!(self.view.busy, Some(Mutation::Stop | Mutation::StopAction))
                    && self.view.controlled() == Some(generation) =>
            {
                self.mutate(command, Mutation::StopAction)
            }
            Command::Inhibit(generation) if self.view.controlled() == Some(generation) => {
                self.inhibit = Some(generation.clone());
            }
            _ => {}
        }
    }

    fn mutate(&mut self, command: Command, mutation: Mutation) {
        self.clear_preview();
        if matches!(mutation, Mutation::Stop | Mutation::Request) {
            self.retire_voice();
        }
        if matches!(
            mutation,
            Mutation::Stop | Mutation::Pause | Mutation::StopAction
        ) {
            self.audio = None;
        }
        if mutation == Mutation::Request {
            self.capabilities = false;
        }
        if matches!(
            mutation,
            Mutation::Stop | Mutation::Pause | Mutation::StopAction
        ) && let Some((_, call, job)) = self.flight.take()
            && !matches!(call, Call::Mutation(_) | Call::Steer(_))
        {
            job.abort();
        }
        self.view.revealed = None;
        self.view.notice = None;
        self.view.busy = Some(mutation);
        self.mutation = Some(command);
    }

    pub fn next(&mut self) -> Option<Call> {
        if self.flight.is_some() {
            return None;
        }
        if let Some(command) = self.mutation.take() {
            let Command::Steer {
                generation,
                text,
                spoken,
            } = command
            else {
                return Some(Call::Mutation(command));
            };
            if let Some(pending) = &self.steering
                && pending.generation == generation
                && pending.text == text
                && pending.spoken == spoken
            {
                return Some(Call::Steer(pending.clone()));
            }
            let Ok(request_id) = crate::application::new_id("steer_") else {
                self.view.busy = None;
                self.view.notice = Some(STEER_UNSENT);
                return None;
            };
            let pending = Correction {
                session: self.view.owner.session.clone(),
                generation,
                text,
                spoken,
                request_id,
            };
            self.steering = Some(pending.clone());
            return Some(Call::Steer(pending));
        }
        if let Some(generation) = self.inhibit.take() {
            return Some(Call::Inhibit(generation));
        }
        if std::mem::take(&mut self.refresh) {
            return Some(Call::Status);
        }
        if self.view.busy.is_none() && std::mem::take(&mut self.capabilities) {
            return Some(Call::Capabilities);
        }
        if self.view.can_request()
            && let Some((generation, action)) = self.pending_pill.take()
        {
            return Some(Call::PillDetail(generation, action));
        }
        if let Some(audio) = self.audio.take() {
            return Some(Call::Mutation(audio));
        }
        if self.view.busy.is_none()
            && matches!(self.view.preview, Read::Unavailable)
            && let Some(generation) = self
                .view
                .revealed
                .as_ref()
                .filter(|g| Some(*g) == self.view.active())
        {
            self.view.preview = Read::Loading;
            return Some(Call::Preview(generation.clone()));
        }
        None
    }

    pub fn finish(&mut self, call: Call, result: Output) {
        if let (Call::Steer(sent), Output::Mutation(Ok(()) | Err(STEER_UNSENT))) = (&call, &result)
            && self.steering.as_ref() == Some(sent)
        {
            self.steering = None;
        }
        match (call, result) {
            (Call::Status, Output::Status(result)) if !self.refresh && self.mutation.is_none() => {
                let (status, live) = match result {
                    Ok((status, live)) => (Read::Ready(status), live),
                    Err(_) => (
                        Read::Failed("Interaction status could not be read.".into()),
                        None,
                    ),
                };
                if self.view.local
                    && self.view.report.is_none()
                    && matches!(
                        &status,
                        Read::Ready(Status::Unavailable | Status::Stopped { .. })
                    )
                {
                    self.capabilities = true;
                }
                let previous = self.view.stoppable().cloned();
                self.view.status = status;
                self.view.live = live;
                if previous.as_ref() != self.view.controlled()
                    || matches!(self.view.status, Read::Failed(_))
                {
                    self.retire_voice();
                }
                if let Read::Ready(status) = &self.view.status {
                    if let Status::Stopped { generation, .. } = status {
                        let generation = generation.clone();
                        self.retire(generation);
                    }
                    let engaged = self.view.engaged().cloned();
                    self.point_stop(engaged);
                }
                if matches!(self.view.status, Read::Ready(_))
                    && self
                        .steering
                        .as_ref()
                        .is_some_and(|pending| self.view.controlled() != Some(&pending.generation))
                {
                    self.steering = None;
                }
                if self.view.revealed.as_ref() != self.view.active() {
                    self.view.revealed = None;
                }
            }
            (
                Call::Mutation(command @ (Command::PillAudio { .. } | Command::ActiveAudio(..))),
                Output::Mutation(result),
            ) => {
                let current = match command {
                    Command::ActiveAudio(generation, ..) => {
                        self.view.pill_generation() == Some(&generation)
                    }
                    _ => self.view.can_request(),
                };
                if current && let Err(message) = result {
                    self.view.notice = Some(message);
                    self.cancel_listening();
                }
            }
            (call @ (Call::Mutation(_) | Call::Steer(_)), Output::Mutation(result))
                if self.mutation.is_none() =>
            {
                self.view.busy = None;
                if let Call::Mutation(Command::Stop(generation)) = &call
                    && result.is_ok()
                {
                    self.retire(generation.clone());
                    if self.view.last_engaged.as_ref() == Some(generation) {
                        self.view.last_engaged = None;
                    }
                } else if let Some(engaged) = self.view.engaged().cloned() {
                    self.point_stop(Some(engaged));
                }
                self.view.status = Read::Loading;
                self.view.notice = result.err();
                self.refresh = true;
            }
            (Call::Capabilities, Output::Capabilities(report)) => {
                self.capabilities = false;
                self.view.report = report;
                if let Some((generation, action)) = self.pending_pill.take() {
                    if self.view.report.as_ref().is_some_and(|report| report.pill) {
                        self.pill_event(&generation, action);
                    } else if self.view.report.is_some() {
                        self.view.notice = Some(
                            "Live control is unavailable. Check the Mac helper and try again.",
                        );
                    } else {
                        self.view.notice = Some(SPEECH_UNAVAILABLE);
                    }
                }
            }
            (Call::PillDetail(generation, action), Output::PillDetail(detail))
                if self.view.can_request() =>
            {
                if let Some(detail) = detail
                    && detail.generation.as_ref() == self.view.generation()
                    && detail.revealed.as_ref() == Some(&generation)
                    && let Some(report) = self.view.report.as_mut().filter(|report| report.pill)
                {
                    report.revealed_pill = Some(generation);
                    self.publish_pill(action);
                } else {
                    self.retire_voice();
                    self.view.notice = Some(AUDIO_UNAVAILABLE);
                }
            }
            (Call::Preview(generation), Output::Preview(result))
                if self.view.revealed.as_ref() == Some(&generation)
                    && self.view.active() == Some(&generation) =>
            {
                self.view.preview =
                    result.map_or_else(|| Read::Failed("Preview withheld.".into()), Read::Ready);
            }
            _ => {}
        }
    }

    pub fn cancel(mut self) {
        if let Some((_, call, job)) = self.flight.take()
            && !matches!(call, Call::Mutation(_) | Call::Steer(_))
        {
            job.abort();
        }
    }
}

impl View {
    pub fn missing_control_access(&self) -> Vec<crate::live_control::Capability> {
        use crate::live_control::Capability;
        let Some(report) = &self.report else {
            return Vec::new();
        };
        let platform = match &self.status {
            Read::Ready(
                Status::Active { platform, .. }
                | Status::Paused { platform, .. }
                | Status::Pending { platform, .. }
                | Status::Stopped { platform, .. },
            ) => Some(platform),
            _ => None,
        };
        report
            .missing_capabilities()
            .into_iter()
            .filter(|capability| match platform {
                Some(Platform::Macos) => matches!(
                    capability,
                    Capability::Accessibility | Capability::ScreenRecording | Capability::Helper
                ),
                Some(Platform::Chrome) => *capability == Capability::ChromeExtension,
                None => true,
            })
            .collect()
    }

    pub fn controlled(&self) -> Option<&Generation> {
        match &self.status {
            Read::Ready(Status::Active { generation, .. } | Status::Paused { generation, .. }) => {
                Some(generation)
            }
            _ => None,
        }
    }

    pub fn stoppable(&self) -> Option<&Generation> {
        self.engaged().or(self.last_engaged.as_ref())
    }

    pub fn engaged(&self) -> Option<&Generation> {
        match &self.status {
            Read::Ready(
                Status::Pending { generation, .. }
                | Status::Active { generation, .. }
                | Status::Paused { generation, .. },
            ) => Some(generation),
            _ => None,
        }
    }

    fn generation(&self) -> Option<&Generation> {
        match &self.status {
            Read::Ready(
                Status::Pending { generation, .. }
                | Status::Active { generation, .. }
                | Status::Paused { generation, .. }
                | Status::Stopped { generation, .. },
            ) => Some(generation),
            _ => None,
        }
    }
}

fn decode<T: DomainDecode>(value: &Value) -> Result<T, WorkspaceError> {
    let invalid = WorkspaceError::Read("The backend returned invalid Interaction data.");
    T::decode(&parse_json(&value.to_string()).map_err(|_| invalid.clone())?).map_err(|_| invalid)
}

pub fn starting_url(input: &str) -> Option<String> {
    let input = input.trim();
    if input.len() > 2048
        || input
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let (scheme, rest) = input.split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let url = Url::parse(input).ok()?;
    (url.host().is_some() && url.as_str().len() <= 2048).then(|| url.into())
}

fn valid_request(request: &Request) -> bool {
    match request {
        Request::ChromeOwned { mode, url } => {
            *mode == OwnedMode::Owned && url.as_str().and_then(starting_url).is_some()
        }
        _ => true,
    }
}

pub(crate) async fn execute(workspace: &Workspace, owner: &Owner, call: Call) -> Output {
    let response = |name, input: Value, mutation| async move {
        let lease = workspace.lease(Some(owner.revision), mutation)?;
        let mut params = session_params(&owner.session.id);
        params
            .as_object_mut()
            .expect("Session params")
            .extend(input.as_object().expect("Interaction input").clone());
        let scope = session_scope(&owner.session.id);
        crate::runtime::timeout(Duration::from_secs(8), async {
            if mutation {
                workspace.mutate(&lease, name, scope, params).await
            } else {
                workspace.read(&lease, name, scope, params).await
            }
        })
        .await
        .map_err(|_| WorkspaceError::Read("Interaction did not respond."))?
    };
    match call {
        Call::Status => Output::Status(
            response("session.interaction.status", json!({}), false)
                .await
                .and_then(|value| {
                    let data = field(&value, "data")?;
                    Ok((decode(data)?, crate::live_control::live(data)))
                }),
        ),
        Call::Inhibit(generation) => Output::Mutation(
            response(
                "session.interaction.control",
                json!({"payload":{"generation":generation.0.as_str(),"action":"inhibit"}}),
                true,
            )
            .await
            .map(|_| ())
            .map_err(|_| "Speech onset was not delivered."),
        ),
        Call::Capabilities => Output::Capabilities(
            response("session.interaction.capabilities", json!({}), false)
                .await
                .ok()
                .and_then(|value| value.get("data").map(crate::live_control::Report::parse)),
        ),
        Call::PillDetail(..) => Output::PillDetail(
            response("session.interaction.detail", json!({}), false)
                .await
                .ok()
                .and_then(|value| decode(value.get("data")?).ok()),
        ),
        Call::Preview(generation) => {
            let result = response(
                "session.interaction.preview",
                json!({"query":{"generation":generation.0.as_str()}}),
                false,
            )
            .await;
            let frame =
                result
                    .ok()
                    .and_then(|value| match decode::<Preview>(value.get("data")?).ok()? {
                        Preview::Ready {
                            generation: current,
                            frame,
                        } if current == generation => image(frame).map(Arc::new),
                        _ => None,
                    });
            Output::Preview(frame)
        }
        Call::Steer(sent) => {
            if sent.session != owner.session {
                return Output::Mutation(Err(STEER_UNSENT));
            }
            let payload = json!({
                "generation": sent.generation.0.as_str(), "action": "steer", "text": sent.text,
                "source": if sent.spoken { "spoken" } else { "typed" }, "requestID": sent.request_id
            });
            let result = response(
                "session.interaction.control",
                json!({"payload":payload}),
                true,
            )
            .await
            .and_then(|value| decode::<Status>(field(&value, "data")?));
            Output::Mutation(match result {
                Ok(Status::Active { generation, .. } | Status::Paused { generation, .. })
                    if sent.generation == generation =>
                {
                    Ok(())
                }
                Err(WorkspaceError::NotSent(_)) => Err(STEER_UNSENT),
                _ => Err(STEER_UNCONFIRMED),
            })
        }
        Call::Mutation(command) => {
            if matches!(
                command,
                Command::FirstSpoken(_) | Command::PillAudio { .. } | Command::ActiveAudio(..)
            ) {
                if !owner.local(workspace) {
                    return Output::Mutation(Err("Open Live control on this Mac."));
                }
                let mut request = json!({"payload":{"platform":"macos","control":"attended"}});
                match &command {
                    Command::FirstSpoken(text) => request["firstSpoken"] = json!(text),
                    Command::PillAudio { phase, text, level }
                    | Command::ActiveAudio(_, phase, text, level) => {
                        let mut audio = json!({"phase":phase,"text":text.chars().filter(|c|!c.is_control()).take(160).collect::<String>()});
                        if let Some(level) = level {
                            audio["level"] = json!(level);
                        }
                        if let Command::ActiveAudio(generation, ..) = &command {
                            audio["generation"] = json!(generation.0.as_str());
                        }
                        request["pillAudio"] = audio;
                    }
                    _ => unreachable!(),
                }
                return Output::Mutation(
                    response("session.interaction.request", request, true)
                        .await
                        .map(|_| ())
                        .map_err(|_| AUDIO_UNAVAILABLE),
                );
            }
            if let Command::OpenPill(mode) = &command {
                if !owner.local(workspace) {
                    return Output::Mutation(Err("Open Live control on this Mac."));
                }
                if let Err(error) = claim_opener(owner.session.id.clone()).await {
                    return Output::Mutation(Err(error));
                }
                return Output::Mutation(response(
                    "session.interaction.request",
                    json!({"payload":{"platform":"macos","control":mode.control()},"revealOnly":true}),
                    true,
                ).await.map(|_| ()).map_err(|_| "The native control could not open. Check the local helper."));
            }
            let (name, payload) = match &command {
                Command::Request(proposal) if owner.local(workspace) && valid_request(proposal) => {
                    (
                        "session.interaction.request",
                        match proposal {
                            Request::Macos => json!({"platform":"macos"}),
                            Request::ChromeTab { .. } => json!({"platform":"chrome","mode":"tab"}),
                            Request::ChromeOwned { url, .. } => {
                                json!({"platform":"chrome","mode":"owned","url":url.as_str().and_then(starting_url)})
                            }
                        },
                    )
                }
                Command::Live(request, mode)
                    if owner.local(workspace) && valid_request(request) =>
                {
                    if let Err(error) = claim_opener(owner.session.id.clone()).await {
                        return Output::Mutation(Err(error));
                    }
                    let control = mode.control();
                    (
                        "session.interaction.request",
                        match request {
                            Request::ChromeTab { .. } => {
                                json!({"platform":"chrome","mode":"tab","control":control})
                            }
                            _ => json!({"platform":"macos","control":control}),
                        },
                    )
                }
                Command::Pause(generation) => (
                    "session.interaction.control",
                    json!({"generation":generation.0.as_str(),"action":"pause"}),
                ),
                Command::StopAction(generation) => (
                    "session.interaction.control",
                    json!({"generation":generation.0.as_str(),"action":"stop_action"}),
                ),
                Command::Stop(generation) => (
                    "session.interaction.stop",
                    json!({"generation":generation.0.as_str()}),
                ),
                Command::Resume(generation) => (
                    "session.interaction.resume",
                    json!({"generation":generation.0.as_str()}),
                ),
                _ => return Output::Mutation(Err("Choose a valid local Interaction request.")),
            };
            let result = response(name, json!({"payload":payload}), true)
                .await
                .and_then(|value| decode::<Status>(field(&value, "data")?));
            Output::Mutation(match (command, result) {
                (Command::Request(_) | Command::Live(..), Ok(Status::Unavailable)) => {
                    Err("The backend cannot accept a request for this platform.")
                }
                (Command::Request(_) | Command::Live(..), Ok(_)) => Ok(()),
                (
                    Command::Pause(expected) | Command::StopAction(expected),
                    Ok(Status::Active { generation, .. } | Status::Paused { generation, .. }),
                ) if expected == generation => Ok(()),
                (Command::Pause(_), _) => {
                    Err("Pause was not confirmed. Check the reported status.")
                }
                (Command::StopAction(_), _) => {
                    Err("Stop action was not confirmed. Check the reported status.")
                }
                (Command::Stop(expected), Ok(Status::Stopped { generation, .. }))
                    if expected == generation =>
                {
                    Ok(())
                }
                (
                    Command::Resume(expected),
                    Ok(
                        Status::Active { generation, .. }
                        | Status::Paused { generation, .. }
                        | Status::Stopped { generation, .. },
                    ),
                ) if expected == generation => Ok(()),
                (Command::Stop(_), _) => Err("Stop was not confirmed. Check the reported status."),
                (Command::Resume(_), _) => {
                    Err("Resume was not confirmed. Check the reported status.")
                }
                _ => Err("The request was not confirmed. Check the reported status."),
            })
        }
    }
}

fn image(frame: Frame) -> Option<Image> {
    let input = frame.base64.as_str()?.as_bytes();
    let digit = |byte| match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => 0,
    };
    let mut bytes = Vec::with_capacity(input.len() / 4 * 3);
    for chunk in input.as_chunks::<4>().0 {
        let (a, b, c, d) = (
            digit(chunk[0]),
            digit(chunk[1]),
            digit(chunk[2]),
            digit(chunk[3]),
        );
        bytes.push(a << 2 | b >> 4);
        if chunk[2] != b'=' {
            bytes.push(b << 4 | c >> 2);
        }
        if chunk[3] != b'=' {
            bytes.push(c << 6 | d);
        }
    }
    let (width, height) = (frame.width.get(), frame.height.get());
    if bytes.len() > 160 * 1024 {
        return None;
    }
    match frame.mime_type {
        MimeType::Png
            if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                && i64::from(u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?)) == width
                && i64::from(u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?)) == height => {
        }
        MimeType::Jpeg if jpeg_size(&bytes) == Some((width, height)) => {}
        _ => return None,
    }
    Some(Image {
        mime: frame.mime_type,
        bytes,
    })
}

fn jpeg_size(bytes: &[u8]) -> Option<(i64, i64)> {
    let mut segments = bytes.strip_prefix(&[0xff, 0xd8])?;
    while segments.first() == Some(&0xff) {
        let marker = segments.iter().position(|byte| *byte != 0xff)?;
        let (tag, data) = segments.get(marker..)?.split_first()?;
        let len = usize::from(u16::from_be_bytes(data.get(..2)?.try_into().ok()?));
        if *tag == 0xda || len < 2 {
            return None;
        }
        let segment = data.get(..len)?;
        if matches!(tag, 0xc0..=0xcf) && !matches!(tag, 0xc4 | 0xc8 | 0xcc) {
            let read = |start| {
                Some(i64::from(u16::from_be_bytes(
                    segment.get(start..start + 2)?.try_into().ok()?,
                )))
            };
            return Some((read(5)?, read(3)?));
        }
        segments = &data[len..];
    }
    None
}

#[cfg(test)]
mod tests;
