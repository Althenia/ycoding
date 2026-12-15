use super::{
    Config, End, Error, LEASE_SECONDS, Stop, WAIT_SECONDS, identifier, identity, meet_url,
};
use async_channel::Sender;
use compio::time::{sleep, timeout};
use futures_util::StreamExt;
use http::{Method, StatusCode};
use ring::hmac;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::fmt::Write;
use std::time::{Duration, Instant};
use url::Url;

struct Endpoint<'a> {
    config: &'a Config,
    client: cyper::Client,
    key: &'a str,
}

pub(super) struct Api<'a> {
    endpoint: Endpoint<'a>,
    meeting: &'a str,
    pub(super) callback: Url,
}

#[derive(Deserialize)]
pub(super) struct Bot {
    pub(super) id: String,
    state: String,
    deduplication_key: String,
    meeting_url: String,
    events: Vec<Change>,
}

#[derive(Deserialize)]
struct Change {
    #[serde(rename = "type")]
    kind: String,
    sub_type: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    next: Value,
    results: Vec<Bot>,
}

impl Bot {
    pub(super) fn finished(&self) -> Option<End> {
        match self.state.as_str() {
            "ended" | "data_deleted" | "fatal_error" => {
                let denied = self.events.iter().any(|event| {
                    event.kind == "could_not_join"
                        || event.sub_type.as_deref().is_some_and(|reason| {
                            matches!(
                                reason,
                                "meeting_join_request_denied"
                                    | "request_to_join_denied"
                                    | "waiting_room_timeout"
                            )
                        })
                });
                Some(if denied {
                    End::Denied
                } else if self.state == "fatal_error" {
                    End::Failed
                } else {
                    End::Left
                })
            }
            _ => None,
        }
    }
}

pub(super) async fn departed(config: &Config, key: &str, expected: &str) -> Result<(), Error> {
    let bot = Endpoint::new(config, key)?
        .find()
        .await?
        .ok_or(Error::Departure)?;
    if identity(config, &bot.meeting_url, key) != expected {
        return Err(Error::Identity);
    }
    bot.finished().map(|_| ()).ok_or(Error::Departure)
}

impl<'a> Endpoint<'a> {
    fn new(config: &'a Config, key: &'a str) -> Result<Self, Error> {
        let client = crate::exec::http_client_builder()
            .no_proxy()
            .redirect(cyper::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Configuration)?;
        Ok(Self {
            config,
            client,
            key,
        })
    }

    async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        suffix: &str,
        body: Option<Value>,
    ) -> Result<T, Error> {
        let url = format!("{}/api/v1/bots{suffix}", self.config.base_url);
        let request = self
            .client
            .request(method, url)
            .and_then(|req| req.header("authorization", self.config.authorization.clone()))
            .and_then(|req| req.header("content-type", "application/json"))
            .map_err(|_| Error::Api)?;
        let (request, status) = match body {
            Some(value) => (request.body(value.to_string()), StatusCode::CREATED),
            None => (request, StatusCode::OK),
        };
        timeout(Duration::from_secs(2), async {
            let response = request.send().await.map_err(|_| Error::Api)?;
            if response.status() != status {
                return Err(Error::Api);
            }
            let mut stream = std::pin::pin!(response.bytes_stream());
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| Error::Api)?;
                if bytes.len() + chunk.len() > 65536 {
                    return Err(Error::Api);
                }
                bytes.extend_from_slice(&chunk);
            }
            serde_json::from_slice(&bytes).map_err(|_| Error::Api)
        })
        .await
        .map_err(|_| Error::Api)?
    }

    fn validate(&self, bot: Bot, expected: Option<&str>) -> Result<Bot, Error> {
        if bot.deduplication_key != self.key
            || meet_url(&bot.meeting_url).as_deref() != Some(bot.meeting_url.as_str())
            || !(5..=128).contains(&bot.id.len())
            || !bot.id.starts_with("bot_")
            || !bot.id.bytes().all(identifier)
            || expected.is_some_and(|id| id != bot.id)
        {
            return Err(Error::Identity);
        }
        Ok(bot)
    }

    async fn find(&self) -> Result<Option<Bot>, Error> {
        let suffix = format!("?deduplication_key={}", self.key);
        let mut page: Page = self.request(Method::GET, &suffix, None).await?;
        if !page.next.is_null() || page.results.len() > 1 {
            return Err(Error::Identity);
        }
        page.results
            .pop()
            .map(|bot| self.validate(bot, None))
            .transpose()
    }
}

impl<'a> Api<'a> {
    pub(super) fn new(config: &'a Config, meeting: &'a str, key: &'a str) -> Result<Self, Error> {
        let mut callback = config.callback_url.clone();
        let scope = format!("ycoding-meeting-audio-v1\n{callback}\n{meeting}\n{key}");
        let secret = hmac::Key::new(hmac::HMAC_SHA256, config.authorization.as_bytes());
        let mut path = format!("{}/", callback.path().trim_end_matches('/'));
        for byte in hmac::sign(&secret, scope.as_bytes()).as_ref() {
            write!(path, "{byte:02x}").map_err(|_| Error::Configuration)?;
        }
        callback.set_path(&path);
        Ok(Self {
            endpoint: Endpoint::new(config, key)?,
            meeting,
            callback,
        })
    }

    fn same_meeting(&self, bot: Bot) -> Result<Bot, Error> {
        if bot.meeting_url == self.meeting {
            Ok(bot)
        } else {
            Err(Error::Identity)
        }
    }

    pub(super) async fn find(&self) -> Result<Option<Bot>, Error> {
        self.endpoint
            .find()
            .await?
            .map(|bot| self.same_meeting(bot))
            .transpose()
    }

    async fn request(
        &self,
        method: Method,
        suffix: &str,
        body: Option<Value>,
        expected: Option<&str>,
    ) -> Result<Bot, Error> {
        let bot = self.endpoint.request(method, suffix, body).await?;
        self.same_meeting(self.endpoint.validate(bot, expected)?)
    }

    pub(super) async fn create(&self) -> Result<Bot, Error> {
        let body = json!({
            "bot_name":"YCoding AI (bot)",
            "meeting_url":self.meeting,
            "deduplication_key":self.endpoint.key,
            "google_meet_settings":{"use_login":false,"ui_interaction_mode":"robotic"},
            "recording_settings":{"format":"none"},
            "debug_settings":{"create_debug_recording":false},
            "transcription_settings":{"enabled":false},
            "automatic_leave_settings":{
                "max_uptime_seconds":LEASE_SECONDS,
                "waiting_room_timeout_seconds":WAIT_SECONDS,
                "wait_for_host_to_start_meeting_timeout_seconds":WAIT_SECONDS,
                "only_participant_in_meeting_timeout_seconds":60
            },
            "websocket_settings":{"audio":{"url":self.callback.as_str(),"sample_rate":16000}}
        });
        match self.request(Method::POST, "", Some(body), None).await {
            Ok(bot) => Ok(bot),
            Err(error) => {
                if let Some(bot) = self.find().await? {
                    return Ok(bot);
                }
                sleep(Duration::from_millis(250)).await;
                self.find().await?.ok_or(error)
            }
        }
    }

    async fn get(&self, id: &str) -> Result<Bot, Error> {
        self.request(Method::GET, &format!("/{id}"), None, Some(id))
            .await
    }

    pub(super) async fn monitor(&self, initial: &Bot, admit: Sender<()>) -> Result<Stop, Error> {
        let wait = Instant::now() + Duration::from_secs(WAIT_SECONDS);
        let mut joined = false;
        let mut current;
        let mut bot = initial;
        loop {
            if let Some(outcome) = bot.finished() {
                return Ok(Stop::Finished(outcome));
            }
            match bot.state.as_str() {
                "ready" | "joining" | "waiting_room" if !joined && Instant::now() < wait => {}
                "joined_not_recording" | "joined_recording" => {
                    if !joined {
                        admit.try_send(()).map_err(|_| Error::Closed)?;
                        joined = true;
                    }
                }
                "leaving" | "post_processing" => return Ok(Stop::Leaving),
                _ => return Err(Error::Interrupted),
            }
            sleep(Duration::from_secs(1)).await;
            current = self.get(&initial.id).await?;
            bot = &current;
        }
    }

    pub(super) async fn confirm(&self, id: &str) -> Result<End, Error> {
        timeout(Duration::from_secs(6), async {
            loop {
                let bot = self.get(id).await.map_err(|_| Error::Departure)?;
                if let Some(outcome) = bot.finished() {
                    return Ok(outcome);
                }
                if !matches!(bot.state.as_str(), "leaving" | "post_processing") {
                    return Err(Error::Departure);
                }
                sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .map_err(|_| Error::Departure)?
    }

    pub(super) async fn leave(&self, id: &str) -> Result<End, Error> {
        if let Ok(bot) = self
            .request(Method::POST, &format!("/{id}/leave"), None, Some(id))
            .await
            && let Some(outcome) = bot.finished()
        {
            return Ok(outcome);
        }
        self.confirm(id).await
    }
}
