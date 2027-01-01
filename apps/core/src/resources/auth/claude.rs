use super::{Client, Error, Status, base64, now, oauth_secret};
use crate::{exec::TaskHandle, resources::credential};
use futures_util::FutureExt;
use icu_normalizer::ComposingNormalizer;
use ring::digest;
use see::sync as watch;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use ycoding_schema::LosslessString;
use ycoding_store::resources::Secret;

mod adapter;
mod cli;
pub(crate) mod sdk;
mod stream;

pub use cli::CliProfilePreflight;

#[derive(Clone, PartialEq)]
pub struct Credentials {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    pub subscription_type: Option<String>,
}
impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClaudeCredentials([redacted])")
    }
}
impl Credentials {
    pub fn parse(raw: &str) -> Option<Self> {
        let parsed: Value = serde_json::from_str(raw).ok()?;
        let value = parsed
            .get("claudeAiOauth")
            .filter(|value| value.is_object())
            .unwrap_or(&parsed);
        Some(Self {
            access_token: value
                .get("accessToken")?
                .as_str()
                .filter(|value| !value.trim().is_empty())?
                .into(),
            refresh_token: value.get("refreshToken")?.as_str()?.into(),
            expires_at: value.get("expiresAt")?.as_f64()?.trunc() as i64,
            subscription_type: value
                .get("subscriptionType")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
    fn fresh(&self, time: i64) -> bool {
        self.expires_at > time.saturating_add(60_000)
    }
    fn replaced(&self, previous: &Self) -> bool {
        self.access_token != previous.access_token || self.refresh_token != previous.refresh_token
    }
}

#[derive(Clone)]
pub struct Account {
    pub label: String,
    pub source: String,
    pub credentials: Credentials,
}
impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClaudeAccount([redacted])")
    }
}

pub const PROVIDER_ID: &str = "anthropic";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Route {
    #[default]
    OAuth,
    Acp,
}

impl Route {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "oauth" => Some(Self::OAuth),
            "acp" => Some(Self::Acp),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::Acp => "acp",
        }
    }
}

pub const CLI_REQUIRED: &str = "Claude Code execution requires the standalone Claude Agent ACP adapter and the Claude CLI for the selected profile";

pub fn profile_directory(root: &Path, source: &str) -> Result<PathBuf, Error> {
    if !root.is_absolute() || !valid_source(source) {
        return Err(Error::Rejected);
    }
    let mut path = PathBuf::new();
    for component in root.components() {
        match component {
            std::path::Component::ParentDir => {
                path.pop();
            }
            std::path::Component::CurDir => {}
            component => path.push(component),
        }
    }
    Ok(path.join(source))
}

pub fn keychain_service(directory: &Path) -> Result<String, Error> {
    if !directory.is_absolute() {
        return Err(Error::Rejected);
    }
    let text = directory.to_str().ok_or(Error::Rejected)?;
    let normalized = ComposingNormalizer::new_nfc().normalize(text);
    let hash = digest::digest(&digest::SHA256, normalized.as_bytes());
    Ok(format!(
        "Claude Code-credentials-{}",
        hash.as_ref()[..4]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

fn valid_source(source: &str) -> bool {
    let bytes = source.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

fn slug(label: &str) -> String {
    let mut name = String::new();
    for value in label.chars() {
        if value.is_ascii_alphanumeric() {
            name.push(value.to_ascii_lowercase());
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    name.truncate(48);
    name.trim_end_matches('-').to_owned()
}

/// Directory name of the managed profile that signs in under `label`.
///
/// The name is the label's lowercase slug, so the folder identifies its profile on
/// disk. A name that another credential already uses gets the next free `-N` suffix;
/// a label without any ASCII letters or digits falls back to `claude`.
pub fn profile_name(label: Option<&str>, taken: &[String]) -> String {
    let base = Some(slug(label.unwrap_or_default()))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "claude".into());
    std::iter::once(base.clone())
        .chain((2..).map(|index| format!("{base}-{index}")))
        .find(|name| !taken.contains(name))
        .expect("an unbounded suffix sequence has a free name")
}

pub fn credential_source(value: &ycoding_schema::credential::Value) -> Option<&str> {
    let ycoding_schema::credential::Value::OAuth(value) = value else {
        return None;
    };
    let metadata = value.metadata.as_ref()?;
    let source = value.access.as_str()?;
    (value.method_id.as_lossless().as_str() == Some("claude-code")
        && metadata.get(&"authKind".into())
            == Some(&ycoding_schema::JsonValue::String("claude-code".into()))
        && metadata.get(&"managed".into()) == Some(&ycoding_schema::JsonValue::Bool(true))
        && metadata.get(&"requiresLogin".into()) != Some(&ycoding_schema::JsonValue::Bool(true))
        && metadata.get(&"source".into())
            == Some(&ycoding_schema::JsonValue::String(value.access.clone()))
        && value.expires.get() == 9_007_199_254_740_991
        && valid_source(source))
    .then_some(source)
}

type KeychainFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;
pub trait Keychain: Send + Sync {
    fn read<'a>(&'a self, service: &'a str) -> KeychainFuture<'a, Option<String>>;
    fn write<'a>(&'a self, service: &'a str, raw: &'a str) -> KeychainFuture<'a, bool>;
    fn delete<'a>(&'a self, service: &'a str) -> KeychainFuture<'a, bool>;
}
pub struct SystemKeychain;
impl Keychain for SystemKeychain {
    fn read<'a>(&'a self, service: &'a str) -> KeychainFuture<'a, Option<String>> {
        Box::pin(async move {
            let output = security(&["find-generic-password", "-s", service, "-w"], None).await?;
            if output.status.code() == Some(44) {
                return Ok(None);
            }
            if !output.status.success() {
                return Err(Error::Rejected);
            }
            Ok(Some(String::from_utf8_lossy(&output.stdout).trim().into()))
        })
    }
    fn write<'a>(&'a self, service: &'a str, raw: &'a str) -> KeychainFuture<'a, bool> {
        Box::pin(async move {
            let output = security(&["find-generic-password", "-s", service], None).await;
            let Ok(output) = output else {
                return Ok(false);
            };
            let text = String::from_utf8_lossy(&output.stdout);
            let Some(account) = text
                .split("\"acct\"<blob>=\"")
                .nth(1)
                .and_then(|value| value.split('"').next())
                .filter(|value| !value.is_empty())
            else {
                return Ok(false);
            };
            let input = keychain_update(service, account, raw);
            Ok(security(&["-i"], Some(input.as_bytes()))
                .await
                .is_ok_and(|output| output.status.success()))
        })
    }
    fn delete<'a>(&'a self, service: &'a str) -> KeychainFuture<'a, bool> {
        Box::pin(async move {
            Ok(security(&["delete-generic-password", "-s", service], None)
                .await
                .is_ok_and(|output| output.status.success()))
        })
    }
}
pub fn keychain_update(service: &str, account: &str, value: &str) -> String {
    let quote = |value: &str| format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
    format!(
        "add-generic-password -s {} -a {} -U -X {}\n",
        quote(service),
        quote(account),
        value
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}
async fn security(args: &[&str], input: Option<&[u8]>) -> Result<std::process::Output, Error> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let input = input.map(|bytes| bytes.to_vec());
    crate::exec::timeout(
        Duration::from_secs(2),
        crate::exec::spawn_local(async move {
            use compio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
            let mut command = compio::process::Command::new("/usr/bin/security");
            command.args(&args);
            let _ = command.stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
            let _ = command.stdout(Stdio::piped());
            let _ = command.stderr(Stdio::null());
            let mut child = crate::platform::process::tree::Owned::new(
                command.spawn().map_err(|_| Error::Rejected)?,
                false,
            );
            if let Some(input) = input {
                let mut stdin = child.stdin.take().ok_or(Error::Rejected)?;
                stdin
                    .write_all(input)
                    .await
                    .0
                    .map_err(|_| Error::Rejected)?;
                stdin.flush().await.map_err(|_| Error::Rejected)?;
            }
            let mut stdout = child.stdout.take().ok_or(Error::Rejected)?;
            let compio::BufResult(res, stdout) = stdout.read_to_end(Vec::new()).await;
            res.map_err(|_| Error::Rejected)?;
            let status = child.wait().await.map_err(|_| Error::Rejected)?;
            Ok(std::process::Output {
                status,
                stdout,
                stderr: Vec::new(),
            })
        }),
    )
    .await
    .map_err(|_| Error::Rejected)?
    .map_err(|_| Error::Rejected)?
}

#[derive(Clone)]
pub struct Source {
    root: PathBuf,
    keychain: Option<Arc<dyn Keychain>>,
    discarding: Arc<Mutex<BTreeSet<String>>>,
}
impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClaudeSource([redacted])")
    }
}
impl Source {
    pub fn new(root: PathBuf, keychain: Option<Arc<dyn Keychain>>) -> Result<Self, Error> {
        if !root.is_absolute() {
            return Err(Error::Rejected);
        }
        Ok(Self {
            root,
            keychain,
            discarding: Arc::default(),
        })
    }
    pub fn system(root: PathBuf) -> Result<Self, Error> {
        Self::new(
            root,
            if cfg!(target_os = "macos") {
                Some(Arc::new(SystemKeychain))
            } else {
                None
            },
        )
    }
    /// Check the managed profile selected by a stored Anthropic credential.
    ///
    /// A successful receipt verifies CLI status and directory routing only.
    /// Model/effort support and identity after relogin require separate evidence.
    pub async fn probe_cli_profile(
        &self,
        stored: &super::super::credential::Info,
        executable: &Path,
    ) -> Result<CliProfilePreflight, Error> {
        self.cli_binding(stored, executable)
            .await
            .map(|(_, _, receipt)| receipt)
    }

    async fn cli_binding(
        &self,
        stored: &super::super::credential::Info,
        executable: &Path,
    ) -> Result<(PathBuf, PathBuf, CliProfilePreflight), Error> {
        if stored.integration_id().as_str() != Some("anthropic") {
            return Err(Error::Rejected);
        }
        if !executable.is_absolute() {
            return Err(Error::ClaudeCliMissing);
        }
        let credential = stored.secret().domain().map_err(|_| Error::Rejected)?;
        let source = credential_source(&credential).ok_or(Error::Rejected)?;
        let root = crate::exec::fs::canonicalize(&self.root)
            .await
            .map_err(|_| Error::ClaudeCliProfileUnavailable)?;
        let directory = profile_directory(&root, source)?;
        let executable = crate::exec::fs::canonicalize(executable)
            .await
            .map_err(|_| Error::ClaudeCliMissing)?;
        let receipt = cli::probe(&executable, &directory).await?;
        Ok((directory, executable, receipt))
    }

    /// Delete a managed profile: its keychain item (best effort) and its directory.
    pub async fn discard(&self, source: &str) -> Result<(), Error> {
        let root = match crate::exec::fs::canonicalize(&self.root).await {
            Ok(root) => root,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(Error::Rejected),
        };
        let directory = profile_directory(&root, source)?;
        if let Some(keychain) = &self.keychain {
            let _ = keychain.delete(&keychain_service(&directory)?).await;
        }
        if entry(&directory, true).await? {
            crate::exec::fs::remove_dir_all(&directory)
                .await
                .map_err(|_| Error::Rejected)?;
        }
        Ok(())
    }

    async fn raw(&self, source: &str) -> Result<Option<String>, Error> {
        let directory = profile_directory(&self.root, source)?;
        if !entry(&directory, true).await? {
            return Ok(None);
        }
        if let Some(keychain) = &self.keychain {
            let raw = keychain.read(&keychain_service(&directory)?).await?;
            if raw.is_some() {
                return Ok(raw);
            }
        }
        let file = directory.join(".credentials.json");
        if !entry(&file, false).await? {
            return Ok(None);
        }
        let bytes = crate::exec::spawn_blocking(move || {
            use std::io::Read;
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            no_follow(&mut options);
            let mut file = options.open(file)?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(bytes)
        })
        .await
        .map_err(|_| Error::Rejected)?
        .map_err(|_| Error::Rejected)?;
        Ok(Some(String::from_utf8_lossy(&bytes).into()))
    }
    pub async fn read(&self, source: &str) -> Result<Option<Credentials>, Error> {
        if !valid_source(source) {
            return Ok(None);
        }
        Ok(self
            .raw(source)
            .await?
            .as_deref()
            .and_then(Credentials::parse))
    }
    pub async fn write(&self, source: &str, credentials: &Credentials) -> Result<bool, Error> {
        if !valid_source(source) {
            return Ok(false);
        }
        let Some(raw) = self.raw(source).await? else {
            return Ok(false);
        };
        if Credentials::parse(&raw).is_none() {
            return Ok(false);
        }
        let mut parsed: Value = serde_json::from_str(&raw).map_err(|_| Error::Rejected)?;
        let target = if parsed.get("claudeAiOauth").is_some_and(Value::is_object) {
            parsed.get_mut("claudeAiOauth").ok_or(Error::Rejected)?
        } else {
            &mut parsed
        };
        target["accessToken"] = credentials.access_token.clone().into();
        target["refreshToken"] = credentials.refresh_token.clone().into();
        target["expiresAt"] = credentials.expires_at.into();
        let directory = profile_directory(&self.root, source)?;
        if let Some(keychain) = &self.keychain {
            let service = keychain_service(&directory)?;
            if keychain.read(&service).await?.is_some() {
                return keychain.write(&service, &parsed.to_string()).await;
            }
        }
        let file = directory.join(".credentials.json");
        if !entry(&file, false).await? {
            return Ok(false);
        }
        let encoded = parsed.to_string().into_bytes();
        let written = crate::exec::spawn_blocking(move || {
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true);
            no_follow(&mut options);
            let Ok(mut file) = options.open(file) else {
                return false;
            };
            if file.set_len(0).is_err() || file.write_all(&encoded).is_err() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if file
                    .set_permissions(std::fs::Permissions::from_mode(0o600))
                    .is_err()
                {
                    return false;
                }
            }
            true
        })
        .await
        .unwrap_or(false);
        Ok(written)
    }
    pub async fn list(&self) -> Result<Vec<Account>, Error> {
        let entries = match crate::exec::fs::read_dir_entries(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(Error::Rejected),
        };
        let mut found = Vec::new();
        for entry in entries {
            let Some(source) = entry
                .file_name()
                .to_str()
                .map(str::to_owned)
                .filter(|source| valid_source(source))
            else {
                continue;
            };
            if let Some(credentials) = self.read(&source).await? {
                found.push((source, credentials));
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        let labels: Vec<_> = found
            .iter()
            .map(|(_, credentials)| {
                credentials
                    .subscription_type
                    .as_ref()
                    .filter(|value| !value.is_empty())
                    .map_or_else(
                        || "Claude".into(),
                        |kind| {
                            let mut chars = kind.chars();
                            format!(
                                "Claude {}{}",
                                chars
                                    .next()
                                    .map(|value| value.to_uppercase().collect::<String>())
                                    .unwrap_or_default(),
                                chars.as_str()
                            )
                        },
                    )
            })
            .collect();
        let mut seen = BTreeMap::new();
        Ok(found
            .into_iter()
            .enumerate()
            .map(|(index, (source, credentials))| {
                let base = &labels[index];
                let count = seen.entry(base.clone()).or_insert(0);
                *count += 1;
                Account {
                    label: if labels.iter().filter(|value| *value == base).count() > 1 {
                        format!("{base} {count}")
                    } else {
                        base.clone()
                    },
                    source,
                    credentials,
                }
            })
            .collect())
    }
}
async fn entry(path: &Path, directory: bool) -> Result<bool, Error> {
    match crate::exec::fs::symlink_metadata(path).await {
        Ok(info) => Ok(!info.is_symlink()
            && if directory {
                info.is_dir()
            } else {
                info.is_file()
            }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Error::Rejected),
    }
}
fn no_follow(options: &mut std::fs::OpenOptions) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0x100);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0x20000);
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = options;
}

type Resolution = Result<Option<Credentials>, Error>;
struct State {
    closed: bool,
    cache: BTreeMap<String, (Credentials, i64)>,
    labels: BTreeMap<String, String>,
    pending: BTreeMap<String, watch::Receiver<Option<Resolution>>>,
    tasks: Vec<TaskHandle<()>>,
    discovery_errors: BTreeMap<LosslessString, (i64, String)>,
}
// Erase the nested ACP transport types so auto-trait checking on outer service graphs stays shallow.
#[derive(Clone)]
struct CachedSdk(Arc<dyn std::any::Any + Send + Sync>);

impl CachedSdk {
    fn new(sdk: sdk::Sdk) -> Self {
        Self(Arc::new(sdk))
    }

    fn get(&self) -> sdk::Sdk {
        self.0
            .downcast_ref::<sdk::Sdk>()
            .expect("cached Claude SDK type matches")
            .clone()
    }
}

struct Inner {
    source: Source,
    client: Client,
    state: Mutex<State>,
    cli_env: Mutex<Option<BTreeMap<String, String>>>,
    sdk: Mutex<Result<CachedSdk, &'static str>>,
}
#[derive(Clone)]
pub struct Store(Arc<Inner>);
impl Store {
    pub fn new(source: Source, client: Client) -> Self {
        Self(Arc::new(Inner {
            source,
            client,
            state: Mutex::new(State {
                closed: false,
                cache: BTreeMap::new(),
                labels: BTreeMap::new(),
                pending: BTreeMap::new(),
                tasks: Vec::new(),
                discovery_errors: BTreeMap::new(),
            }),
            cli_env: Mutex::new(None),
            sdk: Mutex::new(Err("Claude Agent ACP is not configured")),
        }))
    }
    pub async fn with_cli_environment(self, environment: &BTreeMap<String, String>) -> Self {
        if let Ok(mut guard) = self.0.cli_env.lock() {
            *guard = Some(environment.clone());
        }
        if let Ok(mut guard) = self.0.sdk.lock() {
            *guard = Err("Claude Agent ACP is not configured");
        }
        self
    }
    pub(crate) fn resolve_sdk(&self) -> Result<sdk::Sdk, &'static str> {
        if let Ok(guard) = self.0.sdk.lock()
            && let Ok(sdk) = guard.as_ref()
        {
            return Ok(sdk.get());
        }
        let environment = self.0.cli_env.lock().ok().and_then(|guard| guard.clone());
        let Some(environment) = environment else {
            return self
                .0
                .sdk
                .lock()
                .map(|guard| guard.as_ref().map(CachedSdk::get).map_err(|reason| *reason))
                .unwrap_or(Err("Claude Agent ACP is not configured"));
        };
        let located = sdk::Sdk::locate(&environment);
        if let Ok(mut guard) = self.0.sdk.lock() {
            if let Ok(existing) = guard.as_ref() {
                return Ok(existing.get());
            }
            *guard = located.clone().map(CachedSdk::new);
        }
        located
    }
    pub(crate) fn sdk(&self) -> Option<sdk::Sdk> {
        self.resolve_sdk().ok()
    }
    pub(crate) fn retain_discovery_errors(&self, saved: &[credential::Info]) {
        if let Ok(mut state) = self.0.state.lock() {
            state.discovery_errors.retain(|id, (generation, _)| {
                saved.iter().any(|selected| {
                    selected.id() == id && selected.account_generation() == *generation
                })
            });
        }
    }
    pub(crate) fn update_discovery_error(
        &self,
        selected: &credential::Info,
        error: Option<String>,
    ) {
        let Ok(mut state) = self.0.state.lock() else {
            return;
        };
        let id = selected.id();
        let generation = selected.account_generation();
        if state
            .discovery_errors
            .get(id)
            .is_some_and(|(previous, _)| *previous > generation)
        {
            return;
        }
        if let Some(message) = error {
            state
                .discovery_errors
                .insert(id.clone(), (generation, message));
        } else {
            state.discovery_errors.remove(id);
        }
    }
    pub(crate) fn discovery_error(&self, selected: &credential::Info) -> Option<String> {
        let state = self.0.state.lock().ok()?;
        let (generation, message) = state.discovery_errors.get(selected.id())?;
        (*generation == selected.account_generation()).then(|| message.clone())
    }
    pub(crate) fn cli_source(&self) -> &Source {
        &self.0.source
    }
    pub async fn accounts(&self, time: i64) -> Result<Vec<Account>, Error> {
        let accounts = self.0.source.list().await?;
        let mut state = self.0.state.lock().map_err(|_| Error::Closed)?;
        state.labels = accounts
            .iter()
            .map(|account| (account.source.clone(), account.label.clone()))
            .collect();
        state
            .cache
            .retain(|source, _| accounts.iter().any(|account| &account.source == source));
        for account in &accounts {
            if account.credentials.fresh(time) {
                state
                    .cache
                    .insert(account.source.clone(), (account.credentials.clone(), time));
            }
        }
        Ok(accounts)
    }
    pub async fn reload(&self, source: &str, time: i64) -> Resolution {
        let value = self
            .0
            .source
            .read(source)
            .await
            .ok()
            .flatten()
            .filter(|value| value.fresh(time));
        let mut state = self.0.state.lock().map_err(|_| Error::Closed)?;
        state.cache.remove(source);
        if let Some(value) = &value {
            state.cache.insert(source.into(), (value.clone(), time));
        }
        Ok(value)
    }
    pub async fn resolve(&self, source: &str, time: i64, force_refresh: bool) -> Resolution {
        let finished = self
            .0
            .state
            .lock()
            .map_err(|_| Error::Closed)?
            .tasks
            .extract_if(.., |task| task.is_finished())
            .collect();
        super::join_finished(finished).await?;
        let cached = self
            .0
            .state
            .lock()
            .map_err(|_| Error::Closed)?
            .cache
            .get(source)
            .cloned();
        if !force_refresh
            && let Some((credentials, cached_at)) = &cached
            && time - cached_at < 30_000
            && credentials.fresh(time)
        {
            return Ok(Some(credentials.clone()));
        }
        let current = match self.0.source.read(source).await {
            Ok(value) => value,
            Err(_) => cached.map(|(value, _)| value),
        };
        let Some(current) = current else {
            self.0
                .state
                .lock()
                .map_err(|_| Error::Closed)?
                .cache
                .remove(source);
            return Ok(None);
        };
        if !force_refresh && current.fresh(time) {
            self.0
                .state
                .lock()
                .map_err(|_| Error::Closed)?
                .cache
                .insert(source.into(), (current.clone(), time));
            return Ok(Some(current));
        }
        let key = base64(
            digest::digest(
                &digest::SHA256,
                serde_json::json!([
                    self.0.source.root,
                    source,
                    current.access_token,
                    current.refresh_token
                ])
                .to_string()
                .as_bytes(),
            )
            .as_ref(),
        );
        let mut receiver = {
            let mut state = self.0.state.lock().map_err(|_| Error::Closed)?;
            if state.closed {
                return Err(Error::Closed);
            }
            if let Some(receiver) = state.pending.get(&key) {
                receiver.clone()
            } else {
                let (sender, receiver) = watch::channel(None);
                state.pending.insert(key.clone(), receiver.clone());
                let store = self.clone();
                let source = source.to_owned();
                state.tasks.push(crate::exec::spawn(async move {
                    let result = store.refresh_current(&source, current, time).await;
                    if let Ok(Some(value)) = &result
                        && let Ok(mut state) = store.0.state.lock()
                    {
                        state.cache.insert(source.clone(), (value.clone(), time));
                    }
                    let _ = sender.send_replace(Some(result.clone()));
                    if result != Err(Error::UnknownOutcome)
                        && let Ok(mut state) = store.0.state.lock()
                    {
                        state.pending.remove(&key);
                    }
                }));
                receiver
            }
        };
        loop {
            if let Some(result) = receiver.borrow_and_update().clone() {
                return result;
            }
            if receiver.changed().await.is_err() {
                return receiver
                    .borrow_and_update()
                    .clone()
                    .unwrap_or(Err(Error::UnknownOutcome));
            }
        }
    }
    async fn refresh_current(&self, source: &str, current: Credentials, time: i64) -> Resolution {
        let Some(before) = self.0.source.read(source).await? else {
            return Ok(None);
        };
        if before.replaced(&current) {
            return Ok(before.fresh(time).then_some(before));
        }
        let refreshed = if current.refresh_token.is_empty() {
            Ok(None)
        } else {
            self.exchange(&current, time).await
        };
        let latest = self.0.source.read(source).await?;
        let Some(latest) = latest else {
            return Ok(None);
        };
        if latest.replaced(&current) {
            return Ok(latest.fresh(time).then_some(latest));
        }
        let Some(refreshed) = refreshed? else {
            return Ok(None);
        };
        if !refreshed.fresh(time) {
            return Ok(None);
        }
        self.0.source.write(source, &refreshed).await?;
        Ok(Some(refreshed))
    }
    async fn exchange(&self, current: &Credentials, time: i64) -> Resolution {
        let (status, tokens) = self
            .0
            .client
            .send(self.0.client.form(
                "/v1/oauth/token",
                &[
                    ("grant_type", "refresh_token"),
                    ("client_id", "9d1c250a-e61b-44d9-88ed-5944d1962f5e"),
                    ("refresh_token", &current.refresh_token),
                ],
            )?)
            .await?;
        if !status.is_success() {
            let classified = super::classify_token_error(status, Some(&tokens));
            return if classified.is_transient() {
                Err(classified)
            } else {
                Ok(None)
            };
        }
        let access = tokens
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or(Error::UnknownOutcome)?;
        Ok(Some(Credentials {
            access_token: access.into(),
            refresh_token: tokens
                .get("refresh_token")
                .and_then(Value::as_str)
                .unwrap_or(&current.refresh_token)
                .into(),
            expires_at: time.saturating_add(
                (tokens
                    .get("expires_in")
                    .and_then(Value::as_f64)
                    .unwrap_or(36_000.0)
                    * 1000.0)
                    .trunc() as i64,
            ),
            subscription_type: current.subscription_type.clone(),
        }))
    }
    fn cached_sdk(&self) -> Option<sdk::Sdk> {
        self.0
            .sdk
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().ok().map(CachedSdk::get))
    }
    pub(crate) async fn prune_idle(&self) {
        if let Some(sdk) = self.cached_sdk() {
            sdk.prune_idle().await;
        }
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        if let Some(sdk) = self.cached_sdk() {
            sdk.close().await;
        }
        let mut tasks = {
            let mut state = self.0.state.lock().map_err(|_| Error::Closed)?;
            state.closed = true;
            std::mem::take(&mut state.tasks)
        };
        for task in &mut tasks {
            task.abort();
        }
        for task in tasks {
            if task.await.is_err_and(|error| !error.is_cancelled()) {
                return Err(Error::UnknownOutcome);
            }
        }
        Ok(())
    }
}

pub fn managed_secret(source: &str) -> Result<Secret, Error> {
    if !valid_source(source) {
        return Err(Error::Rejected);
    }
    let mut metadata = ycoding_schema::JsonObject::new();
    metadata.insert(
        "authKind".into(),
        ycoding_schema::JsonValue::String("claude-code".into()),
    );
    metadata.insert(
        "source".into(),
        ycoding_schema::JsonValue::String(source.into()),
    );
    metadata.insert("managed".into(), ycoding_schema::JsonValue::Bool(true));
    oauth_secret(
        "claude-code",
        source,
        "",
        9_007_199_254_740_991,
        Some(metadata),
    )
}

/// A profile directory this enrollment created; discarded unless the login completes.
struct NewProfile {
    source: Source,
    name: String,
    created: bool,
}
impl Drop for NewProfile {
    fn drop(&mut self) {
        if self.created {
            let source = self.source.clone();
            let name = std::mem::take(&mut self.name);
            if let Ok(mut discarding) = source.discarding.lock() {
                discarding.insert(name.clone());
            }
            crate::exec::spawn(async move {
                let _ = source.discard(&name).await;
                if let Ok(mut discarding) = source.discarding.lock() {
                    discarding.remove(&name);
                }
            })
            .detach();
        }
    }
}

pub struct Enrollment {
    pub source: String,
    pub url: String,
    profile: NewProfile,
    submission: Submission,
    receiver: watch::Receiver<Option<Result<CliProfilePreflight, Error>>>,
    task: Option<TaskHandle<()>>,
    status: Status,
}
#[derive(Clone)]
pub struct Submission {
    stdin: Arc<maitake_sync::Mutex<Option<compio::process::ChildStdin>>>,
    submitted: Arc<AtomicBool>,
    receiver: watch::Receiver<Option<Result<CliProfilePreflight, Error>>>,
}
impl Submission {
    pub async fn submit(&self, code: &str) -> Result<(), Error> {
        if self.receiver.borrow().is_some()
            || code.is_empty()
            || code.encode_utf16().count() > 2048
            || code
                .chars()
                .any(|value| value.is_whitespace() || value == '\0')
        {
            return Err(Error::Rejected);
        }
        if self
            .submitted
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(Error::Rejected);
        }
        let mut stdin = self.stdin.lock().await.take().ok_or(Error::Rejected)?;
        let data = format!("{code}\n").into_bytes();
        let write_result = crate::exec::spawn_local(async move {
            use compio::io::{AsyncWrite, AsyncWriteExt};
            stdin.write_all(data).await.0?;
            stdin.flush().await?;
            Ok::<_, std::io::Error>(stdin)
        })
        .await
        .map_err(|_| Error::Rejected)?;
        match write_result {
            Ok(stdin) => {
                *self.stdin.lock().await = Some(stdin);
                Ok(())
            }
            Err(_) => Err(Error::Rejected),
        }
    }
}
impl fmt::Debug for Enrollment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClaudeEnrollment([redacted])")
    }
}
impl Enrollment {
    pub async fn start(
        source: Source,
        name: &str,
        command: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Self, Error> {
        let id = name.to_owned();
        let program = executable_on_path(command.first().map_or("claude", String::as_str), env)
            .ok_or(Error::ClaudeCliMissing)?;
        let prefix = command.iter().skip(1).cloned().collect::<Vec<_>>();
        crate::exec::fs::create_dir_all(&source.root)
            .await
            .map_err(|_| Error::Rejected)?;
        let root = crate::exec::fs::canonicalize(&source.root)
            .await
            .map_err(|_| Error::Rejected)?;
        let directory = profile_directory(&root, &id)?;
        for _ in 0..250 {
            if !source
                .discarding
                .lock()
                .map_err(|_| Error::Closed)?
                .contains(&id)
            {
                break;
            }
            crate::exec::sleep(Duration::from_millis(20)).await;
        }
        let created = match crate::exec::fs::create_dir(&directory).await {
            Ok(()) => true,
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    && entry(&directory, true).await? =>
            {
                false
            }
            Err(_) => return Err(Error::Rejected),
        };
        let profile = NewProfile {
            source: source.clone(),
            name: id.clone(),
            created,
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [&source.root, &directory] {
                crate::exec::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                    .await
                    .map_err(|_| Error::Rejected)?;
            }
        }
        let mut login = compio::process::Command::new(&program);
        #[cfg(unix)]
        login.process_group(0);
        login
            .args(&prefix)
            .args(["--setting-sources", "", "auth", "login", "--claudeai"])
            .current_dir(&directory)
            .env_clear()
            .envs(env.iter().filter(|(key, _)| !blocked_env(key)))
            .env_remove("USER")
            .env("CLAUDE_CONFIG_DIR", &directory)
            .env("CLAUDE_CODE_FULL_SIGN_IN_LINK", "1");
        let _ = login.stdin(Stdio::piped());
        let _ = login.stdout(Stdio::piped());
        let _ = login.stderr(Stdio::null());
        let child = login.spawn().map_err(|_| Error::ClaudeCliMissing)?;
        let mut child = crate::platform::process::tree::Owned::new(child, cfg!(unix));
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().ok_or(Error::Rejected)?;
        let (url_sender, mut url_receiver) = watch::channel(None);
        let (sender, receiver) = watch::channel(None);
        let task = crate::exec::spawn(async move {
            let _ = crate::exec::spawn_local(async move {
                let result = crate::exec::timeout(Duration::from_secs(120), async {
                    let output = async {
                        use compio::{BufResult, io::AsyncRead};
                        let mut text = Vec::new();
                        let mut found = false;
                        loop {
                            let BufResult(res, bytes) = stdout.read(Vec::with_capacity(2048)).await;
                            let count = res.map_err(|_| Error::Rejected)?;
                            if count == 0 {
                                break;
                            }
                            text.extend_from_slice(&bytes[..count]);
                            if String::from_utf8_lossy(&text).encode_utf16().count() > 16_384 {
                                return Err(Error::Rejected);
                            }
                            if !found
                                && let Some(url) =
                                    authorization_url(&String::from_utf8_lossy(&text))
                            {
                                let _ = url_sender.send_replace(Some(url));
                                found = true;
                            }
                        }
                        Ok::<_, Error>(())
                    };
                    let mut output = std::pin::pin!(output.fuse());
                    enum Done {
                        Output(Result<(), Error>),
                        Exit(std::io::Result<std::process::ExitStatus>),
                    }
                    let done = {
                        let mut wait_fut = std::pin::pin!(child.wait().fuse());
                        futures_util::select! {
                            result = output.as_mut() => Done::Output(result),
                            exit = wait_fut => Done::Exit(exit),
                        }
                    };
                    let exit = match done {
                        Done::Output(result) => {
                            if result.is_err() {
                                kill_owned(&mut child);
                                let _ = child.wait().await;
                                return Err(Error::Rejected);
                            }
                            child.wait().await
                        }
                        Done::Exit(exit) => {
                            output.await?;
                            exit
                        }
                    };
                    if !exit.map_err(|_| Error::Rejected)?.success() {
                        return Err(Error::Rejected);
                    }
                    cli::probe_command(&program, &prefix, &directory).await
                })
                .await;
                if result.is_err() {
                    kill_owned(&mut child);
                    let _ = child.wait().await;
                }
                let result = result.unwrap_or(Err(Error::ClaudeCliLoginTimedOut));
                let _ = sender.send_replace(Some(result));
            })
            .await;
        });
        let submission = Submission {
            stdin: Arc::new(maitake_sync::Mutex::new(stdin)),
            submitted: Arc::new(AtomicBool::new(false)),
            receiver: receiver.clone(),
        };
        let mut attempt = Self {
            source: id,
            url: String::new(),
            profile,
            submission,
            receiver,
            task: Some(task),
            status: Status::Pending,
        };
        loop {
            let url = url_receiver.borrow_and_update().clone();
            if let Some(url) = url {
                attempt.url = url;
                return Ok(attempt);
            }
            if url_receiver.changed().await.is_err() {
                if let Some(url) = url_receiver.borrow_and_update().clone() {
                    attempt.url = url;
                    return Ok(attempt);
                }
                if let Some(task) = attempt.task.take() {
                    task.await.map_err(|_| Error::Rejected)?;
                }
                return match attempt.wait().await {
                    Ok(_) => Err(Error::ClaudeCliLoginUnavailable),
                    Err(error) => Err(error),
                };
            }
        }
    }
    pub async fn submit_code(&mut self, code: &str) -> Result<(), Error> {
        if self.status != Status::Pending {
            return Err(Error::Rejected);
        }
        self.submission.submit(code).await
    }
    pub async fn wait(&mut self) -> Result<CliProfilePreflight, Error> {
        loop {
            let result = *self.receiver.borrow_and_update();
            if let Some(result) = result {
                if let Some(task) = self.task.take() {
                    task.await.map_err(|_| Error::Rejected)?;
                }
                self.status = if result.is_ok() {
                    self.profile.created = false;
                    Status::Complete
                } else {
                    Status::Failed
                };
                return result;
            }
            if self.receiver.changed().await.is_err() {
                let Some(result) = *self.receiver.borrow_and_update() else {
                    return Err(Error::Rejected);
                };
                if let Some(task) = self.task.take() {
                    task.await.map_err(|_| Error::Rejected)?;
                }
                self.status = if result.is_ok() {
                    self.profile.created = false;
                    Status::Complete
                } else {
                    Status::Failed
                };
                return result;
            }
        }
    }
    pub async fn cancel(&mut self) -> Result<(), Error> {
        if let Some(mut task) = self.task.take() {
            task.abort();
            if task.await.is_err_and(|error| !error.is_cancelled()) {
                return Err(Error::Rejected);
            }
        }
        self.submission.stdin.lock().await.take();
        self.status = Status::Cancelled;
        Ok(())
    }
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn submission(&self) -> Submission {
        self.submission.clone()
    }
    pub fn instructions(&self) -> &'static str {
        "Complete authorization in your browser. If prompted by Claude Code, paste the authorization code here."
    }
}
impl Drop for Enrollment {
    fn drop(&mut self) {
        if let Some(task) = &mut self.task {
            task.abort();
        }
    }
}
fn kill_owned(child: &mut crate::platform::process::tree::Owned) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    let _ = child.start_kill();
}
pub(super) fn executable_on_path(name: &str, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let program = PathBuf::from(name);
    if program.is_absolute() {
        return is_executable_file(&program).then_some(program);
    }
    if program.components().count() != 1 {
        return None;
    }
    let search = env
        .get("PATH")
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"))?;
    std::env::split_paths(&search)
        .map(|directory| directory.join(&program))
        .find(|candidate| candidate.is_absolute() && is_executable_file(candidate))
}
fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}
fn blocked_env(key: &str) -> bool {
    [
        "ANTHROPIC_",
        "CLAUDE_CODE_",
        "AWS_",
        "GOOGLE_",
        "AZURE_",
        "CLAUDE_PROFILE",
        "CLAUDE_AUTH",
        "CLAUDE_BEDROCK",
        "CLAUDE_VERTEX",
        "CLAUDE_FOUNDRY",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
        || key == "CLAUDE_SECURESTORAGE_CONFIG_DIR"
}
fn authorization_url(text: &str) -> Option<String> {
    let suffix = ["If the browser didn't open, visit:", "Sign in at:"]
        .into_iter()
        .find_map(|heading| text.split_once(heading).map(|(_, url)| url))?
        .trim_start();
    let suffix = suffix.strip_prefix("\u{1b}]8;;").unwrap_or(suffix);
    let end =
        suffix.find(|value: char| value.is_whitespace() || matches!(value, '\u{7}' | '\u{1b}'))?;
    let url = url::Url::parse(&suffix[..end]).ok()?;
    (url.scheme() == "https"
        && matches!(url.host_str(), Some("claude.com" | "claude.ai"))
        && url.path() == "/cai/oauth/authorize"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then(|| url.into())
}

impl Store {
    pub fn managed(&self) -> super::integration::Managed {
        let source = self.0.source.clone();
        super::integration::Managed {
            source: Arc::new(|secret| {
                let value = secret.domain().ok()?;
                credential_source(&value).map(str::to_owned)
            }),
            discard: Arc::new(move |name| {
                let source = source.clone();
                Box::pin(async move {
                    let _ = source.discard(&name).await;
                })
            }),
        }
    }
    pub fn implementation(
        &self,
        command: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> super::integration::OAuthImplementation {
        let source = self.0.source.clone();
        super::integration::OAuthImplementation {
            integration: "anthropic".into(),
            method: ycoding_schema::integration::OAuthMethod {
                id: ycoding_schema::integration_id::IntegrationMethodId::new("claude-code")
                    .expect("method"),
                label: "Claude Code account".into(),
                prompts: None,
                remote: Some(true),
            },
            authorize: Arc::new(move |_, profile| {
                let source = source.clone();
                let command = command.clone();
                let env = env.clone();
                Box::pin(async move {
                    let name = profile_name(
                        profile.label.as_ref().and_then(|label| label.as_str()),
                        &profile.taken,
                    );
                    let mut attempt = Enrollment::start(source, &name, &command, &env).await?;
                    let submit = attempt.submission();
                    let url = attempt.url.clone();
                    let instructions = attempt.instructions().into();
                    Ok(super::integration::Authorization::automatic(
                        url,
                        instructions,
                        Box::pin(async move {
                            attempt.wait().await?;
                            managed_secret(&attempt.source)
                        }),
                        Some(Arc::new(move |code| {
                            let submit = submit.clone();
                            Box::pin(async move { submit.submit(&code).await })
                        })),
                        None,
                    ))
                })
            }),
            refresh: Some(Arc::new({
                let store = self.clone();
                move |value| {
                    let store = store.clone();
                    Box::pin(async move {
                        let current = ycoding_schema::credential::Value::OAuth(value);
                        let source = credential_source(&current)
                            .ok_or(Error::ProfileUnavailable)?
                            .to_owned();
                        store
                            .resolve(&source, now()?, true)
                            .await?
                            .ok_or(Error::Rejected)?;
                        Secret::new(ycoding_schema::DomainEncode::encode(&current))
                            .map_err(|_| Error::InvalidCredential)
                    })
                }
            })),
            revoke: None,
            label: Some(Arc::new({
                let store = self.clone();
                move |secret| {
                    let value = secret.domain().ok()?;
                    let source = credential_source(&value)?;
                    store
                        .0
                        .state
                        .lock()
                        .ok()?
                        .labels
                        .get(source)
                        .cloned()
                        .map(Into::into)
                }
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[compio::test]
    async fn with_cli_environment_defers_sdk_locate_until_resolve_sdk() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!(
            "ycoding-claude-lazy-sdk-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&root).unwrap();
        for name in ["claude-agent-acp", "claude"] {
            let binary = root.join(name);
            std::fs::write(&binary, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let env = BTreeMap::from([("PATH".to_owned(), root.to_string_lossy().into_owned())]);
        let store = Store::new(
            Source::new(root.clone(), None).unwrap(),
            Client::new("https://example.invalid", "0.0.0-test").unwrap(),
        )
        .with_cli_environment(&env)
        .await;
        assert!(
            store.0.sdk.lock().unwrap().is_err(),
            "with_cli_environment must not eagerly locate the SDK"
        );
        assert!(store.resolve_sdk().is_ok());
        assert!(store.0.sdk.lock().unwrap().is_ok());
        store.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }
}
