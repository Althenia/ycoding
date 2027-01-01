use super::{Config, media};
use crate::{Cancellation, Error, Result, Secret, attempt::Attempt};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    net::TcpListener,
    sync::{
        Arc,
        mpsc::{Receiver, SyncSender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

pub(super) const VERSION: &str = "1.115.6";
const WAIT: u64 = 180;

pub(super) fn departure() -> Error {
    Error::new(
        "meet_departure",
        "Cannot confirm departure. Check the bot in Attendee before another join.",
    )
}

fn api_error() -> Error {
    Error::new(
        "meet_api",
        "Attendee did not return the expected response. Check service health and version.",
    )
}

fn unsupported() -> Error {
    Error::new(
        "meet_version",
        "Use the guarded Attendee 1.115.6 service or share a Meet tab instead.",
    )
}

#[derive(Deserialize)]
struct Guard {
    version: String,
    guard: u8,
}

#[derive(Deserialize)]
struct Page {
    results: Vec<Bot>,
    next: Value,
}

#[derive(Deserialize, Clone)]
struct Change {
    #[serde(rename = "type")]
    kind: String,
    sub_type: Option<String>,
}

#[derive(Deserialize, Clone)]
pub(super) struct Bot {
    pub id: String,
    meeting_url: String,
    deduplication_key: String,
    state: String,
    events: Vec<Change>,
}

impl Bot {
    fn finished(&self) -> bool {
        matches!(
            self.state.as_str(),
            "ended" | "fatal_error" | "data_deleted"
        )
    }

    fn reason(&self) -> &'static str {
        for change in &self.events {
            match change.sub_type.as_deref() {
                Some("login_required" | "bot_login_attempt_failed") => {
                    return "Meet requires a working signed-in login group. Share a tab instead.";
                }
                Some("request_to_join_denied" | "host_denied_permission") => {
                    return "The host denied admission to Meet.";
                }
                Some("waiting_room_timeout_exceeded") => return "Meet admission timed out.",
                _ if change.kind == "could_not_join_meeting" => {
                    return "Attendee could not enter Meet. Check admission settings or share a tab.";
                }
                _ => (),
            }
        }
        if self.state == "fatal_error" {
            "Attendee failed."
        } else {
            "The bot left or the meeting ended."
        }
    }
}

#[derive(Clone)]
pub(super) struct Api {
    agent: ureq::Agent,
    origin: String,
    auth: Arc<Secret>,
    room: Option<String>,
    key: Option<String>,
}

impl Api {
    pub fn new(
        c: &Config,
        room: Option<&str>,
        secret: &Secret,
        attempt: Option<&str>,
    ) -> Result<Self> {
        let key = secret.expose();
        if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Error::new(
                "meet_key",
                "Save the 32-character Attendee project API key without a Token prefix.",
            ));
        }
        if attempt.is_some_and(|s| {
            s.len() != 32
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) {
            return Err(departure());
        }
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .proxy(None)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(5)))
            .timeout_connect(Some(Duration::from_secs(2)))
            .build()
            .into();
        Ok(Self {
            agent,
            origin: c.base_url.clone(),
            auth: Arc::new(Secret::new(format!("Token {key}"))),
            room: room.map(str::to_owned),
            key: attempt.map(str::to_owned),
        })
    }

    fn request<T: DeserializeOwned>(
        &self,
        path: &str,
        post: Option<Value>,
        expected: u16,
    ) -> Result<T> {
        let endpoint = format!("{}/api/v1/{path}", self.origin);
        let mut auth = tungstenite::http::HeaderValue::from_str(self.auth.expose())
            .map_err(|_| api_error())?;
        auth.set_sensitive(true);
        let mut response = match post {
            Some(body) => self
                .agent
                .post(endpoint)
                .header("authorization", auth)
                .send_json(body),
            None => self
                .agent
                .get(endpoint)
                .header("authorization", auth)
                .call(),
        }
        .map_err(|_| {
            Error::new(
                "meet_service",
                "Cannot reach Attendee. Check the management address and TLS certificate.",
            )
        })?;
        let status = response.status().as_u16();
        if status != expected {
            return Err(match status {
                401 | 403 => Error::new("meet_key", "Attendee rejected the project API key."),
                422 if path == "yecho" => Error::new(
                    "meet_login",
                    "Configure this SAML login group in Attendee or share a tab.",
                ),
                502 if path == "yecho" => media::route_error(),
                _ if path == "yecho" => unsupported(),
                400 => Error::new(
                    "meet_rejected",
                    "Attendee rejected the request. Check the project and login settings.",
                ),
                _ => api_error(),
            });
        }
        response
            .body_mut()
            .with_config()
            .limit(65536)
            .read_json()
            .map_err(|_| api_error())
    }

    pub fn probe(&self, c: &Config, listener: &TcpListener, cancel: &Cancellation) -> Result<()> {
        let probe = media::nonce()?;
        let request = json!({"probe":probe,"callback":c.callback_url,"group":c.login_group_name});
        let api = self.clone();
        let result = (|| {
            cancel.check()?;
            let worker = Attempt::start(move || api.request::<Guard>("yecho", Some(request), 200))?;
            let start = Instant::now();
            let path = format!("/yecho/{probe}");
            let mut routed = false;
            let mut admission = false;
            let mut answer = None;
            while answer.is_none() && start.elapsed() < Duration::from_secs(5) {
                cancel.check()?;
                if let Some(mut socket) = media::accept(listener, &path, &mut admission, cancel)? {
                    socket
                        .send(tungstenite::Message::text("yecho-1"))
                        .map_err(|_| media::route_error())?;
                    routed = true;
                    break;
                }
                thread::park_timeout(Duration::from_millis(10));
                answer = worker.poll()?;
            }
            let guard = match answer {
                Some(answer) => answer,
                None => worker.wait(|| cancel.check())?,
            }?;
            cancel.check()?;
            if guard.version != VERSION || guard.guard != 2 {
                return Err(unsupported());
            }
            if !routed {
                return Err(media::route_error());
            }
            Ok(())
        })();
        if cancel.cancelled() {
            self.agent.clone().shutdown();
        }
        result
    }

    fn validate(&self, bot: Bot, id: Option<&str>) -> Result<Bot> {
        if !super::valid_room(&bot.meeting_url)
            || self.room.as_ref().is_some_and(|r| *r != bot.meeting_url)
            || self.key.as_ref() != Some(&bot.deduplication_key)
            || id.is_some_and(|s| s != bot.id)
            || !(5..=64).contains(&bot.id.len())
            || !bot.id.starts_with("bot_")
            || !bot
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(Error::new(
                "meet_identity",
                "Attendee returned a different bot or room.",
            ));
        }
        Ok(bot)
    }

    fn find(&self) -> Result<Option<Bot>> {
        let key = self.key.as_deref().ok_or_else(departure)?;
        let mut page: Page = self.request(&format!("bots?deduplication_key={key}"), None, 200)?;
        if !page.next.is_null() || page.results.len() > 1 {
            return Err(departure());
        }
        page.results
            .pop()
            .map(|bot| self.validate(bot, None))
            .transpose()
    }

    pub fn confirm_departure(&self) -> Result<()> {
        if self.find()?.is_some_and(|bot| bot.finished()) {
            Ok(())
        } else {
            Err(departure())
        }
    }

    pub fn create(&self, c: &Config, path: &str, cancel: &Cancellation) -> Result<Bot> {
        let key = self.key.as_deref().ok_or_else(departure)?;
        let room = self.room.as_deref().ok_or_else(departure)?;
        let expiry = cancel.expires.ok_or(crate::EXPIRED)?;
        let lifetime = (expiry.saturating_sub(crate::now_ms()) / 1000).min(14400);
        if lifetime == 0 {
            return Err(crate::EXPIRED);
        }
        let mut settings = json!({"use_login":c.use_login,"ui_interaction_mode":"robotic"});
        if c.use_login {
            settings["login_mode"] = json!("always");
            settings["login_group_name"] = json!(c.login_group_name);
        }
        let body = json!({
            "meeting_url":room,"bot_name":"YEcho AI (bot)","google_meet_settings":settings,
            "deduplication_key":key,"debug_settings":{"create_debug_recording":false},
            "recording_settings":{"format":"none"},"transcription_settings":{"enabled":false},
            "automatic_leave_settings":{"waiting_room_timeout_seconds":WAIT,"wait_for_host_to_start_meeting_timeout_seconds":WAIT,"only_participant_in_meeting_timeout_seconds":60,"max_uptime_seconds":lifetime,"silence_timeout_seconds":14400},
            "websocket_settings":{"audio":{"url":format!("{}{}",c.callback_url.trim_end_matches("/yecho"),path),"sample_rate":16000}}
        });
        cancel.check()?;
        match self
            .request("bots", Some(body), 201)
            .and_then(|bot| self.validate(bot, None))
        {
            Ok(bot) => Ok(bot),
            Err(e) if matches!(e.code, "meet_key" | "meet_rejected") => Err(e),
            Err(_) => {
                for _ in 0..3 {
                    if let Ok(Some(bot)) = self.find() {
                        return Ok(bot);
                    }
                    thread::park_timeout(Duration::from_millis(250));
                }
                Err(departure())
            }
        }
    }

    fn get(&self, id: &str) -> Result<Bot> {
        self.validate(self.request(&format!("bots/{id}"), None, 200)?, Some(id))
    }

    pub fn leave(&self, bot: &Bot) -> Result<()> {
        if bot.finished() {
            return Ok(());
        }
        let id = &bot.id;
        if !matches!(bot.state.as_str(), "leaving" | "post_processing")
            && self
                .request(&format!("bots/{id}/leave"), Some(json!({})), 200)
                .and_then(|b| self.validate(b, Some(id)))
                .is_ok_and(|b| b.finished())
        {
            return Ok(());
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if self.get(id).is_ok_and(|b| b.finished()) {
                return Ok(());
            }
            thread::park_timeout(Duration::from_millis(350));
        }
        Err(departure())
    }

    pub fn monitor(
        &self,
        mut bot: Bot,
        cancel: Cancellation,
        stop: Receiver<()>,
        updates: SyncSender<Status>,
        output_closed: Cancellation,
    ) -> Result<()> {
        let start = Instant::now();
        let mut admitted = false;
        let reason = loop {
            if cancel.cancelled() || !matches!(stop.try_recv(), Err(TryRecvError::Empty)) {
                break "Meet stopped.";
            }
            match bot.state.as_str() {
                "joining" | "ready" | "waiting_room"
                    if !admitted && start.elapsed() < Duration::from_secs(WAIT) => {}
                "joined_not_recording" | "joined_recording" => {
                    if !admitted && updates.try_send(Status::Admitted).is_err() {
                        break "Meet stopped.";
                    }
                    admitted = true;
                }
                "joining" | "waiting_room" | "ready" => break "Meet admission expired or was lost.",
                _ => break bot.reason(),
            }
            if stop.recv_timeout(Duration::from_millis(750)).is_ok() {
                break "Meet stopped.";
            }
            bot = match self.get(&bot.id) {
                Ok(bot) => bot,
                Err(_) => break "Cannot verify Meet membership.",
            };
        };
        output_closed.cancel();
        let _ = updates.try_send(Status::Ended(reason));
        self.leave(&bot)
    }
}

pub(super) enum Status {
    Admitted,
    Ended(&'static str),
}
