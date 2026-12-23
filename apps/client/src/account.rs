use std::{
    fmt,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use compio::{
    BufResult,
    io::{AsyncRead, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use serde::Deserialize;
use url::Url;

pub const DEFAULT_RELAY: &str = "https://ycoding.althenia.app";
const SERVICE: &str = "app.ycoding.account";
const COOKIE: &str = "yc_session=";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(2);
const REQUEST_HEAD_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    SignedOut,
    Cancelled,
    Expired,
    Offline,
    Refused(String),
    InvalidRelay,
    Storage(String),
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SignedOut => formatter.write_str("Signed out. Sign in to continue."),
            Self::Cancelled => formatter.write_str("Sign-in was cancelled in the browser."),
            Self::Expired => formatter.write_str("Sign-in expired. Start it again."),
            Self::Offline => formatter.write_str("The relay could not be reached."),
            Self::Refused(message) => formatter.write_str(message),
            Self::InvalidRelay => formatter.write_str("The relay address must use HTTPS."),
            Self::Storage(message) => {
                write!(formatter, "The sign-in could not be stored: {message}")
            }
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceState {
    Online,
    Offline,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub alias: Option<String>,
    pub state: DeviceState,
    pub created_at: u64,
    pub last_seen_at: Option<u64>,
    pub revoked_at: Option<u64>,
}

impl Device {
    pub fn display_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overview {
    pub account: String,
    pub session_expires_at: u64,
    pub devices: Vec<Device>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceBody {
    id: String,
    name: String,
    alias: Option<String>,
    status: String,
    online: bool,
    created_at: u64,
    last_seen_at: Option<u64>,
    revoked_at: Option<u64>,
}

#[derive(Deserialize)]
struct UserBody {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionBody {
    expires_at: u64,
}

#[derive(Deserialize)]
struct MeBody {
    user: UserBody,
    session: SessionBody,
    devices: Vec<DeviceBody>,
}

#[derive(Debug, Clone)]
enum Store {
    Keychain(String),
    File(PathBuf),
}

impl Store {
    fn read(&self) -> Result<Option<String>, Error> {
        match self {
            Self::Keychain(account) => {
                let output = security(
                    &["find-generic-password", "-s", SERVICE, "-a", account, "-w"],
                    None,
                )?;
                if output.status.code() == Some(44) {
                    return Ok(None);
                }
                if !output.status.success() {
                    return Err(Error::Storage("the Keychain refused the read".into()));
                }
                Ok(Some(String::from_utf8_lossy(&output.stdout).trim().into()))
            }
            Self::File(path) => match std::fs::read_to_string(path) {
                Ok(token) => Ok(Some(token.trim().into())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(Error::Storage(error.to_string())),
            },
        }
    }

    fn write(&self, token: &str) -> Result<(), Error> {
        match self {
            Self::Keychain(account) => {
                let command = format!(
                    "add-generic-password -s \"{SERVICE}\" -a \"{account}\" -U -w \"{token}\"\n"
                );
                if security(&["-i"], Some(command.as_bytes()))?
                    .status
                    .success()
                    && self.read()?.as_deref() == Some(token)
                {
                    return Ok(());
                }
                Err(Error::Storage("the Keychain refused the write".into()))
            }
            Self::File(path) => {
                write_private(path, token).map_err(|error| Error::Storage(error.to_string()))
            }
        }
    }

    fn delete(&self) -> Result<(), Error> {
        match self {
            Self::Keychain(account) => {
                let output = security(
                    &["delete-generic-password", "-s", SERVICE, "-a", account],
                    None,
                )?;
                if output.status.success() || output.status.code() == Some(44) {
                    return Ok(());
                }
                Err(Error::Storage("the Keychain refused the removal".into()))
            }
            Self::File(path) => match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(Error::Storage(error.to_string())),
            },
        }
    }
}

fn security(arguments: &[&str], input: Option<&[u8]>) -> Result<std::process::Output, Error> {
    let failed = |error: std::io::Error| Error::Storage(error.to_string());
    let mut child = Command::new("/usr/bin/security")
        .args(arguments)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(failed)?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(input).map_err(failed)?;
    }
    child.wait_with_output().map_err(failed)
}

fn write_private(path: &Path, token: &str) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(token.as_bytes())?;
    file.persist(path)?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Account {
    app: String,
    relay: Url,
    store: Store,
}

impl Account {
    pub fn new(app: &str, relay: &str, directory: &Path) -> Result<Self, Error> {
        let keychain = cfg!(target_os = "macos")
            && std::env::home_dir().is_some_and(|home| home.join("Library/Keychains").is_dir());
        let mut account = Self::file_backed(app, relay, directory)?;
        if keychain {
            account.store = Store::Keychain(format!(
                "{} {}",
                account.app,
                account.relay.origin().ascii_serialization()
            ));
        }
        Ok(account)
    }

    pub fn file_backed(app: &str, relay: &str, directory: &Path) -> Result<Self, Error> {
        let relay = Url::parse(relay).map_err(|_| Error::InvalidRelay)?;
        let loopback = matches!(relay.host_str(), Some("127.0.0.1" | "localhost"));
        if relay.scheme() != "https" && !(relay.scheme() == "http" && loopback) {
            return Err(Error::InvalidRelay);
        }
        if app.is_empty() || !app.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(Error::Refused("The app name is not valid.".into()));
        }
        let key = encode(
            &digest(&SHA256, relay.origin().ascii_serialization().as_bytes()).as_ref()[..12],
        );
        Ok(Self {
            app: app.into(),
            store: Store::File(directory.join(format!("account-{app}-{key}"))),
            relay,
        })
    }

    async fn stored(&self) -> Result<Option<String>, Error> {
        let store = self.store.clone();
        blocking(move || store.read()).await
    }

    async fn forget_session(&self) -> Result<(), Error> {
        let store = self.store.clone();
        blocking(move || store.delete()).await
    }

    fn url(&self, path: &str) -> Result<Url, Error> {
        self.relay.join(path).map_err(|_| Error::InvalidRelay)
    }

    pub async fn signed_in(&self) -> Result<bool, Error> {
        Ok(self.stored().await?.is_some())
    }

    async fn lacks_sign_in(&self) -> Result<bool, Error> {
        let request = client(&self.relay)?
            .get(self.url("/api/auth/native/authorize")?)
            .map_err(|_| Error::InvalidRelay)?;
        Ok(matches!(
            compio::time::timeout(REQUEST_TIMEOUT, request.send()).await,
            Ok(Ok(response)) if response.status().as_u16() == 404
        ))
    }

    pub async fn begin_sign_in(&self, host: &str) -> Result<SignIn, Error> {
        if self.lacks_sign_in().await? {
            return Err(Error::Refused(
                "This relay does not support signing in from the app yet. Update the relay, then sign in again."
                    .into(),
            ));
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| Error::Refused("Could not listen for the browser's reply.".into()))?;
        let port = listener
            .local_addr()
            .map_err(|_| Error::Refused("Could not listen for the browser's reply.".into()))?
            .port();
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let verifier = random()?;
        let state = random()?;
        let host: String = host
            .chars()
            .filter(|character| !character.is_control())
            .take(64)
            .collect();
        let mut url = self.url("/api/auth/native/authorize")?;
        url.query_pairs_mut()
            .append_pair("app", &self.app)
            .append_pair(
                "host",
                if host.is_empty() {
                    "this computer"
                } else {
                    &host
                },
            )
            .append_pair("redirect_uri", &redirect)
            .append_pair("state", &state)
            .append_pair(
                "code_challenge",
                &encode(digest(&SHA256, verifier.as_bytes()).as_ref()),
            );
        Ok(SignIn {
            account: self.clone(),
            listener,
            redirect,
            verifier,
            state,
            url: url.into(),
        })
    }

    pub async fn sign_out(&self) -> Result<(), Error> {
        match self.call(Method::Post, "/api/auth/logout", None).await {
            Ok(_) | Err(Error::SignedOut) => self.forget_session().await,
            Err(error) => Err(error),
        }
    }

    pub async fn overview(&self) -> Result<Overview, Error> {
        let body = self.call(Method::Get, "/api/me?relay=5", None).await?;
        let me: MeBody = serde_json::from_slice(&body)
            .map_err(|_| Error::Refused("The relay sent an unreadable reply.".into()))?;
        Ok(Overview {
            account: me.user.id,
            session_expires_at: me.session.expires_at,
            devices: me
                .devices
                .into_iter()
                .map(|device| Device {
                    state: match (device.status.as_str(), device.online) {
                        ("active", true) => DeviceState::Online,
                        ("active", false) => DeviceState::Offline,
                        _ => DeviceState::Revoked,
                    },
                    id: device.id,
                    name: device.name,
                    alias: device.alias,
                    created_at: device.created_at,
                    last_seen_at: device.last_seen_at,
                    revoked_at: device.revoked_at,
                })
                .collect(),
        })
    }

    pub async fn rename(&self, device: &str, alias: Option<&str>) -> Result<(), Error> {
        let path = format!("/api/devices/{}/alias", identifier(device)?);
        self.call(
            Method::Patch,
            &path,
            Some(serde_json::json!({ "alias": alias })),
        )
        .await
        .map(drop)
    }

    pub async fn revoke(&self, device: &str) -> Result<(), Error> {
        let path = format!("/api/devices/{}/revoke", identifier(device)?);
        self.call(Method::Post, &path, None).await.map(drop)
    }

    pub async fn forget(&self, device: &str) -> Result<(), Error> {
        let path = format!("/api/devices/{}", identifier(device)?);
        self.call(Method::Delete, &path, None).await.map(drop)
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<Vec<u8>, Error> {
        let token = self.stored().await?.ok_or(Error::SignedOut)?;
        let client = client(&self.relay)?;
        let url = self.url(path)?;
        let request = match method {
            Method::Get => client.get(url),
            Method::Post => client.post(url),
            Method::Patch => client.patch(url),
            Method::Delete => client.delete(url),
        }
        .and_then(|request| request.header("cookie", format!("{COOKIE}{token}")))
        .and_then(|request| request.header("origin", self.relay.origin().ascii_serialization()))
        .and_then(|request| match &body {
            Some(body) => request.json(body),
            None => Ok(request),
        })
        .map_err(|_| Error::InvalidRelay)?;
        let response = compio::time::timeout(REQUEST_TIMEOUT, request.send())
            .await
            .map_err(|_| Error::Offline)?
            .map_err(|_| Error::Offline)?;
        let status = response.status();
        let body = compio::time::timeout(REQUEST_TIMEOUT, response.bytes())
            .await
            .map_err(|_| Error::Offline)?
            .map_err(|_| Error::Offline)?;
        if status.as_u16() == 401 {
            self.forget_session().await?;
            return Err(Error::SignedOut);
        }
        if !status.is_success() {
            return Err(refusal(status.as_u16(), &body));
        }
        Ok(body.to_vec())
    }

    async fn redeem(&self, code: &str, verifier: &str, redirect: &str) -> Result<(), Error> {
        let request = client(&self.relay)?
            .post(self.url("/api/auth/native/token")?)
            .and_then(|request| request.header("origin", self.relay.origin().ascii_serialization()))
            .and_then(|request| {
                request.json(&serde_json::json!({
                    "code": code,
                    "verifier": verifier,
                    "redirectUri": redirect,
                }))
            })
            .map_err(|_| Error::InvalidRelay)?;
        let response = compio::time::timeout(REQUEST_TIMEOUT, request.send())
            .await
            .map_err(|_| Error::Offline)?
            .map_err(|_| Error::Offline)?;
        let status = response.status().as_u16();
        if status == 410 {
            return Err(Error::Expired);
        }
        let token = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find_map(|value| value.strip_prefix(COOKIE))
            .and_then(|value| value.split(';').next())
            .filter(|token| identifier(token).is_ok())
            .map(str::to_owned);
        let Some(token) = token.filter(|_| status == 204) else {
            return Err(Error::Refused("The relay refused the sign-in code.".into()));
        };
        let store = self.store.clone();
        blocking(move || store.write(&token)).await
    }
}

#[derive(Debug, Clone, Copy)]
enum Method {
    Get,
    Post,
    Patch,
    Delete,
}

pub struct SignIn {
    account: Account,
    listener: TcpListener,
    redirect: String,
    verifier: String,
    state: String,
    url: String,
}

impl SignIn {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub async fn finish(self) -> Result<(), Error> {
        compio::time::timeout(SIGN_IN_TIMEOUT, self.receive())
            .await
            .map_err(|_| Error::Expired)?
    }

    async fn receive(&self) -> Result<(), Error> {
        loop {
            let (mut stream, _) = self
                .listener
                .accept()
                .await
                .map_err(|_| Error::Refused("The browser's reply was lost.".into()))?;
            let Ok(Some(reply)) =
                compio::time::timeout(CALLBACK_TIMEOUT, callback(&mut stream)).await
            else {
                respond(&mut stream, "404 Not Found", "Not found.").await;
                continue;
            };
            let value = |name: &str| {
                reply
                    .query_pairs()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.into_owned())
            };
            if value("state").as_deref() != Some(self.state.as_str()) {
                respond(&mut stream, "404 Not Found", "Not found.").await;
                continue;
            }
            let outcome = match value("code") {
                Some(code) => {
                    self.account
                        .redeem(&code, &self.verifier, &self.redirect)
                        .await
                }
                None => Err(Error::Cancelled),
            };
            let message = match &outcome {
                Ok(()) => "Signed in. Return to YCoding.".to_owned(),
                Err(error) => error.to_string(),
            };
            respond(&mut stream, "200 OK", &message).await;
            return outcome;
        }
    }
}

async fn callback(stream: &mut TcpStream) -> Option<Url> {
    let mut head = Vec::new();
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        let BufResult(read, chunk) = stream.read(Vec::with_capacity(1024)).await;
        if read.ok()? == 0 || head.len() + chunk.len() > REQUEST_HEAD_BYTES {
            return None;
        }
        head.extend_from_slice(&chunk);
    }
    let target = std::str::from_utf8(&head)
        .ok()?
        .strip_prefix("GET ")?
        .split(' ')
        .next()?;
    Url::parse("http://127.0.0.1")
        .ok()?
        .join(target)
        .ok()
        .filter(|url| url.path() == "/callback")
}

async fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/plain; charset=utf-8\r\ncache-control: no-store\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{message}",
        message.len()
    );
    let _ = stream.write_all(response.into_bytes()).await;
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    compio::runtime::spawn_blocking(work)
        .await
        .map_err(|_| Error::Storage("the storage task stopped".into()))?
}

fn client(relay: &Url) -> Result<cyper::Client, Error> {
    let _ = compio::rustls::crypto::ring::default_provider().install_default();
    let builder = cyper::Client::builder()
        .use_rustls_default()
        .redirect(cyper::redirect::Policy::none());
    let loopback = relay.scheme() == "http";
    if loopback {
        builder.no_proxy()
    } else {
        builder
    }
    .build()
    .map_err(|_| Error::Offline)
}

fn refusal(status: u16, body: &[u8]) -> Error {
    let message = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|body| Some(body.get("error")?.get("message")?.as_str()?.to_owned()));
    Error::Refused(message.unwrap_or_else(|| format!("The relay answered {status}.")))
}

fn identifier(value: &str) -> Result<&str, Error> {
    let valid = !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    valid
        .then_some(value)
        .ok_or_else(|| Error::Refused("That device is not available.".into()))
}

fn random() -> Result<String, Error> {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Refused("Could not create a sign-in secret.".into()))?;
    Ok(encode(&bytes))
}

fn encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    bytes
        .chunks(3)
        .flat_map(|chunk| {
            let block = chunk.iter().enumerate().fold(0u32, |block, (index, byte)| {
                block | u32::from(*byte) << (16 - 8 * index)
            });
            (0..=chunk.len())
                .map(move |index| ALPHABET[(block >> (18 - 6 * index) & 63) as usize] as char)
        })
        .collect()
}
