use async_channel::{Receiver, Sender};
use compio::net::TcpListener;
use compio::time::timeout;
use futures_util::{FutureExt, select_biased};
use ring::digest::{SHA256, digest};
use std::net::Ipv4Addr;
use std::time::Duration;
use url::Url;

mod api;
mod audio;
#[cfg(test)]
pub(super) mod tests;

#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    base_url: String,
    authorization: http::HeaderValue,
    callback_url: Url,
    callback_port: u16,
}

impl Config {
    pub fn new(base_url: String, api_key: String, callback_url: String) -> Result<Self, Error> {
        let base_url = base_url.strip_suffix('/').unwrap_or(&base_url);
        let port = base_url
            .strip_prefix("http://127.0.0.1:")
            .and_then(|port| port.parse::<u16>().ok())
            .filter(|&port| port != 0)
            .ok_or(Error::Configuration)?;
        if base_url != format!("http://127.0.0.1:{port}")
            || !(1..=512).contains(&api_key.len())
            || !api_key.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Error::Configuration);
        }
        let mut authorization = http::HeaderValue::from_str(&format!("Token {api_key}"))
            .map_err(|_| Error::Configuration)?;
        authorization.set_sensitive(true);
        let callback = Url::parse(&callback_url).map_err(|_| Error::Configuration)?;
        if callback.scheme() != "wss"
            || callback.host().is_none()
            || !callback.username().is_empty()
            || callback.password().is_some()
            || callback.query().is_some()
            || callback.fragment().is_some()
            || callback.port() == Some(0)
            || callback_url.len() > 1024
            || callback.as_str().trim_end_matches('/') != callback_url.trim_end_matches('/')
            || !callback.path().bytes().all(|b| b == b'/' || identifier(b))
        {
            return Err(Error::Configuration);
        }
        Ok(Self {
            base_url: base_url.to_owned(),
            authorization,
            callback_url: callback,
            callback_port: 8788,
        })
    }

    pub fn with_callback_port(mut self, port: u16) -> Result<Self, Error> {
        if port == 0 {
            return Err(Error::Configuration);
        }
        self.callback_port = port;
        Ok(self)
    }
}

pub enum Command {
    Play { generation: u64, pcm: Vec<i16> },
    Drain { generation: u64 },
    Clear { generation: u64 },
    Leave,
}

pub enum Event {
    Waiting,
    Admitted,
    Audio(Vec<i16>),
    Drained { generation: u64 },
    Denied,
    Left,
    Failed,
}

pub async fn run(
    config: Config,
    meet_url: String,
    deduplication_key: String,
    commands: Receiver<Command>,
    events: Sender<Event>,
    released: Sender<()>,
) -> Result<(), Error> {
    let cancel = commands.clone();
    let task = compio::runtime::spawn(async move {
        let mut outstanding = false;
        let outcome = session(
            config,
            &meet_url,
            &deduplication_key,
            commands,
            &events,
            &mut outstanding,
        )
        .await;
        let proof = if outstanding {
            Ok(())
        } else {
            released.try_send(()).map_err(|_| Error::Closed)
        };
        let (terminal, result) = match outcome {
            Ok(End::Left) => (Event::Left, Ok(())),
            Ok(End::Denied) => (Event::Denied, Ok(())),
            Ok(End::Failed) => (Event::Failed, Err(Error::Interrupted)),
            Err(error) => (Event::Failed, Err(error)),
        };
        let delivery = timeout(Duration::from_millis(500), events.send(terminal))
            .await
            .map_err(|_| Error::Backpressure)
            .and_then(|result| result.map_err(|_| Error::Closed));
        result.and(proof).and(delivery)
    });
    let mut guard = Driver {
        cancel,
        task: Some(task),
    };
    guard
        .task
        .as_mut()
        .ok_or(Error::Closed)?
        .await
        .map_err(|_| Error::Interrupted)?
}

struct Driver {
    cancel: Receiver<Command>,
    task: Option<compio::runtime::JoinHandle<Result<(), Error>>>,
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.cancel.close();
        if let Some(task) = self.task.take() {
            task.detach();
        }
    }
}

pub fn meet_url(input: &str) -> Option<String> {
    ycoding_schema::meeting::meet_code(input).map(|code| format!("https://meet.google.com/{code}"))
}

pub(crate) fn identity(config: &Config, meeting: &str, key: &str) -> String {
    let canonical = meet_url(meeting).unwrap_or_default();
    let scope = format!(
        "ycoding-meeting-attempt-v1\n{}\n{canonical}\n{key}",
        config.base_url
    );
    digest(&SHA256, scope.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) async fn departed(config: &Config, key: &str, expected: &str) -> Result<(), Error> {
    if !valid_key(key)
        || expected.len() != 64
        || !expected
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::Identity);
    }
    let config = config.clone();
    let key = key.to_owned();
    let expected = expected.to_owned();
    compio::runtime::spawn(async move { api::departed(&config, &key, &expected).await })
        .await
        .map_err(|_| Error::Interrupted)?
}

fn valid_key(key: &str) -> bool {
    (1..=128).contains(&key.len()) && key.bytes().all(identifier)
}

fn identifier(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("Invalid private meeting connector configuration")]
    Configuration,
    #[error("Invalid meeting or attempt identifier")]
    InvalidMeeting,
    #[error("Meeting connector API unavailable")]
    Api,
    #[error("Meeting connector response did not match the requested bot")]
    Identity,
    #[error("Meeting connector could not confirm departure")]
    Departure,
    #[error("Meeting connector stopped unexpectedly")]
    Interrupted,
    #[error("Meeting audio channel unavailable")]
    Audio,
    #[error("Meeting audio queue full")]
    Backpressure,
    #[error("Meeting coordinator disconnected")]
    Closed,
}

const LEASE_SECONDS: u64 = 3600;
const WAIT_SECONDS: u64 = 120;

#[derive(Clone, Copy)]
enum End {
    Left,
    Denied,
    Failed,
}

enum Stop {
    Finished(End),
    Leave,
    Leaving,
}

async fn session(
    config: Config,
    meeting: &str,
    key: &str,
    commands: Receiver<Command>,
    events: &Sender<Event>,
    outstanding: &mut bool,
) -> Result<End, Error> {
    let url = meet_url(meeting).ok_or(Error::InvalidMeeting)?;
    if !valid_key(key) {
        return Err(Error::InvalidMeeting);
    }
    if commands.capacity().is_none() || events.capacity().is_none() {
        return Err(Error::Configuration);
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, config.callback_port))
        .await
        .map_err(|_| Error::Audio)?;
    let api = api::Api::new(&config, &url, key)?;
    let mut playback = audio::Playback::default();
    if commands.is_closed() || events.is_closed() {
        return Err(Error::Closed);
    }
    let bot = match api.find().await? {
        Some(bot) => bot,
        None => {
            while let Ok(command) = commands.try_recv() {
                if playback.batch(command, &commands, false)? {
                    return Ok(End::Left);
                }
            }
            if commands.is_closed() || events.is_closed() {
                return Err(Error::Closed);
            }
            *outstanding = true;
            api.create().await?
        }
    };
    if let Some(outcome) = bot.finished() {
        *outstanding = false;
        return Ok(outcome);
    }
    *outstanding = true;
    let (admit, admitted) = async_channel::bounded(1);
    let result = async {
        emit(events, Event::Waiting)?;
        let media = audio::serve(
            listener,
            &api.callback,
            &bot.id,
            admitted,
            commands,
            events,
            playback,
        );
        select_biased! {
            _ = events.closed().fuse() => Err(Error::Closed),
            outcome = api.monitor(&bot, admit).fuse() => outcome,
            leave = media.fuse() => leave.map(|()| Stop::Leave),
        }
    };
    let outcome = match timeout(Duration::from_secs(LEASE_SECONDS), result)
        .await
        .unwrap_or(Err(Error::Interrupted))
    {
        Ok(Stop::Finished(outcome)) => Ok(outcome),
        Ok(Stop::Leaving) => Ok(api.confirm(&bot.id).await?),
        Ok(Stop::Leave) => Ok(api.leave(&bot.id).await?),
        Err(error) => {
            api.leave(&bot.id).await?;
            Err(error)
        }
    };
    *outstanding = false;
    outcome
}

fn emit(events: &Sender<Event>, event: Event) -> Result<(), Error> {
    events.try_send(event).map_err(|err| {
        if err.is_closed() {
            Error::Closed
        } else {
            Error::Backpressure
        }
    })
}
