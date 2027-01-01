use crate::{Cancellation, Error, Result, Secret, Target, Transport, TransportEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub commands: bool,
    #[serde(skip)]
    pub helper_dir: Option<PathBuf>,
    #[serde(skip)]
    pub provider: String,
    #[serde(skip)]
    pub retain: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
}

const HELPER: Error = Error::new(
    "discord_helper",
    "Install the verified Discord voice helper beside the application.",
);
const TARGET: Error = Error::new(
    "discord_target",
    "Select an ordinary guild voice channel using decimal server and channel IDs.",
);
const LEAVE: Error = Error::new(
    "discord_leave",
    "Local voice stopped, but Discord did not confirm departure. Check the channel roster.",
);
const EXIT: Error = Error::new(
    "discord_exit",
    "The Discord helper stopped unexpectedly. Check the installation.",
);
const PROTOCOL: Error = Error::new(
    "discord_protocol",
    "The Discord helper returned an invalid response.",
);
const TIMEOUT: Error = Error::new(
    "discord_timeout",
    "Discord did not confirm this operation in time.",
);
const DISABLED: Error = Error::new(
    "discord_commands_disabled",
    "Enable guild commands before registering them.",
);
const NODE: &str = if cfg!(windows) { "node.exe" } else { "node" };

fn fault(code: &str) -> Error {
    match code {
        "expired" => crate::EXPIRED,
        "missing_bot_token" => Error::new("missing_bot_token", "Save a Discord bot token first."),
        "discord_auth" => Error::new(
            "discord_auth",
            "Discord rejected the bot credential. Replace it in Settings.",
        ),
        "discord_encryption" => Error::new(
            "discord_encryption",
            "DAVE encryption is unavailable or changed. Voice stopped.",
        ),
        "discord_codec" => Error::new("discord_codec", "The Discord Opus codec failed."),
        "discord_notice" => Error::new(
            "discord_notice",
            "Discord did not confirm the disclosure message. Check Send Messages.",
        ),
        "discord_capacity" => Error::new(
            "discord_capacity",
            "The voice channel is full or too large.",
        ),
        "discord_permission" => Error::new(
            "discord_permission",
            "Check View Channel, Send Messages, Connect and Speak including channel overrides.",
        ),
        "discord_registration" => Error::new(
            "discord_registration",
            "Discord refused guild command registration. Check the installation scopes.",
        ),
        "discord_guild" => Error::new("discord_guild", "Check the server ID and bot membership."),
        "discord_moved" => Error::new(
            "discord_moved",
            "The bot changed channels, was removed or already has a session.",
        ),
        "discord_voice" => Error::new(
            "discord_voice",
            "The voice connection ended. Check room access before joining again.",
        ),
        "discord_gateway" => Error::new(
            "discord_gateway",
            "Discord gateway disconnected. Check bot access and intents.",
        ),
        "discord_network" => Error::new("discord_network", "Could not reach Discord."),
        "discord_rate_limit" => Error::new(
            "discord_rate_limit",
            "Discord rate limit reached. Try again later.",
        ),
        "discord_ended" => Error::new("discord_ended", "A guild manager ended the call."),
        "discord_interaction" => Error::new(
            "discord_interaction",
            "Could not confirm the Discord interaction. Voice stopped.",
        ),
        "discord_leave" => LEAVE,
        "discord_target" => TARGET,
        "discord_timeout" => TIMEOUT,
        "discord_commands_disabled" => DISABLED,
        _ => PROTOCOL,
    }
}

fn id(value: &str) -> Result<()> {
    if (17..=20).contains(&value.len())
        && !value.starts_with('0')
        && value.bytes().all(|n| n.is_ascii_digit())
        && value.parse::<u64>().is_ok()
    {
        Ok(())
    } else {
        Err(TARGET)
    }
}

fn room(target: &Target) -> Result<(&str, &str)> {
    let Target::Discord {
        guild_id,
        channel_id,
    } = target
    else {
        return Err(TARGET);
    };
    id(guild_id)?;
    id(channel_id)?;
    if guild_id == channel_id {
        return Err(TARGET);
    }
    Ok((guild_id, channel_id))
}

#[cfg(target_os = "macos")]
fn bundle(exe: &Path) -> Option<&Path> {
    let app = exe.ancestors().nth(3)?;
    (app.extension()? == "app" && exe.parent()? == app.join("Contents/MacOS")).then_some(app)
}

#[cfg(target_os = "macos")]
struct HostIdentity<'a> {
    identifier: &'a str,
    executable: &'a str,
    signer: &'a str,
}

#[cfg(target_os = "macos")]
impl<'a> HostIdentity<'a> {
    fn parse(value: &'a str) -> Option<Self> {
        let (identifier, rest) = value.split_once(':')?;
        let (executable, signer) = rest.split_once(':')?;
        // These values become literals in Apple's requirement language, not raw requirements.
        if !identifier.contains('.')
            || !identifier.split('.').all(|part| {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
            || executable.is_empty()
            || executable.starts_with(['.', ' '])
            || executable.ends_with(['.', ' '])
            || !executable
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-. ".contains(&b))
            || signer.len() != 40
            || !signer.bytes().all(|b| b.is_ascii_hexdigit())
            || signer.bytes().all(|b| b == b'0')
        {
            return None;
        }
        Some(Self {
            identifier,
            executable,
            signer,
        })
    }

    fn requirement(&self) -> String {
        format!(
            r#"=identifier "{0}" and certificate leaf = H"{1}" and info[CFBundleIdentifier] = "{0}" and info[CFBundleExecutable] = "{2}""#,
            self.identifier, self.signer, self.executable
        )
    }
}

#[cfg(target_os = "macos")]
fn compiled_host() -> Option<HostIdentity<'static>> {
    // option_env! is fixed when compiling this SDK; neither Config nor the process can replace it.
    HostIdentity::parse(
        option_env!("YECHO_DISCORD_MACOS_HOST")
            .unwrap_or("app.yecho.desktop:yecho:f1e7c84dcbf980e9bfd3aa046f56111796a7d363"),
    )
}

#[cfg(target_os = "macos")]
fn resource_build<'a>(display: &'a str, resources: &[u8]) -> Option<&'a str> {
    let field = |prefix: &str| {
        let mut values = display
            .lines()
            .filter_map(|line| line.trim_start().strip_prefix(prefix));
        let value = values.next()?;
        values.next().is_none().then_some(value)
    };
    // CodeDirectory special slot -3 (CSSLOT_RESOURCEDIR) seals the complete CodeResources.
    let hash = field("CDHash=")?;
    (hash.len() == 40
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
        && field("Hash type=")? == "sha256 size=32"
        && field("-3=")? == format!("{:x}", Sha256::digest(resources)))
    .then_some(hash)
}

#[cfg(target_os = "macos")]
fn sealed(dir: &Path, digest: &[u8]) -> io::Result<bool> {
    let Some(host) = compiled_host() else {
        return Ok(false);
    };
    let exe = std::env::current_exe()?.canonicalize()?;
    let Some(app) = bundle(&exe) else {
        return Ok(false);
    };
    if exe.file_name().is_none_or(|name| name != host.executable)
        || dir != app.join("Contents/Resources/discord-voice")
    {
        return Ok(false);
    }
    let resources = app.join("Contents/_CodeSignature/CodeResources");
    if !resources.symlink_metadata()?.is_file() {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    const MAX_RESOURCES: u64 = 16 * 1024 * 1024;
    File::open(resources)?
        .take(MAX_RESOURCES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RESOURCES {
        return Ok(false);
    }
    let pid = std::process::id().to_string();
    let display = Command::new("/usr/bin/codesign")
        .env_clear()
        .args(["--display", "--verbose=5", &pid])
        .output()?;
    if !display.status.success() {
        return Ok(false);
    }
    let report = std::str::from_utf8(&display.stderr).map_err(io::Error::other)?;
    let Some(hash) = resource_build(report, &bytes) else {
        return Ok(false);
    };
    // --display is not validation. Require that exact CodeDirectory on the running process,
    // not simply a second build with the same signer. --verbose adds a full static PID check.
    let requirement = host.requirement();
    if !Command::new("/usr/bin/codesign")
        .env_clear()
        .args(["--verify", "--verbose", "--strict", "--deep", "-R"])
        .arg(format!(r#"{requirement} and cdhash H"{hash}""#))
        .arg(pid)
        .output()?
        .status
        .success()
        || !Command::new("/usr/bin/codesign")
            .env_clear()
            .args(["--verify", "--strict", "--deep", "-R", &requirement])
            .arg(app)
            .output()?
            .status
            .success()
    {
        return Ok(false);
    }
    manifest_seal(&bytes, digest)
}

#[cfg(target_os = "macos")]
fn manifest_seal(resources: &[u8], digest: &[u8]) -> io::Result<bool> {
    use base64::{Engine, engine::general_purpose::STANDARD};
    // Read the same sealed bytes, never re-open a path after verifying its digest.
    let mut reader = Command::new("/usr/bin/plutil")
        .env_clear()
        .args([
            "-extract",
            r"files2.Resources/discord-voice/SHA256SUMS\.json.hash2",
            "raw",
            "-expect",
            "data",
            "-n",
            "-o",
            "-",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let wrote = reader
        .stdin
        .take()
        .ok_or(io::ErrorKind::BrokenPipe)?
        .write_all(resources);
    let seal = reader.wait_with_output()?;
    wrote?;
    Ok(seal.status.success() && seal.stdout == STANDARD.encode(digest).as_bytes())
}

fn verify(dir: &Path) -> io::Result<()> {
    let manifest = dir.join("SHA256SUMS.json");
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-arm64",
        ("windows", "x86_64") => "win32-x64",
        ("linux", "x86_64") => "linux-x64",
        _ => return Err(io::ErrorKind::Unsupported.into()),
    };
    let pins: Value = serde_json::from_str(include_str!(
        "../../../extensions/discord-voice/platforms.json"
    ))?;
    let mut data = Vec::new();
    if !manifest.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    File::open(&manifest)?
        .take(1_048_577)
        .read_to_end(&mut data)?;
    if data.len() > 1_048_576 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let digest = Sha256::digest(&data);
    if pins[platform]["manifest_sha256"] != format!("{digest:x}") {
        #[cfg(target_os = "macos")]
        if !sealed(dir, &digest)? {
            return Err(io::ErrorKind::InvalidData.into());
        }
        #[cfg(not(target_os = "macos"))]
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut entries: HashMap<String, String> = serde_json::from_slice(&data)?;
    if ![NODE, "src/cli.ts", "package.json"]
        .iter()
        .all(|path| entries.contains_key(*path))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut pending = vec![dir.to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
                continue;
            }
            if !kind.is_file() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if path == manifest {
                continue;
            }
            let key = path
                .strip_prefix(dir)
                .map_err(io::Error::other)?
                .to_string_lossy()
                .replace('\\', "/");
            let mut digest = Sha256::new();
            io::copy(&mut File::open(path)?, &mut digest)?;
            if entries.remove(&key) != Some(format!("{:x}", digest.finalize())) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }
    if entries.is_empty() {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

fn installed_directory() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let sibling = exe.with_file_name("discord-voice");
    #[cfg(target_os = "macos")]
    if let Some(app) = bundle(&exe)
        && let Err(error) = sibling.symlink_metadata()
        && error.kind() == io::ErrorKind::NotFound
    {
        return Ok(app.join("Contents/Resources/discord-voice"));
    }
    Ok(sibling)
}

fn directory(config: &Config) -> Result<PathBuf> {
    let dir = match &config.helper_dir {
        Some(path) if path.is_absolute() => path.clone(),
        Some(_) => return Err(HELPER),
        None => installed_directory().map_err(|_| HELPER)?,
    };
    let dir = dir.canonicalize().map_err(|_| HELPER)?;
    verify(&dir).map_err(|_| HELPER)?;
    Ok(dir)
}

pub fn preflight(config: &Config, target: &Target) -> Result<()> {
    room(target)?;
    probe(config)
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Probe {
        version: u8,
        dave: u8,
        opus: bool,
    },
    Configured,
    Channels {
        channels: Vec<Channel>,
    },
    Registered,
    Admitted,
    Ready,
    Media,
    VoiceClosed,
    Stopped {
        departed: bool,
    },
    Interrupted {
        generation: u64,
    },
    Encryption {
        secure: bool,
        epoch: u64,
    },
    Muted {
        muted: bool,
        epoch: u64,
    },
    Dropped {
        count: u64,
    },
    Consent {
        speaker: String,
        granted: bool,
        epoch: u64,
    },
    Permission {
        speaker: String,
        saving: bool,
        recap_until_ms: Option<u64>,
    },
    Audio {
        speaker: String,
        pcm: Vec<i16>,
        input: u64,
        epoch: u64,
        #[serde(skip)]
        captured: Option<Instant>,
    },
    Error {
        code: String,
        membership: Membership,
    },
}

/// Each opt-in owns all of its speaker's streams, including ones draining after a handover.
#[derive(Default)]
pub(crate) struct TranslationConsent {
    speakers: Mutex<BTreeMap<String, (Instant, Cancellation)>>,
    output: Mutex<Cancellation>,
}

impl TranslationConsent {
    pub fn ticket(&self, speaker: &str, captured: Instant) -> Option<Cancellation> {
        let speakers = crate::engine::lock(&self.speakers);
        let (since, ticket) = speakers.get(speaker)?;
        (captured >= *since).then(|| ticket.clone())
    }

    pub fn output(&self) -> Cancellation {
        crate::engine::lock(&self.output).clone()
    }
}

// Run on the reader, before the event reaches the call pump. Mixed device buffers
// must be silenced immediately; independent provider sessions must survive.
pub(crate) fn consent_changed(grant: &Cancellation, speaker: &str, granted: bool) {
    if let Some(access) = &grant.translation {
        let mut speakers = crate::engine::lock(&access.speakers);
        if granted {
            if speakers.len() < 8 && yecho_core::safe_text(speaker, 64) {
                speakers
                    .entry(speaker.to_owned())
                    .or_insert_with(|| (Instant::now(), Cancellation::default()));
            }
        } else if let Some((_, ticket)) = speakers.remove(speaker) {
            ticket.cancel();
            std::mem::take(&mut *crate::engine::lock(&access.output)).cancel();
        }
    } else if !granted {
        grant.invalidate_media();
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Membership {
    NotRequested,
    Unconfirmed,
    Departed,
}

#[derive(Clone, Copy)]
struct Termination {
    membership: Membership,
    error: Option<Error>,
    settled: bool,
}

impl Termination {
    fn lost(error: Error) -> Self {
        Self {
            membership: Membership::Unconfirmed,
            error: Some(error),
            settled: false,
        }
    }

    fn outcome(self, joining: bool, exited: bool) -> Result<()> {
        if joining && matches!(self.membership, Membership::Unconfirmed) {
            return Err(LEAVE);
        }
        if let Some(error) = self.error {
            return Err(error);
        }
        if !exited {
            return Err(EXIT);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Permissions(BTreeMap<String, u64>);

impl Permissions {
    fn record(&mut self, event: &Event) {
        let Event::Permission {
            speaker,
            saving,
            recap_until_ms,
        } = event
        else {
            return;
        };
        match recap_until_ms.filter(|_| *saving) {
            Some(until) => {
                let latest = crate::now_ms() + 86_400_000;
                self.0.insert(speaker.clone(), until.min(latest));
            }
            None => {
                self.0.remove(speaker);
            }
        }
    }
}

fn receive(reader: &mut impl BufRead) -> Result<Event> {
    let mut bytes = Vec::new();
    let size = reader
        .take(131073)
        .read_until(b'\n', &mut bytes)
        .map_err(|_| EXIT)?;
    if size == 0 {
        return Err(EXIT);
    }
    if size > 131072 || bytes.last() != Some(&b'\n') {
        return Err(PROTOCOL);
    }
    serde_json::from_slice(&bytes).map_err(|_| PROTOCOL)
}

const STALE_FRAME: Error = Error::new(
    "frame_stale",
    "This frame is no longer authorized for playback.",
);

struct Outgoing {
    bytes: Zeroizing<Vec<u8>>,
    frame: Option<(u64, u64, u64)>,
}

struct Worker {
    child: Child,
    tx: Option<SyncSender<Outgoing>>,
    interrupt_tx: SyncSender<Zeroizing<Vec<u8>>>,
    interrupted: Receiver<u64>,
    generation: Arc<AtomicU64>,
    audio: Receiver<Event>,
    dropped: Arc<AtomicU64>,
    secure: bool,
    rx: Receiver<Event>,
    stopping: Arc<AtomicBool>,
    latest_epoch: Arc<AtomicU64>,
    termination: Arc<OnceLock<Termination>>,
    joining: bool,
    outcome: Option<Result<()>>,
    workers: Vec<JoinHandle<()>>,
    cancel: Cancellation,
    deadline: Instant,
    speakers: HashSet<String>,
    permissions: Permissions,
    epoch: u64,
    input: u64,
    admitted: bool,
    ready: bool,
    muted: bool,
    listening: bool,
}

impl Worker {
    fn spawn(config: &Config, cancel: &Cancellation) -> Result<Self> {
        cancel.check()?;
        let dir = directory(config)?;
        cancel.check()?;
        let mut command = Command::new(dir.join(NODE));
        command
            .current_dir(&dir)
            .env_clear()
            // Node aborts at startup on Windows without SystemRoot.
            .envs(std::env::var_os("SystemRoot").map(|root| ("SystemRoot", root)))
            .arg("--no-global-search-paths")
            .arg(dir.join("src/cli.ts"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let child = command.spawn().map_err(|_| HELPER)?;
        let (tx, commands) = mpsc::sync_channel::<Outgoing>(8);
        let (interrupt_tx, interrupts) = mpsc::sync_channel::<Zeroizing<Vec<u8>>>(1);
        let (acks, interrupted) = mpsc::sync_channel(1);
        let generation = Arc::new(AtomicU64::new(0));
        let (frames, audio) = mpsc::sync_channel(48);
        let dropped = Arc::new(AtomicU64::new(0));
        let (events, rx) = mpsc::sync_channel(48);
        let stopping = Arc::new(AtomicBool::new(false));
        let latest_epoch = Arc::new(AtomicU64::new(0));
        let termination = Arc::new(OnceLock::new());
        let mut worker = Self {
            child,
            tx: Some(tx),
            interrupt_tx,
            interrupted,
            generation: generation.clone(),
            audio,
            dropped: dropped.clone(),
            secure: false,
            rx,
            stopping: stopping.clone(),
            latest_epoch: latest_epoch.clone(),
            termination: termination.clone(),
            joining: false,
            outcome: None,
            workers: Vec::new(),
            cancel: cancel.clone(),
            deadline: Instant::now() + Duration::from_secs(12),
            speakers: HashSet::new(),
            permissions: Permissions::default(),
            epoch: 0,
            input: 0,
            admitted: false,
            ready: false,
            muted: false,
            listening: true,
        };
        let write_epoch = latest_epoch.clone();
        let grant = cancel.clone();
        let reader_grant = cancel.clone();
        let mut stdin = worker.child.stdin.take().ok_or(EXIT)?;
        let mut stdout = BufReader::new(worker.child.stdout.take().ok_or(EXIT)?);
        worker.workers.push(
            thread::Builder::new()
                .spawn(move || {
                    for line in commands {
                        if stopping.load(Ordering::Acquire) {
                            break;
                        }
                        if let Ok(barrier) = interrupts.try_recv()
                            && stdin.write_all(&barrier).is_err()
                        {
                            return;
                        }
                        if grant.cancelled() {
                            break;
                        }
                        if let Some((version, epoch, deadline)) = line.frame
                            && (generation.load(Ordering::Acquire) != version
                                || write_epoch.load(Ordering::Acquire) != epoch
                                || crate::now_ms() >= deadline)
                        {
                            continue;
                        }
                        if stdin.write_all(&line.bytes).is_err() {
                            return;
                        }
                    }
                    let _ = stdin.write_all(b"{\"cmd\":\"leave\"}\n");
                })
                .map_err(|_| EXIT)?,
        );
        worker.workers.push(
            thread::Builder::new()
                .spawn(move || {
                    let mut admitted = false;
                    let mut end = loop {
                        let mut event = match receive(&mut stdout) {
                            Ok(event) => event,
                            Err(error) => break Termination::lost(error),
                        };
                        match &mut event {
                            Event::Interrupted { generation } => {
                                if acks.try_send(*generation).is_err() {
                                    break Termination::lost(PROTOCOL);
                                }
                                continue;
                            }
                            Event::Audio {
                                speaker,
                                pcm,
                                captured,
                                ..
                            } => {
                                // Controls can overtake queued audio. Account for speech in
                                // pipe order, before capacity drops or transcription failures.
                                *captured = Some(Instant::now());
                                if let Some(log) = &reader_grant.retention
                                    && crate::engine::level(pcm) >= crate::engine::AUDIBLE
                                {
                                    let mut log = crate::engine::lock(log);
                                    let saved = log.since(speaker).is_some();
                                    log.spoke(speaker, saved);
                                }
                                if frames.try_send(event).is_err() {
                                    dropped.fetch_add(1, Ordering::Relaxed);
                                }
                                continue;
                            }
                            Event::Admitted => admitted = true,
                            Event::Permission {
                                speaker, saving, ..
                            } => {
                                if let Some(log) = &reader_grant.retention {
                                    crate::engine::lock(log).saving(speaker, *saving);
                                }
                            }
                            Event::VoiceClosed => {
                                latest_epoch.store(u64::MAX, Ordering::Release);
                                reader_grant.invalidate_media();
                            }
                            Event::Consent { epoch, .. }
                            | Event::Muted { epoch, .. }
                            | Event::Encryption { epoch, .. } => {
                                latest_epoch.store(*epoch, Ordering::Release);
                                match &event {
                                    Event::Consent {
                                        speaker, granted, ..
                                    } => {
                                        consent_changed(&reader_grant, speaker, *granted);
                                    }
                                    Event::Encryption { secure: false, .. } => {
                                        reader_grant.invalidate_media();
                                    }
                                    _ => (),
                                }
                            }
                            Event::Error { code, membership } => {
                                break Termination {
                                    error: Some(fault(code)),
                                    membership: *membership,
                                    settled: true,
                                };
                            }
                            Event::Stopped { departed } => {
                                break Termination {
                                    error: None,
                                    membership: if *departed {
                                        Membership::Departed
                                    } else {
                                        Membership::NotRequested
                                    },
                                    settled: true,
                                };
                            }
                            _ => {}
                        }
                        if events.try_send(event).is_err() {
                            break Termination::lost(EXIT);
                        }
                    };
                    reader_grant.invalidate_media();
                    if admitted && matches!(end.membership, Membership::NotRequested) {
                        end = Termination::lost(PROTOCOL);
                    }
                    let _ = termination.set(end);
                })
                .map_err(|_| EXIT)?,
        );
        Ok(worker)
    }

    fn write(&self, mut bytes: Zeroizing<Vec<u8>>, frame: Option<(u64, u64, u64)>) -> Result<()> {
        self.cancel.check()?;
        bytes.push(b'\n');
        self.tx
            .as_ref()
            .ok_or(EXIT)?
            .try_send(Outgoing { bytes, frame })
            .map_err(|e| {
                if frame.is_some() && matches!(e, mpsc::TrySendError::Full(_)) {
                    STALE_FRAME
                } else {
                    EXIT
                }
            })
    }

    fn command(&self, value: Value) -> Result<()> {
        self.write(
            Zeroizing::new(serde_json::to_vec(&value).map_err(|_| PROTOCOL)?),
            None,
        )
    }

    fn configured(config: &Config, secret: &Secret, cancel: &Cancellation) -> Result<Self> {
        let worker = Self::spawn(config, cancel)?;
        let token = secret.expose();
        if token.len() > 512 {
            return Err(fault("discord_auth"));
        }
        let mut line = Zeroizing::new(Vec::with_capacity(3200));
        line.extend_from_slice(br#"{"cmd":"configure","token":"#);
        serde_json::to_writer(&mut *line, token).map_err(|_| PROTOCOL)?;
        line.push(b'}');
        worker.write(line, None)?;
        if !matches!(worker.expect()?, Event::Configured) {
            return Err(PROTOCOL);
        }
        Ok(worker)
    }

    fn next(&self, timeout: Duration) -> Result<Option<Event>> {
        self.cancel.check()?;
        if !self.ready && Instant::now() >= self.deadline {
            return Err(TIMEOUT);
        }
        let event = if let Ok(control) = self.rx.try_recv() {
            Ok(control)
        } else if let Ok(frame) = self.audio.try_recv() {
            Ok(frame)
        } else {
            let count = self.dropped.swap(0, Ordering::Relaxed);
            if count > 0 {
                Ok(Event::Dropped { count })
            } else {
                self.rx.recv_timeout(timeout.min(Duration::from_millis(20)))
            }
        };
        if let Some(error) = self.termination.get().and_then(|end| end.error) {
            return Err(error);
        }
        match event {
            Ok(event) => Ok(Some(event)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                self.cancel.check()?;
                Err(EXIT)
            }
        }
    }

    fn expect(&self) -> Result<Event> {
        loop {
            if let Some(event) = self.next(Duration::from_millis(20))? {
                return Ok(event);
            }
        }
    }

    fn event(&mut self, timeout: Duration) -> Result<Option<TransportEvent>> {
        let Some(event) = self.next(timeout)? else {
            return Ok(None);
        };
        self.permissions.record(&event);
        Ok(Some(match event {
            Event::Admitted if !self.admitted => {
                self.admitted = true;
                TransportEvent::Admitted
            }
            Event::Ready if self.admitted && !self.ready => {
                self.ready = true;
                self.secure = true;
                TransportEvent::Ready
            }
            Event::Media if self.ready => TransportEvent::Media,
            Event::VoiceClosed => return Err(fault("discord_moved")),
            Event::Encryption { secure, epoch } if self.ready && secure != self.secure => {
                self.epoch = epoch;
                self.secure = secure;
                TransportEvent::Encryption(secure)
            }
            Event::Muted { muted, epoch } if self.admitted => {
                self.epoch = epoch;
                self.muted = muted;
                TransportEvent::Muted(muted)
            }
            Event::Dropped { count } => TransportEvent::Dropped(count),
            Event::Consent {
                speaker,
                granted,
                epoch,
            } if self.admitted => {
                if granted {
                    self.speakers.insert(speaker.clone());
                } else {
                    self.speakers.remove(&speaker);
                }
                self.epoch = epoch;
                TransportEvent::Consent { speaker, granted }
            }
            Event::Permission {
                speaker, saving, ..
            } if self.admitted => TransportEvent::Saving {
                speaker,
                granted: saving,
            },
            Event::Audio {
                speaker,
                pcm,
                input,
                epoch,
                captured,
            } if self.ready && !pcm.is_empty() && pcm.len() <= 960 => {
                if !self.listening
                    || !self.secure
                    || epoch != self.epoch
                    || input != self.input
                    || !self.speakers.contains(&speaker)
                    || epoch != self.latest_epoch.load(Ordering::Acquire)
                {
                    return Ok(None);
                }
                if let Some(log) = &self.cancel.retention {
                    crate::engine::lock(log).captured = captured;
                }
                TransportEvent::Audio {
                    speaker: Some(speaker),
                    pcm,
                }
            }
            _ => return Err(PROTOCOL),
        }))
    }
}

impl Transport for Worker {
    fn poll(&mut self, timeout: Duration) -> Result<Option<TransportEvent>> {
        let result = self.event(timeout);
        if result.is_err() {
            self.leave()?;
        }
        result
    }
    fn play(&mut self, pcm: &[i16]) -> Result<()> {
        if pcm.len() != 480 {
            return Err(PROTOCOL);
        }
        if let Some(error) = self.termination.get().and_then(|end| end.error) {
            return Err(error);
        }
        self.cancel.check()?;
        if !self.secure || self.epoch != self.latest_epoch.load(Ordering::Acquire) {
            return Err(STALE_FRAME);
        }
        if !self.ready || self.muted || self.speakers.is_empty() {
            return Err(crate::NOT_READY);
        }
        let generation = self.generation.load(Ordering::Acquire);
        let deadline = (crate::now_ms() + 240).min(self.cancel.expires.ok_or(crate::EXPIRED)?);
        let line = json!({"cmd":"play","pcm":pcm,"epoch":self.epoch,"generation":generation,"deadline":deadline});
        self.write(
            Zeroizing::new(serde_json::to_vec(&line).map_err(|_| PROTOCOL)?),
            Some((generation, self.epoch, deadline)),
        )
    }
    fn interrupt(&mut self) -> Result<()> {
        self.cancel.check()?;
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let line = format!("{{\"cmd\":\"interrupt\",\"generation\":{generation}}}\n");
        self.interrupt_tx
            .try_send(Zeroizing::new(line.into_bytes()))
            .map_err(|_| EXIT)?;
        let wake = Outgoing {
            bytes: Zeroizing::new(Vec::new()),
            frame: None,
        };
        if let Err(mpsc::TrySendError::Disconnected(_)) =
            self.tx.as_ref().ok_or(EXIT)?.try_send(wake)
        {
            return Err(EXIT);
        }
        match self.interrupted.recv_timeout(Duration::from_millis(350)) {
            Ok(id) if id == generation => Ok(()),
            Ok(_) => Err(PROTOCOL),
            Err(RecvTimeoutError::Timeout) => Err(TIMEOUT),
            Err(RecvTimeoutError::Disconnected) => Err(self
                .termination
                .get()
                .and_then(|end| end.error)
                .unwrap_or(EXIT)),
        }
    }
    fn set_listening(&mut self, enabled: bool) -> Result<()> {
        self.listening = enabled;
        self.input += 1;
        self.command(json!({"cmd":"listen","enabled":enabled,"input":self.input}))
    }
    fn leave(&mut self) -> Result<()> {
        if let Some(outcome) = self.outcome {
            return outcome;
        }
        self.ready = false;
        self.listening = false;
        self.speakers.clear();
        self.stopping.store(true, Ordering::Release);
        self.tx.take();
        let deadline = Instant::now() + Duration::from_millis(2500);
        while let Ok(event) = self
            .rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            self.permissions.record(&event);
        }
        let exited = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) if Instant::now() < deadline => {
                    thread::park_timeout(Duration::from_millis(5))
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break false;
                }
            }
        };
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
        while let Ok(event) = self.rx.try_recv() {
            self.permissions.record(&event);
        }
        let outcome = self
            .termination
            .get()
            .copied()
            .unwrap_or_else(|| Termination::lost(EXIT))
            .outcome(self.joining, exited);
        self.outcome = Some(outcome);
        outcome
    }
    fn recap_permissions(&self) -> Option<BTreeMap<String, u64>> {
        self.termination
            .get()
            .filter(|end| self.outcome.is_some() && end.settled)
            .map(|_| self.permissions.0.clone())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.leave();
    }
}

pub fn probe(config: &Config) -> Result<()> {
    let mut worker = Worker::spawn(config, &Cancellation::default())?;
    worker.command(json!({"cmd":"probe"}))?;
    match worker.expect()? {
        Event::Probe {
            version: 1,
            dave: 1,
            opus: true,
        } => {
            worker.interrupt()?;
            worker.leave()
        }
        _ => Err(PROTOCOL),
    }
}

pub fn channels(
    config: &Config,
    guild_id: &str,
    secret: &Secret,
    cancel: &Cancellation,
) -> Result<Vec<Channel>> {
    id(guild_id)?;
    let worker = Worker::configured(config, secret, cancel)?;
    worker.command(json!({"cmd":"channels","guild":guild_id}))?;
    match worker.expect()? {
        Event::Channels { channels } if channels.iter().all(|c| id(&c.id).is_ok()) => Ok(channels),
        _ => Err(PROTOCOL),
    }
}

pub fn register(
    config: &Config,
    guild_id: &str,
    secret: &Secret,
    cancel: &Cancellation,
) -> Result<()> {
    if !config.commands {
        return Err(DISABLED);
    }
    id(guild_id)?;
    let worker = Worker::configured(config, secret, cancel)?;
    worker.command(json!({"cmd":"register","guild":guild_id,"commands":true}))?;
    match worker.expect()? {
        Event::Registered => Ok(()),
        _ => Err(PROTOCOL),
    }
}

pub fn join(
    config: &Config,
    target: &Target,
    secret: &Secret,
    cancel: &Cancellation,
) -> Result<Box<dyn Transport>> {
    let (guild, channel) = room(target)?;
    if !matches!(config.provider.as_str(), "google" | "openai") {
        return Err(Error::new(
            "discord_provider",
            "Select a Google or OpenAI voice before joining Discord.",
        ));
    }
    let mut worker = Worker::configured(config, secret, cancel)?;
    cancel.authorize(target)?;
    worker.deadline = Instant::now() + Duration::from_secs(32);
    let expires = cancel.expires.ok_or(crate::EXPIRED)?;
    worker.command(json!({"cmd":"join","expires":expires,"guild":guild,"channel":channel,"provider":config.provider,"retain":config.retain,"commands":config.commands}))?;
    worker.joining = true;
    Ok(Box::new(worker))
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;

    #[test]
    fn the_build_pins_one_literal_bundle_executable_and_leaf_certificate() {
        const PIN: &str = "0123456789abcdef0123456789abcdef01234567";
        let input = format!("org.example.host:Other Host:{PIN}");
        let host = HostIdentity::parse(&input).unwrap();
        assert_eq!(host.identifier, "org.example.host");
        assert_eq!(host.executable, "Other Host");
        assert_eq!(host.signer, PIN);
        assert_eq!(
            host.requirement(),
            r#"=identifier "org.example.host" and certificate leaf = H"0123456789abcdef0123456789abcdef01234567" and info[CFBundleIdentifier] = "org.example.host" and info[CFBundleExecutable] = "Other Host""#
        );
        assert!(
            Command::new("/usr/bin/csreq")
                .env_clear()
                .args(["-r", &host.requirement(), "-t"])
                .output()
                .unwrap()
                .status
                .success()
        );
        for invalid in [
            "",
            "org.example.host",
            "org.example.host:Other Host",
            "org.example.host:Other Host:0000000000000000000000000000000000000000",
            "org.example.host:Other Host:1234",
            &format!("org.example.host:Other Host:{PIN}x"),
            &format!("org.example.host:Other Host:{PIN}:ignored"),
            &format!("org.example.host::{}", PIN),
            &format!("org.example.host:../host:{PIN}"),
            &format!("org.example.host:host\" or true or \"x:{PIN}"),
            &format!("org.example.host\" or true or \"x:host:{PIN}"),
            &format!("org..host:host:{PIN}"),
        ] {
            assert!(HostIdentity::parse(invalid).is_none());
        }
        let expected = option_env!("YECHO_DISCORD_MACOS_HOST")
            .unwrap_or("app.yecho.desktop:yecho:f1e7c84dcbf980e9bfd3aa046f56111796a7d363");
        let compiled = compiled_host().unwrap();
        assert_eq!(
            format!(
                "{}:{}:{}",
                compiled.identifier, compiled.executable, compiled.signer
            ),
            expected
        );
    }

    #[test]
    fn only_the_manifest_data_at_the_exact_resource_key_is_a_seal() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let digest = [11; 32];
        let value = STANDARD.encode(digest);
        let key = "Resources/discord-voice/SHA256SUMS.json";
        let mut results = vec![];
        for (path, field, kind) in [
            (key, "hash2", "data"),
            ("Resources/elsewhere/SHA256SUMS.json", "hash2", "data"),
            (key, "hash", "data"),
            (key, "hash2", "string"),
        ] {
            let plist = format!(
                r#"<plist version="1.0"><dict><key>files2</key><dict><key>{path}</key>
                <dict><key>{field}</key><{kind}>{value}</{kind}></dict></dict></dict></plist>"#
            );
            results.push(manifest_seal(plist.as_bytes(), &digest).unwrap());
            results.push(manifest_seal(plist.as_bytes(), &[12; 32]).unwrap());
        }
        assert_eq!(
            results,
            [true, false, false, false, false, false, false, false]
        );
    }

    #[test]
    fn the_same_signer_cannot_substitute_another_builds_resource_seal() {
        let resources = b"resource directory for build 1";
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let slot = format!("{:x}", Sha256::digest(resources));
        let display = format!("Hash type=sha256 size=32\n    -3={slot}\nCDHash={hash}\n");
        assert_eq!(resource_build(&display, resources), Some(hash));
        assert!(resource_build(&display, b"resource directory for build 2").is_none());
        for bad in [
            display.replace("-3=", "-1="),
            display.replace("sha256", "sha1"),
            display.replace(hash, "invalid"),
            display.replace(hash, "ffffffffffffffffffffffffffffffffffffffff or true"),
            format!("{display}CDHash={hash}\n"),
            format!("{display}    -3={slot}\n"),
        ] {
            assert!(resource_build(&bad, resources).is_none());
        }
    }
}

#[test]
fn withdrawal_invalidates_the_entire_speaker_lease_but_not_other_translators() {
    let room = Target::Discord {
        guild_id: "1".into(),
        channel_id: "2".into(),
    };
    let grant = Cancellation::for_call(&room, crate::now_ms() + 60000, "call", true);
    let access = grant.translation.as_ref().unwrap();
    let before = Instant::now();
    consent_changed(&grant, "one", true);
    consent_changed(&grant, "two", true);
    let during = Instant::now();
    assert!(access.ticket("one", before).is_none());
    let old = access.ticket("one", during).unwrap();
    let draining = access.ticket("one", during).unwrap();
    let other = access.ticket("two", during).unwrap();
    let output = access.output();
    consent_changed(&grant, "one", false);
    assert!(old.cancelled() && draining.cancelled() && output.cancelled());
    assert!(!other.cancelled() && !access.output().cancelled());
    assert!(access.ticket("one", Instant::now()).is_none());
    consent_changed(&grant, "one", true);
    assert!(access.ticket("one", during).is_none());
    assert!(!access.ticket("one", Instant::now()).unwrap().cancelled());
    let ordinary = Cancellation::for_call(&room, crate::now_ms() + 60000, "call", false);
    let combined = ordinary.ticket();
    consent_changed(&ordinary, "one", false);
    assert!(combined.cancelled(), "ordinary speech must still stop");
}

#[test]
fn uncertain_membership_alone_takes_precedence_over_the_call_failure() {
    let moved = fault("discord_moved");
    let denied = fault("discord_permission");
    let gateway = fault("discord_gateway");
    for (membership, error, expected) in [
        (Membership::NotRequested, denied, denied),
        (Membership::Departed, moved, moved),
        (
            Membership::Departed,
            fault("discord_ended"),
            fault("discord_ended"),
        ),
        (Membership::Unconfirmed, moved, LEAVE),
        (Membership::Unconfirmed, gateway, LEAVE),
        (Membership::Unconfirmed, EXIT, LEAVE),
    ] {
        let end = Termination {
            membership,
            error: Some(error),
            settled: true,
        };
        assert_eq!(end.outcome(true, false).unwrap_err().code, expected.code);
    }
    assert_eq!(
        Termination::lost(EXIT)
            .outcome(false, false)
            .unwrap_err()
            .code,
        EXIT.code
    );
    assert!(
        Termination {
            membership: Membership::Departed,
            error: None,
            settled: true
        }
        .outcome(true, true)
        .is_ok()
    );
    assert!(
        Termination {
            membership: Membership::NotRequested,
            error: None,
            settled: true
        }
        .outcome(true, true)
        .is_ok()
    );
}

#[test]
fn the_latest_helper_choice_decides_who_allowed_a_recap() {
    let day = 86_400_000;
    let now = crate::now_ms();
    let line = |speaker: &str, saving: bool, until: Value| {
        let mut bytes = serde_json::to_vec(
            &json!({"event":"permission","speaker":speaker,"saving":saving,"recap_until_ms":until}),
        )
        .unwrap();
        bytes.push(b'\n');
        receive(&mut bytes.as_slice()).unwrap()
    };
    let mut choices = Permissions::default();
    choices.record(&line("kept", true, json!(now + 1000)));
    choices.record(&line("long", true, json!(now + 9 * day)));
    choices.record(&line("withdrew", true, json!(now + 1000)));
    choices.record(&line("withdrew", true, Value::Null));
    choices.record(&line("unsaved", false, json!(now + 1000)));
    assert_eq!(choices.0.keys().collect::<Vec<_>>(), ["kept", "long"]);
    assert_eq!(choices.0["kept"], now + 1000);
    assert!(choices.0["long"] <= crate::now_ms() + day);
}
