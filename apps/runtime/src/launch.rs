use crate::LocalAuth;
use crate::server;
use crate::services::{Identity, Services};
use compio::io::{AsyncRead, AsyncWriteExt};
use compio::net::{TcpListener, TcpStream};
use futures_util::FutureExt as _;
use maitake_sync::WaitQueue;
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ycoding_core::exec::{CorePool, ReadPool, TaskHandle};
use ycoding_core::resources::{catalog::models_dev, config};
use ycoding_core::ycoding_schema::{
    JsonObject, JsonValue, LosslessString, parse_json, stringify_json,
};
use ycoding_core::ycoding_store::{Metadata, Options, Store, native};
use ycoding_protocol::connection::Budgets;

pub mod trials;

include!(concat!(env!("OUT_DIR"), "/bundled_models.rs"));

pub const BETA_NAMESPACE: &str = "ycoding-beta";
pub(crate) const FRONTEND_EXECUTABLE_KEY: &str = "YCODING_FRONTEND_EXECUTABLE";
pub const CHROME_DISCOVERY_FILENAME: &str = "chrome-service.json";

pub fn namespace(channel: &str) -> &'static str {
    if channel == "beta" {
        BETA_NAMESPACE
    } else {
        "ycoding"
    }
}

pub const EXIT_OK: u8 = 0;
pub const EXIT_FAILURE: u8 = 1;
pub const EXIT_USAGE: u8 = 2;

pub const USAGE: &str = "\
Usage: ycoding-runtime [serve] [--hostname <host>] [--port <port>] [--service | --stdio] [--cors <origin>] [--meeting]
       ycoding-runtime compact
       ycoding-runtime config update [--check]
       ycoding-runtime config restore
       ycoding-runtime harness status
       ycoding-runtime harness preview <relative-path-to-Cargo.toml>
       ycoding-runtime harness start <relative-path-to-Cargo.toml>
       ycoding-runtime harness discover <relative-path-to-Cargo.toml> <study.md> <transfer.md> <evaluation.md>
       ycoding-runtime harness learning
       ycoding-runtime harness revert-learning <current-revision> <previous-revision>
       ycoding-runtime harness results [<trial-id>]
       ycoding-runtime harness cancel <trial-id>
       ycoding-runtime harness revert <current-revision> <previous-revision>
       ycoding-runtime harness restore
       ycoding-runtime harness report <paired-json-file>
       ycoding-runtime harness validate <user|repository> <resource> <before-file> <after-file>
       ycoding-runtime harness adopt <user|repository> <resource> <before-file> <after-file>
       ycoding-runtime harness rollback <transaction-id> <before-file> <after-file>
       ycoding-runtime harness plugin-init <identity> <binary>

Run from the Git root. Preview checks the committed Cargo task and limits locally.
Only start uses a model. Discover compares local Git lookups on three distinct
committed docs/okf concepts. Both require harness.trials: true in global
settings and an idle, closed runtime store. Learning reads the local evidence.
Use results or status for trial IDs. Revert restores only the previous guidance.

Options:
  --hostname <host>  Bind hostname or IP address (default 127.0.0.1)
  --port <port>      Bind port, 0-65535; 0 selects an ephemeral port
  --service          Run as the managed background service
  --stdio            Print one JSON readiness line and stop when stdin closes
  --cors <origin>    Allow one additional WebSocket origin (repeatable)
  --meeting          Start the Meeting runtime for each Location the server composes
  --frontend-executable <path>  Installed frontend executable owning native assets
  --paths           Print resolved global paths as JSON without starting
  -h, --help         Print this help
  -V, --version      Print the runtime version
";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Default,
    Service,
    Stdio,
}

#[derive(Clone, Debug)]
pub struct LaunchConfig {
    pub mode: Mode,
    pub hostname: String,
    pub port: Option<u16>,
    pub cors: Vec<String>,
    pub meeting: bool,
    pub password: String,
    pub password_generated: bool,
    pub version: String,
    pub channel: String,
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub roots: config::Roots,
    pub storage: Storage,
    pub environment: BTreeMap<String, String>,
    pub startup_error_file: Option<PathBuf>,
    pub repair: Option<Repair>,
}

#[derive(Clone, Debug)]
pub struct Repair {
    pub builtin_settings: bool,
    pub sign_ins: PathBuf,
    pub scratch: PathBuf,
}

#[derive(Clone, Debug)]
pub enum Storage {
    Memory { analytics: PathBuf },
    File(FileStorage),
}

#[derive(Clone, Debug)]
pub struct FileStorage {
    pub file: PathBuf,
    pub lease: PathBuf,
    pub analytics: PathBuf,
    pub slot: bool,
}

impl Storage {
    pub fn analytics(&self) -> &Path {
        match self {
            Self::Memory { analytics } => analytics,
            Self::File(storage) => &storage.analytics,
        }
    }
}

#[derive(Debug)]
pub enum LaunchError {
    Usage(String),
    Message(String),
    Owned,
    Starting(String),
    Io(io::Error),
    Production(crate::Failure),
    CoreShutdown(crate::Failure),
    Owner(crate::Report),
    Shutdown {
        first: Box<LaunchError>,
        later: Vec<LaunchError>,
    },
}

impl LaunchError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Owned => "owned",
            Self::Starting(_) => "starting",
            Self::Shutdown { first, .. } => first.code(),
            _ => "failed",
        }
    }

    pub fn startup_report(&self) -> String {
        format!("{}\t{}", self.code(), one_line(&self.to_string()))
    }
}

pub(crate) fn one_line(text: &str) -> String {
    text.split(['\r', '\n', '\t'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(600)
        .collect()
}

impl fmt::Display for LaunchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(message) | Self::Message(message) | Self::Starting(message) => {
                formatter.write_str(message)
            }
            Self::Owned => formatter.write_str(STORE_OWNED),
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Owner(report) => {
                formatter.write_str("production owner shutdown failed")?;
                for failure in &report.failures {
                    match failure {
                        crate::production::owner::OwnerFailure::Runtime(failure) => write!(
                            formatter,
                            ": {}",
                            crate::production::shutdown_reason(failure)
                        )?,
                        crate::production::owner::OwnerFailure::Library(error) => {
                            write!(formatter, ": library executor error {}", error.code)?
                        }
                        crate::production::owner::OwnerFailure::Join(reason) => {
                            write!(formatter, ": {reason}")?
                        }
                    }
                }
                Ok(())
            }
            Self::Production(crate::Failure::ServiceUnavailable { service, message }) => {
                write!(formatter, "{service}: {message}")
            }
            Self::Production(failure) => {
                write!(formatter, "{}: unavailable", production_stage(failure))
            }
            Self::CoreShutdown(failure) => write!(
                formatter,
                "production shutdown failed: {}",
                crate::production::shutdown_reason(failure)
            ),
            Self::Shutdown { first, later } => {
                write!(formatter, "{first}")?;
                for error in later {
                    write!(formatter, "; additional shutdown failure: {error}")?;
                }
                Ok(())
            }
        }
    }
}

fn production_stage(failure: &crate::Failure) -> &str {
    let message = match failure {
        crate::Failure::ServiceUnavailable { service, .. } => return service,
        crate::Failure::Unavailable(message) => message,
        _ => return "production",
    };
    let primary = message
        .split_once("; cleanup failure: ")
        .map_or(message.as_str(), |(primary, _)| primary);
    match primary {
        "production owner admission is closed" => "production owner",
        "Location guardrail directory is unavailable" | "stored Location is not representable" => {
            "Location guardrail directories"
        }
        "Pending Form checkpoint is invalid"
        | "Pending Form owner is invalid"
        | "Pending Form restoration failed" => "Pending Form restoration",
        "Native Dots services are unavailable" => "Native Dots",
        "Relay MCP is unavailable" | "Relay MCP authorization already has a backend owner" => {
            "Relay MCP"
        }
        "MCP Events already has a backend owner" => "MCP Events",
        _ => match primary.strip_suffix(" unavailable") {
            Some(
                stage @ ("account catalog"
                | "agent configuration"
                | "built-in agent catalog"
                | "Claude account source"
                | "Claude account store"
                | "composition runtime"
                | "computer Electron bridge"
                | "Goal decision subscription"
                | "Interaction attachments"
                | "Interaction helper"
                | "Interaction helper discovery"
                | "Interaction platforms"
                | "interrupted steps"
                | "managed attachments"
                | "managed task recovery"
                | "MCP Events authorization"
                | "MCP Events capture"
                | "model catalog"
                | "model catalog events"
                | "native account methods"
                | "notification outbox"
                | "process-global Session execution"
                | "Project admitted input resumption"
                | "Project notification recovery"
                | "Project notification subscription"
                | "Project runtime"
                | "provider context"
                | "provider execution"
                | "provider usage"
                | "remote control"
                | "review reconciliation"
                | "ripgrep acquisition"
                | "runtime directories"
                | "session cleanup startup"
                | "Session status feed"
                | "Session store"
                | "shell ledger"
                | "shell process reconciliation"
                | "sleep keep-awake holds"
                | "stale tasks"
                | "stored autonomy"
                | "task notifications subscription"
                | "wellknown source"),
            ) => stage,
            _ => "production",
        },
    }
}

impl std::error::Error for LaunchError {}

impl From<io::Error> for LaunchError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigOperation {
    Update,
    Check,
    Restore,
}

#[derive(Debug)]
pub enum Parsed {
    Run(Box<LaunchConfig>),
    Help,
    Version(String),
    Paths(String),
    Compact(Storage),
    Config {
        directory: PathBuf,
        operation: ConfigOperation,
    },
    HarnessReport(PathBuf),
    HarnessTrial {
        roots: Box<config::Roots>,
        action: trials::Action,
    },
    HarnessLessons {
        roots: Box<config::Roots>,
        restore: bool,
    },
    HarnessPluginInit {
        roots: Box<config::Roots>,
        identity: String,
        binary: PathBuf,
    },
    HarnessAdopt {
        roots: Box<config::Roots>,
        operation: HarnessOperation,
        before: PathBuf,
        after: PathBuf,
    },
}

#[derive(Debug)]
pub enum HarnessOperation {
    Adopt {
        scope: String,
        path: String,
        validate_only: bool,
    },
    Rollback {
        transaction: String,
    },
}

pub fn parse_launch(
    args: &[String],
    env: impl Fn(&str) -> Option<String>,
) -> Result<Parsed, LaunchError> {
    if let [group, help] = args
        && group == "harness"
        && matches!(help.as_str(), "-h" | "--help")
    {
        return Ok(Parsed::Help);
    }
    if let [group, action, file] = args
        && group == "harness"
        && action == "report"
    {
        return Ok(Parsed::HarnessReport(PathBuf::from(file)));
    }
    let resolve_version = || {
        env("YCODING_VERSION")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| {
                option_env!("YCODING_VERSION")
                    .filter(|value| !value.is_empty())
                    .unwrap_or(env!("CARGO_PKG_VERSION"))
                    .to_string()
            })
    };
    let lessons = match args {
        [group, action] if group == "harness" && action == "status" => Some(false),
        [group, action] if group == "harness" && action == "restore" => Some(true),
        _ => None,
    };
    let trial = trials::parse(args)?;
    let plugin_init = match args {
        [group, action, identity, binary] if group == "harness" && action == "plugin-init" => {
            Some((identity, binary))
        }
        _ => None,
    };
    let adoption = if lessons.is_none()
        && trial.is_none()
        && plugin_init.is_none()
        && args.first().is_some_and(|arg| arg == "harness")
    {
        match args {
            [_, action, scope, path, before, after]
                if matches!(action.as_str(), "adopt" | "validate")
                    && matches!(scope.as_str(), "user" | "repository") =>
            {
                Some((
                    HarnessOperation::Adopt {
                        scope: scope.clone(),
                        path: path.clone(),
                        validate_only: action == "validate",
                    },
                    before,
                    after,
                ))
            }
            [_, action, transaction, before, after] if action == "rollback" => Some((
                HarnessOperation::Rollback {
                    transaction: transaction.clone(),
                },
                before,
                after,
            )),
            _ => {
                return Err(LaunchError::Usage(
                    "invalid harness operation or arguments".into(),
                ));
            }
        }
    } else {
        None
    };
    let compact = args.first().is_some_and(|arg| arg == "compact");
    if compact && args.len() > 1 {
        return Err(LaunchError::Usage(format!("Unknown argument: {}", args[1])));
    }
    let configure = if args.first().is_some_and(|arg| arg == "config") {
        match args[1..].iter().map(String::as_str).collect::<Vec<_>>()[..] {
            [] | ["-h" | "--help"] | ["update" | "restore", "-h" | "--help"] => {
                return Ok(Parsed::Help);
            }
            ["update"] => Some(ConfigOperation::Update),
            ["update", "--check"] => Some(ConfigOperation::Check),
            ["restore"] => Some(ConfigOperation::Restore),
            _ => {
                return Err(LaunchError::Usage(
                    "invalid config operation or arguments".into(),
                ));
            }
        }
    } else {
        None
    };
    let mut position = if lessons.is_some()
        || trial.is_some()
        || adoption.is_some()
        || plugin_init.is_some()
        || configure.is_some()
        || compact
    {
        args.len()
    } else {
        usize::from(args.first().is_some_and(|arg| arg == "serve"))
    };
    let mut hostname = None::<String>;
    let mut port = None::<u16>;
    let mut cors = Vec::new();
    let mut service = false;
    let mut stdio = false;
    let mut paths = false;
    let mut meeting = false;
    let mut frontend_executable = None;
    while position < args.len() {
        let arg = &args[position];
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let take = |position: &mut usize| -> Result<String, LaunchError> {
            if let Some(value) = &inline {
                return Ok(value.clone());
            }
            *position += 1;
            args.get(*position)
                .filter(|value| !value.starts_with("--"))
                .cloned()
                .ok_or_else(|| LaunchError::Usage(format!("{flag} requires a value")))
        };
        if inline.is_some()
            && matches!(
                flag,
                "--service" | "--stdio" | "--meeting" | "--paths" | "--help" | "--version"
            )
        {
            return Err(LaunchError::Usage(format!(
                "{flag} does not accept a value"
            )));
        }
        match flag {
            "-h" | "--help" => return Ok(Parsed::Help),
            "-V" | "--version" => return Ok(Parsed::Version(resolve_version())),
            "--hostname" => hostname = Some(take(&mut position)?),
            "--frontend-executable" => {
                let value = take(&mut position)?;
                let path = std::path::Path::new(&value);
                if !path.is_absolute() || path.file_name().is_none() || value.contains('\0') {
                    return Err(LaunchError::Usage(
                        "--frontend-executable requires an absolute executable path".into(),
                    ));
                }
                frontend_executable = Some(value);
            }
            "--frontend-arguments" => {
                return Err(LaunchError::Usage(
                    "--frontend-arguments is unsupported".into(),
                ));
            }
            "--port" => {
                let value = take(&mut position)?;
                port = Some(value.parse::<u16>().map_err(|_| {
                    LaunchError::Usage(format!("Port must be between 0 and 65535, got {value}"))
                })?);
            }
            "--cors" => cors.push(take(&mut position)?),
            "--service" => service = true,
            "--stdio" => stdio = true,
            "--paths" => paths = true,
            "--meeting" => meeting = true,
            _ => return Err(LaunchError::Usage(format!("Unknown argument: {arg}"))),
        }
        position += 1;
    }
    if service && stdio {
        return Err(LaunchError::Usage(
            "--service and --stdio cannot be combined".into(),
        ));
    }
    let mode = if service {
        Mode::Service
    } else if stdio {
        Mode::Stdio
    } else {
        Mode::Default
    };
    let version = resolve_version();
    let channel = env("YCODING_CHANNEL")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "local".to_string());
    let database = env("YCODING_DB").filter(|value| !value.is_empty());
    let home = env("HOME")
        .or_else(|| env("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| LaunchError::Message("cannot resolve the home directory".into()))?;
    let environment = [
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "YCODING_CONFIG_DIR",
        "YCODING_CONFIG",
        "YCODING_CONFIG_CONTENT",
        "YCODING_CONFIG_PROJECT_DISABLE",
        "YCODING_DISABLE_PROJECT_CONFIG",
        "YCODING_MODELS_URL",
        "YCODING_MODELS_PATH",
        "YCODING_DISABLE_MODELS_FETCH",
        "YCODING_TEST_HOME",
    ]
    .into_iter()
    .filter_map(|key| {
        env(key)
            .filter(|v| !v.is_empty())
            .map(|v| (key.to_string(), v))
    })
    .chain(frontend_executable.map(|value| (FRONTEND_EXECUTABLE_KEY.into(), value)))
    .collect::<BTreeMap<_, _>>();
    let temp = env("TMPDIR")
        .or_else(|| env("TEMP"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let mut roots = config::Roots::runtime(&home, &temp, &environment).map_err(message)?;
    roots.apply_channel(&channel, &environment);
    if let Some(action) = trial {
        return Ok(Parsed::HarnessTrial {
            roots: Box::new(roots),
            action,
        });
    }
    let repair_settings = env("YCODING_REPAIR_SETTINGS").filter(|value| !value.is_empty());
    if !paths
        && lessons.is_none()
        && configure != Some(ConfigOperation::Check)
        && repair_settings.is_none()
    {
        roots
            .migrate_legacy(&channel, &environment)
            .map_err(message)?;
    }
    if let Some(restore) = lessons {
        return Ok(Parsed::HarnessLessons {
            roots: Box::new(roots),
            restore,
        });
    }
    if let Some((identity, binary)) = plugin_init {
        return Ok(Parsed::HarnessPluginInit {
            roots: Box::new(roots),
            identity: identity.to_owned(),
            binary: PathBuf::from(binary),
        });
    }
    if let Some((operation, before, after)) = adoption {
        return Ok(Parsed::HarnessAdopt {
            roots: Box::new(roots),
            operation,
            before: PathBuf::from(before),
            after: PathBuf::from(after),
        });
    }
    if let Some(operation) = configure {
        return Ok(Parsed::Config {
            directory: roots.config,
            operation,
        });
    }
    let repair = match repair_settings.as_deref() {
        None => None,
        Some(settings @ ("user" | "builtin")) => {
            if mode == Mode::Service || database.as_deref() != Some(":memory:") {
                return Err(LaunchError::Message(
                    "YCODING_REPAIR_SETTINGS needs a private runtime with YCODING_DB=:memory:"
                        .into(),
                ));
            }
            let repair = Repair {
                builtin_settings: settings == "builtin",
                sign_ins: roots.data.clone(),
                scratch: roots.tmp.join(format!("repair-{}", source_epoch()?)),
            };
            roots.data = repair.scratch.join("data");
            roots.state = repair.scratch.join("state");
            roots.log = repair.scratch.join("log");
            if repair.builtin_settings {
                roots.config = repair.scratch.join("config");
            }
            Some(repair)
        }
        Some(_) => {
            return Err(LaunchError::Message(
                "YCODING_REPAIR_SETTINGS must be user or builtin".into(),
            ));
        }
    };
    let config_dir = roots.config.clone();
    let state_dir = roots.state.clone();
    if compact {
        let storage = select_storage(
            &channel,
            &roots,
            database.as_deref(),
            env("YCODING_DISABLE_CHANNEL_DB").is_some_and(|value| value == "1" || value == "true"),
        )?;
        return Ok(Parsed::Compact(storage));
    }
    if paths {
        let mut object = JsonObject::new();
        for (key, path) in [
            ("config", &roots.config),
            ("state", &roots.state),
            ("data", &roots.data),
            ("cache", &roots.cache),
        ] {
            object.insert(
                key.into(),
                JsonValue::String(path.to_string_lossy().as_ref().into()),
            );
        }
        object.insert(
            "namespace".into(),
            JsonValue::String(namespace(&channel).into()),
        );
        object.insert(
            "serviceFilename".into(),
            JsonValue::String(service_filename(&channel).into()),
        );
        return Ok(Parsed::Paths(stringify_json(&JsonValue::Object(object))));
    }

    let service_config = if mode == Mode::Service {
        read_service_config(&config_dir.join(service_filename(&channel)))
    } else {
        None
    };
    if hostname.is_none() {
        hostname = service_config
            .as_ref()
            .and_then(|value| json_string(value, "hostname"));
    }
    if port.is_none() {
        port = service_config
            .as_ref()
            .and_then(|value| json_u16(value, "port"));
    }
    if mode == Mode::Service && port.is_none() {
        port = Some(default_service_port(&channel));
    }
    let configured_password = if mode == Mode::Service {
        service_config
            .as_ref()
            .and_then(|value| json_string(value, "password"))
            .filter(|value| !value.is_empty())
    } else {
        env("YCODING_PASSWORD")
            .filter(|value| !value.is_empty())
            .or_else(|| env("YCODING_SERVER_PASSWORD").filter(|value| !value.is_empty()))
    };
    let password_generated = configured_password.is_none();
    let password = match configured_password {
        Some(password) if !password.is_empty() => password,
        _ => random_password()?,
    };
    Ok(Parsed::Run(Box::new(LaunchConfig {
        mode,
        hostname: hostname.unwrap_or_else(|| "127.0.0.1".to_string()),
        port,
        cors,
        meeting,
        password,
        password_generated,
        version,
        storage: match &repair {
            Some(repair) => Storage::Memory {
                analytics: repair.scratch.join("analytics"),
            },
            None => select_storage(
                &channel,
                &roots,
                database.as_deref(),
                env("YCODING_DISABLE_CHANNEL_DB")
                    .is_some_and(|value| value == "1" || value == "true"),
            )?,
        },
        repair,
        channel,
        config_dir,
        state_dir,
        roots,
        environment,
        startup_error_file: env("YCODING_SERVICE_STARTUP_ERROR_FILE")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from),
    })))
}

pub fn configure(
    directory: &std::path::Path,
    operation: ConfigOperation,
) -> Result<(String, u8), LaunchError> {
    use ycoding_core::resources::config::shipped::{self, Action};

    let check = operation == ConfigOperation::Check;
    let report = match operation {
        ConfigOperation::Restore => shipped::restore(directory),
        ConfigOperation::Update | ConfigOperation::Check => shipped::update(directory, check),
    }
    .map_err(message)?;
    let mut lines = report
        .changes
        .iter()
        .map(|(action, path)| match action {
            Action::Added => format!("added     {path}"),
            Action::Updated => format!("updated   {path}"),
            Action::Restored => format!("restored  {path}"),
            Action::Removed => format!("removed   {path}"),
            Action::Kept(reason) => format!("kept      {path} ({reason})"),
        })
        .collect::<Vec<_>>();
    let count = |matches: fn(&Action) -> bool| {
        report
            .changes
            .iter()
            .filter(|(action, _)| matches(action))
            .count()
    };
    let kept = count(|action| matches!(action, Action::Kept(_)));
    let changed = report.changes.len() - kept;
    let directory = directory.display();
    let saved_edits = report
        .saved_edits
        .as_deref()
        .map(|edits| format!("Your edited files were saved in {}", edits.display()));
    if operation == ConfigOperation::Restore {
        let restored = count(|action| matches!(action, Action::Restored));
        let removed = count(|action| matches!(action, Action::Removed));
        let backup = report.backup.as_deref().unwrap_or(std::path::Path::new(""));
        lines.push(if changed == 0 {
            format!("Already restored from {}", backup.display())
        } else {
            format!(
                "{restored} restored, {removed} removed, {kept} kept from {}",
                backup.display()
            )
        });
        lines.extend(saved_edits);
        return Ok((lines.join("\n"), EXIT_OK));
    }
    if changed == 0 {
        lines.push(format!("Already up to date: {directory}"));
        return Ok((lines.join("\n"), EXIT_OK));
    }
    let added = count(|action| matches!(action, Action::Added));
    let updated = count(|action| matches!(action, Action::Updated));
    lines.push(format!(
        "{added} added, {updated} updated, {kept} kept, {} current in {directory}",
        report.current
    ));
    if check {
        lines.push("Nothing was written. Apply with: ycoding config update".into());
        return Ok((lines.join("\n"), EXIT_FAILURE));
    }
    if let Some(backup) = &report.backup {
        lines.push(format!("Previous files: {}", backup.display()));
        lines.push("Undo with: ycoding config restore".into());
    }
    lines.extend(saved_edits);
    Ok((lines.join("\n"), EXIT_OK))
}

pub fn compact_storage(storage: &Storage) -> Result<String, LaunchError> {
    let Storage::File(file) = storage else {
        return Err(LaunchError::Message(
            "cannot compact an in-memory store".into(),
        ));
    };
    if !file.file.try_exists()? {
        return Err(LaunchError::Message("store file does not exist".into()));
    }
    let before = std::fs::metadata(&file.file)?.len();
    let compacted = Store::compact(&file.file)
        .map_err(|error| LaunchError::Message(error.startup_guidance()))?;
    let after = std::fs::metadata(&file.file)?.len();
    if compacted {
        let reclaimed = before.saturating_sub(after);
        Ok(format!(
            "Compacted store: {} -> {} (reclaimed {})",
            format_bytes(before),
            format_bytes(after),
            format_bytes(reclaimed)
        ))
    } else {
        Ok(format!("Store already compact ({})", format_bytes(after)))
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub async fn build_production_services(
    owner: &crate::Handle,
    config: &LaunchConfig,
    client: ycoding_core::ycoding_store::Client,
) -> Result<Services, LaunchError> {
    build_services(
        owner,
        config,
        client,
        process_identity(config)?,
        None,
        prepare_launch(config),
    )
    .await
}

fn process_identity(config: &LaunchConfig) -> Result<Identity, LaunchError> {
    Ok(Identity {
        version: config.version.clone(),
        pid: u64::from(std::process::id()),
        source_epoch: source_epoch()?,
    })
}

struct LaunchInputs {
    production: crate::Production,
    options: crate::production::BootstrapOptions,
}

fn prepare_launch(config: &LaunchConfig) -> io::Result<LaunchInputs> {
    let started = Instant::now();
    let builtin_settings = config
        .repair
        .as_ref()
        .is_some_and(|repair| repair.builtin_settings);
    let production = crate::Production {
        configuration: config::LoadOptions {
            directory: if config.mode == Mode::Service {
                config.roots.home.clone()
            } else {
                std::env::current_dir()?
            },
            roots: config.roots.clone(),
            project: !builtin_settings
                && !truthy(
                    config
                        .environment
                        .get("YCODING_CONFIG_PROJECT_DISABLE")
                        .or_else(|| config.environment.get("YCODING_DISABLE_PROJECT_CONFIG")),
                ),
            file: config
                .environment
                .get("YCODING_CONFIG")
                .filter(|_| !builtin_settings)
                .map(PathBuf::from),
            content: config
                .environment
                .get("YCODING_CONFIG_CONTENT")
                .filter(|_| !builtin_settings)
                .cloned(),
            env: production_environment(config, std::env::vars()),
        },
        catalog: models_dev::Options {
            source: config
                .environment
                .get("YCODING_MODELS_URL")
                .cloned()
                .unwrap_or_else(|| "https://models.dev/api.json".into()),
            cache: config.roots.cache.join("models.json"),
            file: config
                .environment
                .get("YCODING_MODELS_PATH")
                .map(PathBuf::from),
            bundled: None,
            fetch: !truthy(config.environment.get("YCODING_DISABLE_MODELS_FETCH")),
            user_agent: format!("ycoding/{}", config.version),
        },
        steer: None,
        ripgrep: "rg".into(),
        meeting: config.meeting,
        analytics: config.storage.analytics().to_path_buf(),
    };
    let options = crate::production::BootstrapOptions {
        recover: config.mode == Mode::Service,
        ready: None,
        roots_initialized: true,
        operational_version: Some(config.version.clone()),
        sign_ins: config.repair.as_ref().map(|repair| repair.sign_ins.clone()),
        pending: Some(crate::production::LocalInputs::start(
            &production,
            BUNDLED_MODELS,
        )),
    };
    startup_stage("launch_inputs", started);
    Ok(LaunchInputs {
        production,
        options,
    })
}

async fn build_services(
    owner: &crate::Handle,
    config: &LaunchConfig,
    client: ycoding_core::ycoding_store::Client,
    identity: Identity,
    ready: Option<see::sync::Receiver<bool>>,
    inputs: io::Result<LaunchInputs>,
) -> Result<Services, LaunchError> {
    let LaunchInputs {
        mut production,
        mut options,
    } = inputs?;
    if matches!(config.storage, Storage::Memory { .. }) {
        ycoding_core::exec::fs::create_dir_all(&production.analytics).await?;
        production.analytics.push("reports");
    }
    options.ready = ready;
    let mut core = crate::Core::production_with_recovery(owner, client, production, options)
        .await
        .map_err(LaunchError::Production)?;
    core.launch_mode = config.mode;
    core.repair = config.repair.is_some();
    Ok(Services {
        identity,
        auth: LocalAuth::with_password(config.password.clone()),
        cors: config.cors.clone(),
        budgets: Budgets::default(),
        core: Some(core),
    })
}

fn production_environment(
    config: &LaunchConfig,
    inherited: impl IntoIterator<Item = (String, String)>,
) -> BTreeMap<String, String> {
    let mut environment = runtime_environment(inherited);
    if let Some(value) = config.environment.get(FRONTEND_EXECUTABLE_KEY) {
        environment.insert(FRONTEND_EXECUTABLE_KEY.into(), value.clone());
    }
    environment
}

fn runtime_environment(
    inherited: impl IntoIterator<Item = (String, String)>,
) -> BTreeMap<String, String> {
    inherited
        .into_iter()
        .filter(|(key, _)| {
            key != "YCODING_PASSWORD"
                && key != "YCODING_SERVER_PASSWORD"
                && key != FRONTEND_EXECUTABLE_KEY
                && key != "YCODING_FRONTEND_ARGUMENTS"
        })
        .collect()
}

pub fn health_json(identity: &Identity, moq_port: u16, certificates: &[String]) -> String {
    let mut object = JsonObject::new();
    object.insert(LosslessString::from("healthy"), JsonValue::Bool(true));
    object.insert(
        LosslessString::from("version"),
        JsonValue::String(LosslessString::from(identity.version.as_str())),
    );
    object.insert(
        LosslessString::from("pid"),
        JsonValue::Number(identity.pid as f64),
    );
    object.insert(
        LosslessString::from("sourceEpoch"),
        JsonValue::String(LosslessString::from(identity.source_epoch.as_str())),
    );
    let mut moq = JsonObject::new();
    moq.insert(
        LosslessString::from("port"),
        JsonValue::Number(f64::from(moq_port)),
    );
    moq.insert(
        LosslessString::from("certificateSha256"),
        JsonValue::Array(
            certificates
                .iter()
                .map(|digest| JsonValue::String(LosslessString::from(digest.as_str())))
                .collect(),
        ),
    );
    object.insert(LosslessString::from("moq"), JsonValue::Object(moq));
    stringify_json(&JsonValue::Object(object))
}

pub fn service_filename(channel: &str) -> String {
    match channel {
        "latest" => "service.json".to_string(),
        "local" => "service-local.json".to_string(),
        _ => format!("service-{}.json", sha1_hex(channel.as_bytes())),
    }
}

pub fn default_service_port(channel: &str) -> u16 {
    let digest = sha1(format!("ycoding:{channel}").as_bytes());
    let first = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
    (10_000 + first % 50_000) as u16
}

pub fn record_startup_error(config: &LaunchConfig, error: &LaunchError) {
    if config.mode != Mode::Service {
        if let Some(file) = &config.startup_error_file
            && !file.exists()
        {
            let _ = write_private(file, error.startup_report().as_bytes());
        }
        return;
    }
    if let Some(file) = &config.startup_error_file {
        let lease = std::fs::OpenOptions::new()
            .write(true)
            .open(service_lease_path(config))
            .ok();
        if lease
            .as_ref()
            .is_some_and(|lease| lease.try_lock().is_err())
            || config
                .state_dir
                .join(service_filename(&config.channel))
                .exists()
            || file.exists()
        {
            return;
        }
        let _ = write_private(file, error.startup_report().as_bytes());
    }
}

pub fn run(config: LaunchConfig, runtime: &compio::runtime::Runtime) -> Result<(), LaunchError> {
    run_inherited(config, runtime, None, None)
}

pub fn run_inherited(
    config: LaunchConfig,
    runtime: &compio::runtime::Runtime,
    data: Option<u32>,
    cleanup: Option<u32>,
) -> Result<(), LaunchError> {
    let pool_guard = PoolGuard::install()?;
    let parent = ycoding_core::extension::ParentOwner::inherit(data, cleanup)
        .map_err(|error| LaunchError::Message(format!("parent plugin descriptors: {error}")))?
        .map(Arc::new);
    let started = match &parent {
        Some(parent) => runtime
            .block_on(parent.start())
            .map_err(|error| LaunchError::Message(format!("parent plugin startup: {error}"))),
        None => Ok(()),
    };
    let mut pending_signals = None;
    let body =
        started.and_then(|()| run_started(config, runtime, parent.clone(), &mut pending_signals));
    let cleanup = runtime
        .block_on(crate::production::close_parent(parent.as_deref()))
        .map_err(LaunchError::CoreShutdown);
    drop(pool_guard);
    drop(pending_signals);
    crate::liveness::Deadline::process().disarm();
    launch_results([body, cleanup])
}

struct PoolGuard(Arc<CorePool>, Arc<ReadPool>);

impl PoolGuard {
    fn install() -> io::Result<Self> {
        let pool = CorePool::new(CorePool::default_cores())?;
        let read_pool = ReadPool::new(ReadPool::default_cores())?;
        CorePool::install_global(pool.clone());
        ReadPool::install_global(read_pool.clone());
        Ok(Self(pool, read_pool))
    }
}

impl Drop for PoolGuard {
    fn drop(&mut self) {
        ReadPool::clear_global();
        self.1.shutdown();
        CorePool::clear_global();
        self.0.shutdown();
    }
}

const STORE_OWNED: &str =
    "Another runtime owns the selected store. Stop its owner before retrying.";

fn lease_held(path: &Path) -> bool {
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .is_ok_and(|lease| matches!(lease.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
}

fn run_started(
    config: LaunchConfig,
    runtime: &compio::runtime::Runtime,
    parent: Option<Arc<ycoding_core::extension::ParentOwner>>,
    pending_signals: &mut Option<Signals>,
) -> Result<(), LaunchError> {
    let started = Instant::now();
    // A managed owner takes this channel's election lease before the store
    // lease and releases the store first, so a held election lease means an
    // owner of this channel is starting or retiring and admission waits for it.
    // Otherwise another channel's service or a private runtime owns the store:
    // yield, and record why so the launching client fails at once instead of
    // waiting for a registration that cannot appear.
    if config.mode == Mode::Service
        && let Storage::File(storage) = &config.storage
        && lease_held(&storage.lease)
        && !lease_held(&service_lease_path(&config))
    {
        if let Some(file) = &config.startup_error_file {
            write_private(file, LaunchError::Owned.startup_report().as_bytes())?;
        }
        return Ok(());
    }
    let mut managed = if config.mode == Mode::Service {
        match runtime.block_on(ManagedLaunch::admit(&config))? {
            Some(managed) => Some(managed),
            None => return Ok(()),
        }
    } else {
        None
    };
    let body = run_bootstrap(&config, runtime, &mut managed, parent, started);
    let exit_code = if body.is_ok() { 0 } else { 1 };
    let cleanup = match managed.as_mut() {
        Some(managed) => runtime.block_on(managed.finish(pending_signals, exit_code)),
        None => Ok(()),
    };
    launch_results([body, cleanup])
}

fn run_bootstrap(
    config: &LaunchConfig,
    runtime: &compio::runtime::Runtime,
    managed: &mut Option<ManagedLaunch>,
    parent: Option<Arc<ycoding_core::extension::ParentOwner>>,
    started: Instant,
) -> Result<(), LaunchError> {
    if managed
        .as_ref()
        .is_some_and(|managed| *managed.stopped.borrow())
    {
        return Ok(());
    }
    if let Err(error) = validate_storage(config) {
        return runtime.block_on(boot_failure(
            config,
            managed.as_mut(),
            BootFailure::Retained(error),
        ));
    }
    let _scratch = Scratch(match (&config.repair, &config.storage) {
        (Some(repair), _) => Some(repair.scratch.clone()),
        (None, Storage::Memory { analytics }) => Some(analytics.clone()),
        (None, Storage::File(_)) => None,
    });
    if let Err(error) = initialize_roots(config) {
        return runtime.block_on(boot_failure(
            config,
            managed.as_mut(),
            BootFailure::Retained(error),
        ));
    }
    let lease = match &config.storage {
        Storage::File(storage) => Some(
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&storage.lease),
        ),
        Storage::Memory { .. } => None,
    };
    let lease = match lease.transpose() {
        Ok(lease) => lease,
        Err(error) => {
            return runtime.block_on(boot_failure(
                config,
                managed.as_mut(),
                BootFailure::Retained(error.into()),
            ));
        }
    };
    if let Some(lease) = &lease {
        match lease.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) if managed.is_some() => {
                return match managed.as_mut() {
                    Some(managed) => {
                        let recorded = managed.record_failure(config, &LaunchError::Owned);
                        let closed = runtime.block_on(managed.close_http());
                        launch_results([recorded, closed])
                    }
                    None => Ok(()),
                };
            }
            Err(error) => {
                let error = match error {
                    std::fs::TryLockError::WouldBlock => LaunchError::Owned,
                    error => message(error),
                };
                return runtime.block_on(boot_failure(
                    config,
                    managed.as_mut(),
                    BootFailure::Retained(error),
                ));
            }
        }
    }
    let mut diagnostics = match ycoding_core::observability::install_with_nonpersistent_fallback(
        ycoding_core::observability::Options::new(
            &config.roots,
            &config.version,
            &config.channel,
            config.channel == "local",
        ),
    ) {
        Ok(diagnostics) => diagnostics,
        Err(error) => {
            return runtime.block_on(boot_failure(
                config,
                managed.as_mut(),
                BootFailure::Retained(message(error)),
            ));
        }
    };
    ycoding_core::ycoding_crash::correlate(diagnostics.run());
    if let Some(managed) = managed.as_mut() {
        managed.record_start(config, diagnostics.run());
    }
    let mut memory = match ycoding_core::observability::memory::start(diagnostics.debug_enabled()) {
        Ok(memory) => memory,
        Err(error) => {
            let body = runtime.block_on(boot_failure(
                config,
                managed.as_mut(),
                BootFailure::Retained(error.into()),
            ));
            return launch_results([body, diagnostics.close().map_err(message)]);
        }
    };
    startup_stage("launch_admission", started);
    let prepare_started = Instant::now();
    let existing_store = if managed.is_some() {
        let prepare_config = config.clone();
        let prepared = runtime.block_on(async {
            ycoding_core::exec::spawn_blocking(move || prepare_store(&prepare_config))
                .await
                .map_err(|error| BootFailure::Retained(message(error)))?
        });
        match prepared {
            Ok(existing) => existing,
            Err(error) => {
                let body = runtime.block_on(boot_failure(config, managed.as_mut(), error));
                return launch_results([
                    body,
                    memory.close().map_err(message),
                    diagnostics.close().map_err(message),
                ]);
            }
        }
    } else {
        match prepare_store(config) {
            Ok(existing) => existing,
            Err(error) => {
                let body = runtime.block_on(boot_failure(config, managed.as_mut(), error));
                return launch_results([
                    body,
                    memory.close().map_err(message),
                    diagnostics.close().map_err(message),
                ]);
            }
        }
    };
    startup_stage("store_prepare", prepare_started);
    if managed
        .as_ref()
        .is_some_and(|managed| *managed.stopped.borrow())
    {
        return launch_results([
            memory.close().map_err(message),
            diagnostics.close().map_err(message),
        ]);
    }
    let inputs = prepare_launch(config);
    let open_started = Instant::now();
    let store = if managed.is_some() {
        match runtime.block_on(HostedStore::open_off_reactor(
            config.clone(),
            existing_store,
        )) {
            Ok(store) => store,
            Err(error) => {
                let body = runtime.block_on(boot_failure(config, managed.as_mut(), error));
                return launch_results([
                    body,
                    memory.close().map_err(message),
                    diagnostics.close().map_err(message),
                ]);
            }
        }
    } else {
        match open_store(config, existing_store) {
            Ok(store) => HostedStore::Local(store),
            Err(error) => {
                let body = runtime.block_on(boot_failure(config, managed.as_mut(), error));
                return launch_results([
                    body,
                    memory.close().map_err(message),
                    diagnostics.close().map_err(message),
                ]);
            }
        }
    };
    startup_stage("store_open", open_started);
    let store_probe = crate::liveness::register_store_probe(store.client());
    let attached = diagnostics
        .attach_events(ycoding_core::event_feed::Feed::attach(&store.client()))
        .map_err(message);
    let (body, cleanup) = match attached {
        Ok(()) => {
            let joined = crate::ProductionOwner::scope_with_parent(runtime, parent, |owner| {
                let heartbeat = managed
                    .as_ref()
                    .and_then(|managed| managed.reactor.as_ref())
                    .map(|(heartbeat, _)| heartbeat.clone());
                let hosted = run_hosted(
                    &owner,
                    config,
                    store.client(),
                    managed.as_mut(),
                    started,
                    inputs,
                );
                let body = if let Some(heartbeat) = heartbeat {
                    let active = heartbeat.clone();
                    let idle = heartbeat;
                    ycoding_core::exec::drive_runtime_with_heartbeat(
                        runtime,
                        hosted,
                        move || active.beat(),
                        move || idle.idle(),
                    )
                } else {
                    runtime.block_on(hosted)
                };
                // The owner scope joins its thread outside `block_on`, where the main
                // reactor cannot beat; shutdown is already under the deadline.
                if let Some(managed) = managed.as_mut() {
                    drop(managed.reactor.take());
                }
                body
            });
            let body = joined
                .body
                .unwrap_or_else(|_| Err(LaunchError::Message("production host failed".into())));
            let cleanup = if joined.cleanup.failures.is_empty() {
                Ok(())
            } else {
                Err(LaunchError::Owner(joined.cleanup))
            };
            (body, cleanup)
        }
        Err(error) => (
            runtime.block_on(boot_failure(
                config,
                managed.as_mut(),
                BootFailure::Retained(error),
            )),
            Ok(()),
        ),
    };
    let memory_result = memory.close().map_err(message);
    let diagnostics_result = diagnostics.close().map_err(message);
    drop(store_probe);
    let store_result = store.shutdown();
    launch_results([
        body,
        cleanup,
        memory_result,
        diagnostics_result,
        store_result,
    ])
}

pub(crate) fn startup_stage(stage: &'static str, started: Instant) {
    let duration_ms = started.elapsed().as_millis() as u64;
    let memory = ycoding_core::observability::memory::Scalar::sample();
    tracing::info!(
        stage,
        duration_ms,
        rss_bytes = memory.rss_bytes,
        rss_status = memory.rss_status,
        peak_rss_bytes = memory.peak_rss_bytes,
        peak_rss_status = memory.peak_rss_status,
        cpu_percent = ycoding_core::observability::memory::cpu_percent_since_last_reading(),
        "server startup"
    );
}

async fn run_hosted(
    owner: &crate::Handle,
    config: &LaunchConfig,
    client: ycoding_core::ycoding_store::Client,
    managed: Option<&mut ManagedLaunch>,
    started: Instant,
    inputs: io::Result<LaunchInputs>,
) -> Result<(), LaunchError> {
    if managed
        .as_ref()
        .is_some_and(|managed| *managed.stopped.borrow())
    {
        return Ok(());
    }
    let composition_started = Instant::now();
    let identity = match managed.as_ref() {
        Some(managed) => managed.identity.clone(),
        None => process_identity(config)?,
    };
    let (announce, ready) = see::sync::channel(false);
    let store_metadata = client.metadata().clone();
    let guard_disk = disk_guard(&config.storage, client.clone());
    let building = build_services(owner, config, client, identity, Some(ready), inputs);
    let built = match managed.as_ref().map(|managed| managed.stopped.clone()) {
        Some(mut stopped) => {
            let mut building = std::pin::pin!(building.fuse());
            let mut halted = std::pin::pin!(stopped.wait_for(|stopped| *stopped).fuse());
            futures_util::select_biased! {
                built = building => Some(built),
                _ = halted => None,
            }
        }
        None => Some(building.await),
    };
    let Some(built) = built else {
        tracing::info!("managed stop requested during service composition");
        return match managed {
            Some(managed) => managed.close_http().await,
            None => Ok(()),
        };
    };
    startup_stage("service_composition", composition_started);
    let services = match built {
        Ok(services) => services,
        Err(error) => {
            return match managed {
                Some(managed) => managed.failure(config, error).await,
                None => Err(error),
            };
        }
    };
    let core = services.core.clone();
    let result = match managed {
        Some(managed) => {
            managed
                .serve(
                    config,
                    services,
                    started,
                    announce,
                    store_metadata,
                    guard_disk,
                )
                .await
        }
        None => {
            serve_until_stopped(
                config,
                services,
                started,
                announce,
                store_metadata,
                guard_disk,
            )
            .await
        }
    };
    let suspended = match (&core, config.mode) {
        (Some(core), Mode::Service) => core
            .execution
            .suspend_active(crate::ids::now_millis())
            .await
            .map_err(|_| LaunchError::Message("active Session suspension failed".into())),
        _ => Ok(()),
    };
    let core_result = match core {
        Some(core) => core.shutdown().await.map_err(LaunchError::CoreShutdown),
        None => Ok(()),
    };
    launch_results([result, suspended, core_result])
}

enum BootFailure {
    Retained(LaunchError),
    Refused(LaunchError),
}

impl From<io::Error> for BootFailure {
    fn from(error: io::Error) -> Self {
        Self::Retained(error.into())
    }
}

impl From<LaunchError> for BootFailure {
    fn from(error: LaunchError) -> Self {
        Self::Retained(error)
    }
}

async fn boot_failure(
    config: &LaunchConfig,
    managed: Option<&mut ManagedLaunch>,
    failure: BootFailure,
) -> Result<(), LaunchError> {
    match (managed, failure) {
        (Some(managed), BootFailure::Retained(error)) => managed.failure(config, error).await,
        (Some(managed), BootFailure::Refused(error)) => {
            managed.stop_reason.record("boot_failure", None);
            let recorded = managed.record_failure(config, &error);
            let closed = managed.close_http().await;
            launch_results([Err(error), recorded, closed])
        }
        (None, BootFailure::Retained(error) | BootFailure::Refused(error)) => Err(error),
    }
}

struct ManagedLaunch {
    identity: Identity,
    state: Arc<server::Managed>,
    server: Option<server::Server>,
    registration: Registration,
    control: Option<Arc<crate::health::Control>>,
    stop: Arc<WaitQueue>,
    stop_reason: StopReason,
    stale_registration: bool,
    lifecycle: Option<LifecycleRun>,
    stopped: see::sync::Receiver<bool>,
    signals: Option<TaskHandle<(io::Result<()>, Option<Signals>)>>,
    watcher: Option<TaskHandle<()>>,
    liveness: Option<crate::liveness::Supervisor>,
    reactor: Option<(Arc<crate::liveness::Heartbeat>, crate::liveness::ProbeGuard)>,
    _election: std::fs::File,
}

/// A retiring owner may take its whole shutdown deadline before the OS releases its election
/// lease, so admission waits past that deadline instead of failing while it still retires.
const RETIRING_OWNER_WAIT: Duration =
    Duration::from_secs(crate::liveness::SHUTDOWN_DEADLINE.as_secs() + 15);
const CONNECTOR_STOP: Duration = Duration::from_secs(10);

/// Tracks main runtime poll progress without a periodic wake timer: the reactor marks itself
/// active on poll entry and idle before parking, so a wedged poll stalls while idle parks quietly.
fn reactor_heartbeat() -> (Arc<crate::liveness::Heartbeat>, crate::liveness::ProbeGuard) {
    let heartbeat = crate::liveness::Heartbeat::new();
    heartbeat.idle();
    let probed = heartbeat.clone();
    let probe = crate::liveness::register_probe(
        "main_reactor",
        Arc::new(move |bound| probed.stalled(bound).then_some("reactor_stalled")),
    );
    (heartbeat, probe)
}

fn service_lease_path(config: &LaunchConfig) -> PathBuf {
    config
        .state_dir
        .join(format!("{}.lock", service_filename(&config.channel)))
}

impl ManagedLaunch {
    async fn admit(config: &LaunchConfig) -> Result<Option<Self>, LaunchError> {
        std::fs::create_dir_all(&config.state_dir)?;
        let mut options = std::fs::OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let election = options.open(service_lease_path(config))?;
        let mut retiring = false;
        let retirement = RETIRING_OWNER_WAIT;
        let elected = ycoding_core::exec::timeout(retirement, async {
            loop {
                match election.try_lock() {
                    Ok(()) => return Ok(true),
                    Err(std::fs::TryLockError::WouldBlock) => match incumbent(config).await {
                        Incumbent::Compatible => return Ok(false),
                        Incumbent::Foreign => {
                            return Err(LaunchError::Message(
                                "Managed service owner could not be authenticated".into(),
                            ));
                        }
                        Incumbent::Changed => continue,
                        Incumbent::Unclaimed => {
                            retiring = true;
                            ycoding_core::exec::sleep(Duration::from_millis(50)).await;
                        }
                    },
                    Err(error) => return Err(message(error)),
                }
            }
        })
        .await;
        match elected {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => return Ok(None),
            Ok(Err(error)) => return Err(error),
            Err(_) if retiring => {
                return Err(LaunchError::Starting(format!(
                    "The previous managed service did not release ownership within {} seconds",
                    retirement.as_secs()
                )));
            }
            Err(_) => {
                return Err(LaunchError::Message(
                    "Managed service owner could not be authenticated".into(),
                ));
            }
        }
        match stable_incumbent(config).await {
            Incumbent::Compatible => return Ok(None),
            Incumbent::Foreign | Incumbent::Changed => {
                return Err(LaunchError::Message(
                    "Managed service owner could not be authenticated".into(),
                ));
            }
            Incumbent::Unclaimed => {}
        }
        let listener = match bind(config).await {
            Ok(listener) => listener,
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                if matches!(stable_incumbent(config).await, Incumbent::Compatible) {
                    return Ok(None);
                }
                return Err(LaunchError::Message(format!(
                    "Managed service port {} on {} is already in use by another process. Set `port` in {} under the YCoding config directory, or start with `--standalone`.",
                    config.port.unwrap_or_default(),
                    config.hostname,
                    service_filename(&config.channel),
                )));
            }
            Err(error) => return Err(error.into()),
        };
        let identity = process_identity(config)?;
        let stop_reason = StopReason::new();
        let signals = shutdown_signals(stop_reason.clone())?;
        let stop = Arc::new(WaitQueue::new());
        let control = crate::health::Control::install(true, &identity, stop.clone())?;
        let (server, state) = server::serve_managed(
            listener,
            identity.clone(),
            LocalAuth::with_password(config.password.clone()),
            config.cors.clone(),
        )
        .await?;
        let deadline = crate::liveness::Deadline::process();
        let reactor = reactor_heartbeat();
        let liveness = {
            let state = state.clone();
            let stop = stop.clone();
            let stop_reason = stop_reason.clone();
            crate::liveness::Supervisor::start(
                CorePool::global(),
                crate::liveness::Bounds::production(),
                deadline.clone(),
                move || {
                    stop_reason.record("liveness_wedge", None);
                    let _ = state.stopping();
                    stop.wake();
                },
            )
        };
        let liveness = match liveness {
            Ok(liveness) => liveness,
            Err(error) => {
                let stopping = state.stopping().map_err(LaunchError::from);
                let closed = server.shutdown().await.map_err(LaunchError::from);
                return launch_results([Err(error.into()), stopping, closed]).map(|()| None);
            }
        };
        let stale_registration = config
            .state_dir
            .join(service_filename(&config.channel))
            .symlink_metadata()
            .is_ok();
        let registration = (if config.password_generated {
            persist_service_password(config)
        } else {
            Ok(())
        })
        .and_then(|()| Registration::write(config, &identity, server.address()));
        let registration = match registration {
            Ok(registration) => registration,
            Err(error) => {
                let stopping = state.stopping().map_err(LaunchError::from);
                let closed = server.shutdown().await.map_err(LaunchError::from);
                return launch_results([Err(error), stopping, closed]).map(|()| None);
            }
        };
        let watcher =
            spawn_registration_watch(registration.clone(), stop.clone(), stop_reason.clone());
        let (halted, stopped) = see::sync::channel(false);
        let signal_state = state.clone();
        let signal_stop = stop.clone();
        let signal_stop_reason = stop_reason.clone();
        let signal_control = control.clone();
        let signal_deadline = deadline.clone();
        let signals = ycoding_core::exec::spawn(async move {
            let pending = wait_for_shutdown(
                Mode::Service,
                signal_stop,
                signals,
                signal_stop_reason,
                Some(signal_control),
            )
            .await;
            signal_deadline.arm();
            let result = signal_state.stopping();
            let _ = halted.send_replace(true);
            (result, pending)
        });
        Ok(Some(Self {
            identity,
            state,
            server: Some(server),
            registration,
            control: Some(control),
            stop,
            stop_reason,
            stale_registration,
            lifecycle: None,
            stopped,
            signals: Some(signals),
            watcher: Some(watcher),
            liveness: Some(liveness),
            reactor: Some(reactor),
            _election: election,
        }))
    }

    fn record_start(&mut self, config: &LaunchConfig, run: &str) {
        self.lifecycle = Some(LifecycleRun::start(
            config,
            &self.identity,
            run,
            self.stale_registration,
        ));
    }

    fn record_failure(
        &self,
        config: &LaunchConfig,
        error: &LaunchError,
    ) -> Result<(), LaunchError> {
        if self.registration.owns()
            && let Some(file) = &config.startup_error_file
        {
            write_private(file, error.startup_report().as_bytes())?;
        }
        Ok(())
    }

    async fn wait(&self) -> Result<(), LaunchError> {
        let mut stopped = self.stopped.clone();
        let ok = stopped.wait_for(|stopped| *stopped).await.is_ok();
        if ok || *stopped.borrow_and_update() {
            Ok(())
        } else {
            Err(LaunchError::Message(
                "managed shutdown listener closed".into(),
            ))
        }
    }

    async fn failure(
        &mut self,
        config: &LaunchConfig,
        error: LaunchError,
    ) -> Result<(), LaunchError> {
        self.stop_reason.record("boot_failure", None);
        let recorded = self.record_failure(config, &error);
        let published = self.state.failed().map_err(LaunchError::from);
        let stopped = if published.is_ok() {
            self.wait().await
        } else {
            Ok(())
        };
        let closed = self.close_http().await;
        launch_results([Err(error), recorded, published, stopped, closed])
    }

    async fn serve(
        &mut self,
        config: &LaunchConfig,
        services: Services,
        started: Instant,
        announce: see::sync::Sender<bool>,
        store_metadata: Metadata,
        guard_disk: impl FnOnce(),
    ) -> Result<(), LaunchError> {
        if *self.stopped.borrow() {
            return self.close_http().await;
        }
        let url = format!(
            "http://{}",
            self.server
                .as_ref()
                .ok_or_else(|| LaunchError::Message("managed listener already closed".into()))?
                .address()
        );
        let publication_started = Instant::now();
        let mut announced = Ok(());
        let mut installed = false;
        if let Err(error) = self.state.ready(services.clone(), || {
            use std::io::Write as _;
            installed = true;
            let mut stdout = std::io::stdout();
            announced = writeln!(stdout, "server listening on {url}").and_then(|()| stdout.flush());
        }) {
            return self.failure(config, error.into()).await;
        }
        if let Err(error) = announced {
            let local = self.close_http().await;
            return launch_results([Err(error.into()), local]);
        }
        if installed {
            startup_stage("listener_publication", publication_started);
            startup_stage("ready", started);
            guard_disk();
            let _ = announce.send_replace(true);
            cleanup_store_rollback_after_readiness(config, store_metadata).await;
        }
        if !installed || *self.stopped.borrow() {
            return self.close_http().await;
        }
        let connector = match start_connector(&services, &url, &config.roots.data) {
            Ok(connector) => connector,
            Err(error) => return self.failure(config, error).await,
        };
        #[cfg(target_os = "macos")]
        if let Some(core) = services.core.as_ref()
            && !core.repair
            && let Some(global) = core.global_configuration.as_ref()
            && global.live_control().login_agent
            && let Some(authority) = core.interaction.as_ref()
            && authority.register_login_agent().await.is_err()
        {
            tracing::warn!("Interaction shortcut login agent could not be registered");
        }
        let stopped = self.wait().await;
        let local = self.close_http().await;
        let remote = stop_connector(connector).await;
        launch_results([stopped, local, remote])
    }

    async fn close_http(&mut self) -> Result<(), LaunchError> {
        let stopping = self.state.stopping().map_err(LaunchError::from);
        // The registration names a serving endpoint. Withdraw it before the
        // listener closes so a client never finds a registered endpoint that
        // refuses connections while this process still owns the service and
        // the store; contenders wait on the election lease instead.
        let withdrawn = self.registration.remove_if_owned();
        let closed = match self.server.take() {
            Some(server) => server.shutdown().await.map_err(LaunchError::from),
            None => Ok(()),
        };
        launch_results([stopping, withdrawn, closed])
    }

    async fn finish(
        &mut self,
        pending_signals: &mut Option<Signals>,
        exit_code: u8,
    ) -> Result<(), LaunchError> {
        self.stop.wake();
        let signals = match self.signals.take() {
            Some(signals) => match signals.await {
                Ok((result, pending)) => {
                    *pending_signals = pending;
                    result.map_err(LaunchError::from)
                }
                Err(error) => Err(io::Error::other(error).into()),
            },
            None => Ok(()),
        };
        let watcher = match self.watcher.take() {
            Some(mut watcher) => {
                watcher.abort();
                match watcher.await {
                    Ok(()) => Ok(()),
                    Err(error) if error.is_cancelled() => Ok(()),
                    Err(error) => {
                        if error.is_overloaded() {
                            tracing::warn!(
                                error = %error,
                                "runtime watcher task rejected due to core overload"
                            );
                        }
                        Err(io::Error::other(error).into())
                    }
                }
            }
            None => Ok(()),
        };
        let client_stopped = self
            .control
            .as_ref()
            .is_some_and(|control| control.client_stopped());
        drop(self.control.take());
        drop(self.liveness.take());
        drop(self.reactor.take());
        let local = self.close_http().await;
        let registration = self.registration.remove_if_owned();
        let result = launch_results([signals, watcher, local, registration]);
        if let Some(lifecycle) = self.lifecycle.take() {
            let final_exit = if result.is_ok() { exit_code } else { 1 };
            lifecycle.record_stop(&self.stop_reason, client_stopped, final_exit);
        }
        result
    }
}

fn launch_results(
    results: impl IntoIterator<Item = Result<(), LaunchError>>,
) -> Result<(), LaunchError> {
    let mut errors = results.into_iter().filter_map(Result::err);
    let Some(first) = errors.next() else {
        return Ok(());
    };
    let later = errors.collect::<Vec<_>>();
    if later.is_empty() {
        return Err(first);
    }
    Err(LaunchError::Shutdown {
        first: Box::new(first),
        later,
    })
}

fn followed_by(first: LaunchError, later: Result<(), LaunchError>) -> LaunchError {
    match later {
        Ok(()) => first,
        Err(later) => LaunchError::Shutdown {
            first: Box::new(first),
            later: vec![later],
        },
    }
}

async fn serve_until_stopped(
    config: &LaunchConfig,
    services: Services,
    started: Instant,
    announce: see::sync::Sender<bool>,
    store_metadata: Metadata,
    guard_disk: impl FnOnce(),
) -> Result<(), LaunchError> {
    let publication_started = Instant::now();
    let identity = services.identity.clone();
    let listener = bind(config).await?;
    let stop_reason = StopReason::new();
    let signals = shutdown_signals(stop_reason.clone())?;
    let stop = Arc::new(WaitQueue::new());
    let control = crate::health::Control::install(false, &identity, stop.clone())?;
    let url = format!("http://{}", listener.local_addr()?);
    let server = server::serve(listener, services.clone()).await?;

    use std::io::Write;
    let mut stdout = std::io::stdout();
    let announced = match config.mode {
        Mode::Stdio => writeln!(stdout, "{{\"url\":\"{url}\"}}"),
        Mode::Default if config.password_generated => writeln!(stdout, "server listening on {url}")
            .and_then(|()| writeln!(stdout, "server password {}", config.password)),
        Mode::Default | Mode::Service => writeln!(stdout, "server listening on {url}"),
    }
    .and_then(|()| stdout.flush());
    if let Err(error) = announced {
        drop(control);
        let local = server.shutdown().await.map_err(LaunchError::from);
        return launch_results([Err(error.into()), local]);
    }

    startup_stage("listener_publication", publication_started);
    startup_stage("ready", started);
    guard_disk();
    let _ = announce.send_replace(true);
    cleanup_store_rollback_after_readiness(config, store_metadata).await;
    let mut shutdown = std::pin::pin!(
        wait_for_shutdown(
            config.mode,
            stop,
            signals,
            stop_reason,
            Some(control.clone())
        )
        .fuse()
    );
    let mut start =
        std::pin::pin!(async { start_connector(&services, &url, &config.roots.data) }.fuse());
    let started = futures_util::select_biased! {
        _ = shutdown => {
            crate::liveness::Deadline::process().arm();
            drop(control);
            return server.shutdown().await.map_err(LaunchError::from);
        }
        result = start => result,
    };
    let connector = match started {
        Ok(connector) => connector,
        Err(error) => {
            let local = server.shutdown().await.map_err(LaunchError::from);
            return launch_results([Err(error), local]);
        }
    };

    let _pending = shutdown.await;
    crate::liveness::Deadline::process().arm();
    drop(control);
    let remote = stop_connector(connector).await;
    let local = server.shutdown().await.map_err(LaunchError::from);
    launch_results([remote, local])
}

fn start_connector(
    services: &Services,
    url: &str,
    data: &Path,
) -> Result<Option<crate::connector::Connector>, LaunchError> {
    let Some(control) = services.core.as_ref().and_then(|core| core.remote.clone()) else {
        return Ok(None);
    };
    let dispatcher = Arc::new(
        crate::handlers::standard()
            .map_err(|_| LaunchError::Message("remote dispatcher unavailable".into()))?,
    );
    let environment = Arc::new(crate::services::Environment {
        services: services.clone(),
        urls: vec![url.into()],
        subscriptions: Default::default(),
        uploads: Default::default(),
    });
    crate::connector::Connector::start(
        control.clone(),
        crate::connector::Settings::new(Arc::new(control.device().clone()))
            .with_lock(data.join(crate::connector::LOCK_FILE)),
        environment,
        dispatcher,
    )
    .map(Some)
    .map_err(|_| LaunchError::Message("remote connector unavailable".into()))
}

async fn stop_connector(connector: Option<crate::connector::Connector>) -> Result<(), LaunchError> {
    let Some(connector) = connector else {
        return Ok(());
    };
    match ycoding_core::exec::timeout(CONNECTOR_STOP, connector.shutdown()).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(LaunchError::Message(
            "remote connector shutdown failed".into(),
        )),
        Err(_) => {
            tracing::error!(
                timeout_ms = CONNECTOR_STOP.as_millis() as u64,
                "remote connector did not stop in time"
            );
            Err(LaunchError::Message(
                "remote connector did not stop in time".into(),
            ))
        }
    }
}

async fn bind(config: &LaunchConfig) -> io::Result<TcpListener> {
    match config.port {
        Some(port) => TcpListener::bind((config.hostname.as_str(), port)).await,
        None => {
            let mut port = 4096u16;
            loop {
                match TcpListener::bind((config.hostname.as_str(), port)).await {
                    Ok(listener) => return Ok(listener),
                    Err(error) if error.kind() == io::ErrorKind::AddrInUse && port < u16::MAX => {
                        port += 1;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
    }
}

struct Signals {
    triggered: futures_channel::oneshot::Receiver<()>,
    #[cfg(unix)]
    _handlers: ycoding_core::ycoding_crash::signals::Handlers,
    #[cfg(not(unix))]
    _task: TaskHandle<()>,
}

#[derive(Clone, Copy, Debug)]
struct StopRecord {
    reason: &'static str,
    signal: Option<i32>,
}

#[derive(Clone)]
struct StopReason(Arc<std::sync::OnceLock<StopRecord>>);

impl StopReason {
    fn new() -> Self {
        Self(Arc::new(std::sync::OnceLock::new()))
    }

    fn record(&self, reason: &'static str, signal: Option<i32>) {
        let _ = self.0.set(StopRecord { reason, signal });
    }

    fn get(&self) -> Option<&StopRecord> {
        self.0.get()
    }
}

#[cfg(unix)]
fn signal_stop_reason(signal: libc::c_int) -> &'static str {
    match signal {
        libc::SIGTERM => "signal_term",
        libc::SIGINT => "signal_int",
        libc::SIGHUP => "signal_hup",
        _ => "signal_other",
    }
}

#[cfg(unix)]
fn shutdown_signals(stop_reason: StopReason) -> io::Result<Signals> {
    let (tx, rx) = futures_channel::oneshot::channel();
    let handlers = ycoding_core::ycoding_crash::signals::install_with_signal(
        &[libc::SIGINT, libc::SIGTERM],
        move |signal| {
            stop_reason.record(signal_stop_reason(signal), Some(signal));
            crate::liveness::Deadline::process().arm();
            let _ = tx.send(());
        },
    )?;
    Ok(Signals {
        triggered: rx,
        _handlers: handlers,
    })
}

#[cfg(not(unix))]
fn shutdown_signals(stop_reason: StopReason) -> io::Result<Signals> {
    let (tx, rx) = futures_channel::oneshot::channel();
    let task = ycoding_core::exec::spawn(async move {
        let _ = compio::signal::ctrl_c().await;
        stop_reason.record("signal_int", None);
        crate::liveness::Deadline::process().arm();
        let _ = tx.send(());
    });
    Ok(Signals {
        triggered: rx,
        _task: task,
    })
}

async fn wait_for_shutdown(
    mode: Mode,
    stop: Arc<WaitQueue>,
    mut signals: Signals,
    stop_reason: StopReason,
    control: Option<Arc<crate::health::Control>>,
) -> Option<Signals> {
    let stdin_reason = stop_reason.clone();
    let stdin_closed = async {
        if mode != Mode::Stdio {
            std::future::pending::<()>().await;
            return;
        }
        let (sender, receiver) = futures_channel::oneshot::channel::<()>();
        std::thread::spawn(move || {
            use std::io::Read as _;
            let mut stdin = std::io::stdin().lock();
            let mut buffer = [0u8; 1024];
            loop {
                match stdin.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => continue,
                }
            }
            stdin_reason.record("stdin_closed", None);
            crate::liveness::Deadline::process().arm();
            let _ = sender.send(());
        });
        let _ = receiver.await;
    };
    let mut signal = std::pin::pin!((&mut signals.triggered).fuse());
    let mut stop_wait = std::pin::pin!(stop.wait().fuse());
    let mut stdin_wait = std::pin::pin!(stdin_closed.fuse());
    futures_util::select! {
        _ = signal => {
            let record = stop_reason.get().copied().unwrap_or(StopRecord {
                reason: "signal_other",
                signal: None,
            });
            tracing::info!(
                reason = record.reason,
                signal = record.signal,
                "runtime stopping on a termination signal"
            );
            None
        }
        _ = stop_wait => {
            if stop_reason.get().is_none() {
                if control.as_ref().is_some_and(|control| control.client_stopped()) {
                    stop_reason.record("client_stop", None);
                } else {
                    stop_reason.record("stop_request", None);
                }
            }
            let reason = stop_reason.get().map_or("stop_request", |record| record.reason);
            if reason == "liveness_wedge" || reason.starts_with("registration_") {
                tracing::warn!(reason, "runtime stopping on internal trigger");
            } else {
                tracing::info!(reason, "runtime stopping on a stop request");
            }
            Some(signals)
        }
        _ = stdin_wait => {
            stop_reason.record("stdin_closed", None);
            tracing::info!(reason = "stdin_closed", "runtime stopping because stdin closed");
            Some(signals)
        }
    }
}

#[derive(Clone)]
struct Registration {
    file: PathBuf,
    discovery: Option<PathBuf>,
    info: JsonValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnershipLoss {
    Missing,
    Unreadable,
    Malformed,
    IdentityMismatch,
}

impl OwnershipLoss {
    fn reason(self) -> &'static str {
        match self {
            Self::Missing => "registration_missing",
            Self::Unreadable => "registration_unreadable",
            Self::Malformed => "registration_malformed",
            Self::IdentityMismatch => "registration_replaced",
        }
    }
}

const LIFECYCLE_LOG_LIMIT: u64 = 256 * 1024;
const CRASH_LOOP_THRESHOLD: u32 = 3;

struct LifecycleRun {
    marker_path: PathBuf,
    log_path: PathBuf,
    run: String,
    pid: u64,
    version: String,
    channel: String,
    started_at_ms: i64,
    started_at: Instant,
    consecutive_abnormal: u32,
}

impl LifecycleRun {
    fn start(
        config: &LaunchConfig,
        identity: &Identity,
        run_id: &str,
        stale_registration: bool,
    ) -> Self {
        let marker_path = config.state_dir.join(format!(
            "runtime-run-service-{}.json",
            channel_key(&config.channel)
        ));
        let log_path = config.roots.log.join("runtime-lifecycle.log");
        let run = sanitize_token(run_id, 64);
        let version = sanitize_token(&config.version, 64);
        let channel = sanitize_token(&config.channel, 64);
        let pid = identity.pid;
        let started_at_ms = now_unix_ms();
        let started_at = Instant::now();

        let previous = std::fs::symlink_metadata(&marker_path)
            .ok()
            .filter(|meta| meta.is_file() && meta.len() <= 4096)
            .and_then(|_| read_json_file(&marker_path));
        let mut consecutive_abnormal = 0u32;
        let mut upgraded_from = None::<String>;
        if let Some(prev) = previous.as_ref() {
            let prev_state = json_string(prev, "state");
            let prev_run =
                sanitize_token(json_string(prev, "run").as_deref().unwrap_or("unknown"), 64);
            let prev_pid = json_u64(prev, "pid").unwrap_or(0);
            let prev_version = json_string(prev, "version")
                .map(|value| sanitize_token(&value, 64))
                .unwrap_or_default();
            let prev_abnormal = u32::try_from(json_u64(prev, "consecutiveAbnormal").unwrap_or(0))
                .unwrap_or(u32::MAX);
            if prev_state.as_deref() == Some("running") {
                let version_changed = !prev_version.is_empty() && prev_version != version;
                let pid_reused = is_pid_alive(prev_pid);
                consecutive_abnormal = prev_abnormal.saturating_add(1);
                let crash_loop = consecutive_abnormal >= CRASH_LOOP_THRESHOLD;
                let line = format!(
                    "ts={started_at_ms} event=previous_unclean run={run} pid={pid} previous_run={prev_run} previous_pid={prev_pid} category=unexpected_exit stale_registration={stale_registration} version_changed={version_changed} pid_reused={pid_reused} consecutive_abnormal={consecutive_abnormal} crash_loop={crash_loop}\n"
                );
                append_lifecycle_line(&log_path, &line);
                tracing::warn!(
                    previous_run = %prev_run,
                    previous_pid = prev_pid,
                    stale_registration,
                    version_changed,
                    pid_reused,
                    consecutive_abnormal,
                    crash_loop,
                    "previous managed runtime did not shut down cleanly"
                );
                if version_changed {
                    upgraded_from = Some(prev_version);
                }
            } else if prev_state.as_deref() == Some("stopped") {
                if !prev_version.is_empty() && prev_version != version {
                    upgraded_from = Some(prev_version);
                    consecutive_abnormal = 0;
                } else {
                    consecutive_abnormal = prev_abnormal;
                }
            }
        }

        let mut start_line = format!(
            "ts={started_at_ms} event=start run={run} pid={pid} version={version} channel={channel} consecutive_abnormal={consecutive_abnormal}"
        );
        if let Some(prev_version) = &upgraded_from {
            start_line.push_str(&format!(" upgraded_from={prev_version}"));
        }
        start_line.push('\n');
        append_lifecycle_line(&log_path, &start_line);

        let mut object = JsonObject::new();
        object.insert(
            LosslessString::from("run"),
            JsonValue::String(LosslessString::from(run.as_str())),
        );
        object.insert(LosslessString::from("pid"), JsonValue::Number(pid as f64));
        object.insert(
            LosslessString::from("version"),
            JsonValue::String(LosslessString::from(version.as_str())),
        );
        object.insert(
            LosslessString::from("channel"),
            JsonValue::String(LosslessString::from(channel.as_str())),
        );
        object.insert(
            LosslessString::from("startedAtMs"),
            JsonValue::Number(started_at_ms as f64),
        );
        object.insert(
            LosslessString::from("state"),
            JsonValue::String(LosslessString::from("running")),
        );
        object.insert(
            LosslessString::from("consecutiveAbnormal"),
            JsonValue::Number(consecutive_abnormal as f64),
        );
        let contents = format!("{}\n", stringify_json(&JsonValue::Object(object)));
        if let Err(error) = write_private(&marker_path, contents.as_bytes()) {
            tracing::warn!(%error, "could not write runtime lifecycle marker");
        }

        Self {
            marker_path,
            log_path,
            run,
            pid,
            version,
            channel,
            started_at_ms,
            started_at,
            consecutive_abnormal,
        }
    }

    fn record_stop(&self, stop_reason: &StopReason, client_stopped: bool, exit_code: u8) {
        let stopped_at_ms = now_unix_ms();
        let uptime_ms = self.started_at.elapsed().as_millis() as u64;
        let (reason, signal) = match stop_reason.get() {
            Some(record) => (record.reason, record.signal),
            None if client_stopped => ("client_stop", None),
            None if exit_code != 0 => ("shutdown_failure", None),
            None => ("stop_request", None),
        };
        let clean = exit_code == 0
            && matches!(
                reason,
                "client_stop"
                    | "signal_term"
                    | "signal_int"
                    | "signal_hup"
                    | "stdin_closed"
                    | "stop_request"
            );
        let next_abnormal = if clean {
            0
        } else if reason == "liveness_wedge" || exit_code != 0 {
            self.consecutive_abnormal.saturating_add(1)
        } else {
            self.consecutive_abnormal
        };
        let mut line = format!(
            "ts={stopped_at_ms} event=stop run={} pid={} reason={reason} exit_code={exit_code} uptime_ms={uptime_ms} consecutive_abnormal={next_abnormal}",
            self.run, self.pid
        );
        if let Some(sig) = signal {
            line.push_str(&format!(" signal={sig}"));
        }
        line.push('\n');
        append_lifecycle_line(&self.log_path, &line);

        let mut object = JsonObject::new();
        object.insert(
            LosslessString::from("run"),
            JsonValue::String(LosslessString::from(self.run.as_str())),
        );
        object.insert(
            LosslessString::from("pid"),
            JsonValue::Number(self.pid as f64),
        );
        object.insert(
            LosslessString::from("version"),
            JsonValue::String(LosslessString::from(self.version.as_str())),
        );
        object.insert(
            LosslessString::from("channel"),
            JsonValue::String(LosslessString::from(self.channel.as_str())),
        );
        object.insert(
            LosslessString::from("startedAtMs"),
            JsonValue::Number(self.started_at_ms as f64),
        );
        object.insert(
            LosslessString::from("stoppedAtMs"),
            JsonValue::Number(stopped_at_ms as f64),
        );
        object.insert(
            LosslessString::from("state"),
            JsonValue::String(LosslessString::from("stopped")),
        );
        object.insert(
            LosslessString::from("stopReason"),
            JsonValue::String(LosslessString::from(reason)),
        );
        object.insert(
            LosslessString::from("exitCode"),
            JsonValue::Number(exit_code as f64),
        );
        object.insert(
            LosslessString::from("consecutiveAbnormal"),
            JsonValue::Number(next_abnormal as f64),
        );
        if let Some(sig) = signal {
            object.insert(
                LosslessString::from("signal"),
                JsonValue::Number(sig as f64),
            );
        }
        let contents = format!("{}\n", stringify_json(&JsonValue::Object(object)));
        if let Err(error) = write_private(&self.marker_path, contents.as_bytes()) {
            tracing::warn!(%error, "could not update runtime lifecycle marker");
        }
    }
}

fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn channel_key(channel: &str) -> String {
    match channel {
        "latest" | "local" | "beta" => channel.to_string(),
        _ => sha1_hex(channel.as_bytes()),
    }
}

fn sanitize_token(value: &str, max: usize) -> String {
    let sanitized: String = value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-'))
        .take(max)
        .collect();
    if sanitized.is_empty() {
        "unknown".into()
    } else {
        sanitized
    }
}

fn is_pid_alive(pid: u64) -> bool {
    #[cfg(unix)]
    {
        if pid == 0 {
            return false;
        }
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        let rc = unsafe { libc::kill(pid, 0) };
        rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn append_lifecycle_line(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if !meta.is_file() {
            return;
        }
        if meta.len() + line.len() as u64 > LIFECYCLE_LOG_LIMIT
            && std::fs::rename(path, path.with_extension("log.1")).is_err()
        {
            return;
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let Ok(mut file) = options.open(path) else {
        return;
    };
    let _ = std::io::Write::write_all(&mut file, line.as_bytes());
}

impl Registration {
    fn write(
        config: &LaunchConfig,
        identity: &Identity,
        address: std::net::SocketAddr,
    ) -> Result<Self, LaunchError> {
        let url = format!("http://{address}");
        let file = config.state_dir.join(service_filename(&config.channel));
        let mut object = JsonObject::new();
        object.insert(
            LosslessString::from("id"),
            JsonValue::String(LosslessString::from(identity.source_epoch.as_str())),
        );
        object.insert(
            LosslessString::from("version"),
            JsonValue::String(LosslessString::from(identity.version.as_str())),
        );
        object.insert(
            LosslessString::from("url"),
            JsonValue::String(LosslessString::from(url.as_str())),
        );
        object.insert(
            LosslessString::from("pid"),
            JsonValue::Number(identity.pid as f64),
        );
        object.insert(
            LosslessString::from("password"),
            JsonValue::String(LosslessString::from(config.password.as_str())),
        );
        let info = JsonValue::Object(object);
        let contents = stringify_json(&info);
        let published = matches!(address.ip(), std::net::IpAddr::V4(value) if value.is_loopback());
        let discovery = published.then(|| config.state_dir.join(CHROME_DISCOVERY_FILENAME));
        let registration = Self {
            file,
            discovery: discovery.clone(),
            info,
        };
        if let Err(error) = write_private(&registration.file, contents.as_bytes()) {
            return Err(followed_by(error.into(), registration.remove_if_owned()));
        }
        if let Some(path) = &discovery {
            let mut record = JsonObject::new();
            record.insert(
                LosslessString::from("address"),
                JsonValue::String(LosslessString::from(url.as_str())),
            );
            record.insert(
                LosslessString::from("channel"),
                JsonValue::String(LosslessString::from(config.channel.as_str())),
            );
            record.insert(
                LosslessString::from("pid"),
                JsonValue::Number(identity.pid as f64),
            );
            let contents = stringify_json(&JsonValue::Object(record));
            if let Err(error) = write_private(path, contents.as_bytes()) {
                return Err(followed_by(error.into(), registration.remove_if_owned()));
            }
        }
        Ok(registration)
    }

    fn remove_if_owned(&self) -> Result<(), LaunchError> {
        if self.owns() {
            match std::fs::remove_file(&self.file) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            if let Some(path) = &self.discovery {
                match std::fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(())
    }

    fn check_ownership(&self) -> Result<(), OwnershipLoss> {
        let contents = match std::fs::read_to_string(&self.file) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(OwnershipLoss::Missing);
            }
            Err(_) => return Err(OwnershipLoss::Unreadable),
        };
        let current = parse_json(&contents).map_err(|_| OwnershipLoss::Malformed)?;
        let matches = ["id", "version", "url", "password"]
            .into_iter()
            .all(|key| json_string(&current, key) == json_string(&self.info, key))
            && json_u64(&current, "pid") == json_u64(&self.info, "pid");
        if matches {
            Ok(())
        } else {
            Err(OwnershipLoss::IdentityMismatch)
        }
    }

    fn owns(&self) -> bool {
        self.check_ownership().is_ok()
    }
}

fn spawn_registration_watch(
    registration: Registration,
    stop: Arc<WaitQueue>,
    stop_reason: StopReason,
) -> TaskHandle<()> {
    ycoding_core::exec::spawn(async move {
        let source = registration.clone();
        let mut subscription = ycoding_core::exec::spawn_blocking(move || {
            let watch_path = source
                .file
                .parent()
                .and_then(|parent| std::fs::canonicalize(parent).ok())
                .and_then(|parent| source.file.file_name().map(|name| parent.join(name)))
                .unwrap_or_else(|| source.file.clone());
            let watcher = ycoding_core::platform::filesystem::watcher::Service::new(true);
            watcher
                .subscribe(ycoding_core::platform::filesystem::watcher::Input {
                    path: watch_path,
                    kind: ycoding_core::platform::filesystem::watcher::Kind::File,
                    ignore: Vec::new(),
                })
                .ok()
        })
        .await
        .ok()
        .flatten();
        let initial = registration.clone();
        if let Ok(Err(loss)) =
            ycoding_core::exec::spawn_blocking(move || initial.check_ownership()).await
        {
            stop_reason.record(loss.reason(), None);
            stop.wake();
            return;
        }
        loop {
            if let Some(sub) = subscription.as_mut() {
                let drop_sub = {
                    let mut event = std::pin::pin!(sub.recv().fuse());
                    let mut fallback =
                        std::pin::pin!(ycoding_core::exec::sleep(Duration::from_secs(60)).fuse());
                    futures_util::select_biased! {
                        update = event => update.is_err(),
                        _ = fallback => false,
                    }
                };
                if drop_sub {
                    subscription = None;
                }
            } else {
                ycoding_core::exec::sleep(Duration::from_secs(30)).await;
            }
            let check = registration.clone();
            match ycoding_core::exec::spawn_blocking(move || check.check_ownership()).await {
                Ok(Ok(())) => {}
                Ok(Err(OwnershipLoss::Malformed)) => {
                    ycoding_core::exec::sleep(Duration::from_millis(150)).await;
                    let retry = registration.clone();
                    if let Ok(Err(loss)) =
                        ycoding_core::exec::spawn_blocking(move || retry.check_ownership()).await
                    {
                        stop_reason.record(loss.reason(), None);
                        stop.wake();
                        return;
                    }
                }
                Ok(Err(loss)) => {
                    stop_reason.record(loss.reason(), None);
                    stop.wake();
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error, "registration ownership check could not run; retrying");
                }
            }
        }
    })
}

fn persist_service_password(config: &LaunchConfig) -> Result<(), LaunchError> {
    let file = config.config_dir.join(service_filename(&config.channel));
    let mut object = read_service_config(&file)
        .and_then(|value| match value {
            JsonValue::Object(object) => Some(object),
            _ => None,
        })
        .unwrap_or_default();
    object.insert(
        LosslessString::from("password"),
        JsonValue::String(LosslessString::from(config.password.as_str())),
    );
    let contents = format!("{}\n", stringify_json(&JsonValue::Object(object)));
    write_private(&file, contents.as_bytes())?;
    Ok(())
}

enum Incumbent {
    Compatible,
    Unclaimed,
    Changed,
    Foreign,
}

enum HealthProbe {
    Native(Identity),
    Unclaimed,
    Foreign,
}

async fn stable_incumbent(config: &LaunchConfig) -> Incumbent {
    let mut state = incumbent(config).await;
    for _ in 0..3 {
        if !matches!(state, Incumbent::Changed) {
            return state;
        }
        state = incumbent(config).await;
    }
    state
}

async fn incumbent(config: &LaunchConfig) -> Incumbent {
    let file = config.state_dir.join(service_filename(&config.channel));
    let registration = match std::fs::read_to_string(&file) {
        Ok(contents) => match parse_json(&contents) {
            Ok(registration) => registration,
            Err(_) => return Incumbent::Foreign,
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Incumbent::Unclaimed,
        Err(_) => return Incumbent::Foreign,
    };
    let (Some(password), Some(url), Some(pid), Some(version), Some(epoch)) = (
        json_string(&registration, "password").filter(|value| !value.is_empty()),
        json_string(&registration, "url"),
        json_u64(&registration, "pid").filter(|pid| (1..=u64::from(u32::MAX)).contains(pid)),
        json_string(&registration, "version").filter(|value| !value.is_empty()),
        json_string(&registration, "id").filter(|value| !value.is_empty()),
    ) else {
        return Incumbent::Foreign;
    };
    let Ok(url) = url::Url::parse(&url) else {
        return Incumbent::Foreign;
    };
    if url.scheme() != "http"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Incumbent::Foreign;
    }
    let ip = match url.host() {
        Some(url::Host::Ipv4(ip)) => std::net::IpAddr::V4(ip),
        Some(url::Host::Ipv6(ip)) => std::net::IpAddr::V6(ip),
        _ => return Incumbent::Foreign,
    };
    let Some(port) = url.port_or_known_default().filter(|port| *port != 0) else {
        return Incumbent::Foreign;
    };
    let address = std::net::SocketAddr::new(ip, port);
    let hostname = config.hostname.clone();
    let expected = ycoding_core::exec::timeout(
        Duration::from_secs(2),
        ycoding_core::exec::spawn_blocking(move || {
            std::net::ToSocketAddrs::to_socket_addrs(&(hostname.as_str(), port))
                .map(|addresses| addresses.collect::<Vec<_>>())
        }),
    )
    .await;
    let matches_host = match expected {
        Ok(Ok(Ok(addresses))) => addresses.into_iter().any(|candidate| candidate == address),
        _ => false,
    };
    if !matches_host {
        return Incumbent::Foreign;
    }
    let health = match probe_health(address, &password).await {
        HealthProbe::Unclaimed => {
            if read_json_file(&file).as_ref() == Some(&registration) {
                return Incumbent::Unclaimed;
            }
            return Incumbent::Changed;
        }
        HealthProbe::Foreign => {
            if read_json_file(&file).as_ref() == Some(&registration) {
                return Incumbent::Foreign;
            }
            return Incumbent::Changed;
        }
        HealthProbe::Native(health) => health,
    };
    if read_json_file(&file).as_ref() != Some(&registration) {
        return Incumbent::Changed;
    }
    if pid == health.pid
        && version == health.version
        && health.version == config.version
        && epoch == health.source_epoch
        && (config.password_generated || password == config.password)
        && config
            .port
            .is_none_or(|expected| expected == 0 || expected == port)
    {
        return Incumbent::Compatible;
    }
    Incumbent::Foreign
}

async fn probe_health(address: std::net::SocketAddr, password: &str) -> HealthProbe {
    ycoding_core::exec::timeout(Duration::from_secs(2), async {
        let stream = match TcpStream::connect(address).await {
            Ok(stream) => stream,
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                return HealthProbe::Unclaimed;
            }
            Err(_) => return HealthProbe::Foreign,
        };
        match read_health(stream, address, password).await {
            Some(identity) => HealthProbe::Native(identity),
            None => HealthProbe::Foreign,
        }
    })
    .await
    .unwrap_or(HealthProbe::Foreign)
}

async fn read_health(
    mut stream: TcpStream,
    address: std::net::SocketAddr,
    password: &str,
) -> Option<Identity> {
    let request = format!(
        "GET /api/health HTTP/1.1\r\nHost: {address}\r\nAuthorization: Basic {}\r\nConnection: close\r\n\r\n",
        encode_base64(format!("ycoding:{password}").as_bytes())
    );
    stream.write_all(request.into_bytes()).await.0.ok()?;
    let mut response = Vec::new();
    let mut buf = vec![0u8; 4096];
    while response.len() <= 65_536 {
        let compio::BufResult(result, returned) = stream.read(buf).await;
        buf = returned;
        let read = result.ok()?;
        if read == 0 {
            break;
        }
        response.extend_from_slice(&buf[..read]);
    }
    if response.len() > 65_536 {
        return None;
    }
    let text = std::str::from_utf8(&response).ok()?;
    let (headers, body) = text.split_once("\r\n\r\n")?;
    let status = headers.split_whitespace().nth(1)?.parse::<u16>().ok()?;
    if !matches!(status, 200 | 500 | 503) {
        return None;
    }
    let value = parse_json(body).ok()?;
    let JsonValue::Object(object) = &value else {
        return None;
    };
    if object.get(&"healthy".into()) != Some(&JsonValue::Bool(true)) {
        return None;
    }
    Some(Identity {
        pid: json_u64(&value, "pid")?,
        version: json_string(&value, "version")?,
        source_epoch: json_string(&value, "sourceEpoch")?,
    })
}

fn read_json_file(path: &PathBuf) -> Option<JsonValue> {
    parse_json(&std::fs::read_to_string(path).ok()?).ok()
}

fn read_service_config(path: &PathBuf) -> Option<JsonValue> {
    read_json_file(path).filter(|value| {
        let JsonValue::Object(object) = value else {
            return false;
        };
        ["hostname", "password"]
            .into_iter()
            .all(|key| object.get(&key.into()).is_none() || json_string(value, key).is_some())
            && (object.get(&"port".into()).is_none()
                || json_u16(value, "port").is_some_and(|port| port > 0))
    })
}

pub(crate) fn json_string(value: &JsonValue, key: &str) -> Option<String> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    match object.get(&LosslessString::from(key)) {
        Some(JsonValue::String(value)) => value.as_str().map(str::to_string),
        _ => None,
    }
}

fn json_u16(value: &JsonValue, key: &str) -> Option<u16> {
    json_u64(value, key).and_then(|value| u16::try_from(value).ok())
}

fn json_u64(value: &JsonValue, key: &str) -> Option<u64> {
    let JsonValue::Object(object) = value else {
        return None;
    };
    match object.get(&LosslessString::from(key)) {
        Some(JsonValue::Number(value))
            if *value >= 0.0 && value.fract() == 0.0 && *value <= 9_007_199_254_740_991.0 =>
        {
            Some(*value as u64)
        }
        _ => None,
    }
}

fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("{}.tmp", source_epoch().map_err(io::Error::other)?));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        std::io::Write::write_all(&mut file, contents)?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    std::fs::write(&temp, contents)?;
    std::fs::rename(&temp, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        if let Some(parent) = path.parent() {
            std::fs::File::open(parent)?.sync_all()?;
        }
    }
    Ok(())
}

fn message(error: impl fmt::Display) -> LaunchError {
    LaunchError::Message(error.to_string())
}

fn truthy(value: Option<&String>) -> bool {
    value.is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
}

fn metadata() -> Result<Metadata, LaunchError> {
    let id = source_epoch()?.replace('-', "");
    let mut bytes = [0; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&id[index * 2..index * 2 + 2], 16).map_err(message)?;
    }
    Ok(Metadata::new(bytes, 1))
}

enum HostedStore {
    Local(Store),
    Threaded(ThreadedStore),
}

struct ThreadedStore {
    client: ycoding_core::ycoding_store::Client,
    shutdown: Option<std::sync::mpsc::SyncSender<()>>,
    owner: Option<std::thread::JoinHandle<Result<(), LaunchError>>>,
}

impl Drop for ThreadedStore {
    fn drop(&mut self) {
        self.shutdown.take();
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}

impl HostedStore {
    async fn open_off_reactor(config: LaunchConfig, existing: bool) -> Result<Self, BootFailure> {
        let (ready_tx, ready_rx) = futures_channel::oneshot::channel();
        let (shutdown_tx, shutdown_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let owner = std::thread::Builder::new()
            .name("ycoding-store-owner".into())
            .spawn(move || {
                let store = match open_store(&config, existing) {
                    Ok(store) => store,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return Ok(());
                    }
                };
                if ready_tx.send(Ok(store.client())).is_err() {
                    return store.shutdown().map_err(message);
                }
                let _ = shutdown_rx.recv();
                store.shutdown().map_err(message)
            })
            .map_err(BootFailure::from)?;
        match ready_rx.await {
            Ok(Ok(client)) => Ok(Self::Threaded(ThreadedStore {
                client,
                shutdown: Some(shutdown_tx),
                owner: Some(owner),
            })),
            Ok(Err(error)) => {
                let _ = owner.join();
                Err(error)
            }
            Err(_) => {
                let _ = owner.join();
                Err(BootFailure::Retained(LaunchError::Message(
                    "store owner thread exited during startup".into(),
                )))
            }
        }
    }

    fn client(&self) -> ycoding_core::ycoding_store::Client {
        match self {
            Self::Local(store) => store.client(),
            Self::Threaded(store) => store.client.clone(),
        }
    }

    fn shutdown(self) -> Result<(), LaunchError> {
        match self {
            Self::Local(store) => store.shutdown().map_err(message),
            Self::Threaded(mut store) => {
                store.shutdown.take();
                match store.owner.take() {
                    Some(owner) => owner.join().unwrap_or_else(|_| {
                        Err(LaunchError::Message("store owner panicked".into()))
                    }),
                    None => Ok(()),
                }
            }
        }
    }
}

fn initialize_roots(config: &LaunchConfig) -> Result<(), LaunchError> {
    let roots = &config.roots;
    if config.repair.is_none() {
        return roots.initialize().map_err(message);
    }
    for directory in [
        &roots.data,
        &roots.state,
        &roots.log,
        &roots.cache,
        &roots.config,
        &roots.tmp,
    ] {
        std::fs::create_dir_all(directory)?;
    }
    Ok(())
}

fn store_refusal(error: &ycoding_core::ycoding_store::Error) -> LaunchError {
    LaunchError::Message(format!("Session store: {}", error.startup_guidance()))
}

fn prepare_store(config: &LaunchConfig) -> Result<bool, BootFailure> {
    let Storage::File(storage) = &config.storage else {
        return Ok(false);
    };
    let existing = storage.file.try_exists()?;
    if existing {
        ycoding_core::ycoding_store::upgrade::core(
            &storage.file,
            Options::core(),
            ycoding_core::session::history_pruning::free_bytes,
        )
        .map_err(|error| {
            tracing::error!(%error, "Store upgrade failed");
            BootFailure::Refused(store_refusal(&error))
        })?;
    }
    Ok(existing)
}

fn cleanup_store_rollback_for_storage(
    storage: &Storage,
    store_metadata: &Metadata,
) -> Option<
    Result<
        ycoding_core::ycoding_store::upgrade::RollbackCleanupReport,
        ycoding_core::ycoding_store::Error,
    >,
> {
    let Storage::File(storage) = storage else {
        return None;
    };
    Some(
        ycoding_core::ycoding_store::upgrade::cleanup_verified_rollback(
            &storage.file,
            store_metadata,
        ),
    )
}

#[cfg(unix)]
fn cleanup_installer_rollback(home: &Path, version: &str) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let directory = home.join(".ycoding/bin");
    let manifest = directory.join(".ycoding-rollback-manifest");
    if std::env::current_exe()? != directory.join("ycoding-runtime")
        || !std::fs::symlink_metadata(&manifest)
            .is_ok_and(|meta| meta.is_file() && meta.len() <= 65536)
    {
        return Ok(());
    }
    let text = std::fs::read_to_string(&manifest)?;
    if text
        .lines()
        .find_map(|line| line.strip_prefix("target_version="))
        != Some(version)
    {
        return Ok(());
    }
    let status = Command::new("/bin/sh")
        .args([
            "-c",
            include_str!("../../../script/install.sh"),
            "install.sh",
            "--cleanup-rollback",
        ])
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(io::Error::other(
            "installer could not verify or remove rollback files",
        ));
    }
    Ok(())
}

async fn cleanup_store_rollback_after_readiness(config: &LaunchConfig, store_metadata: Metadata) {
    let storage = config.storage.clone();
    #[cfg(unix)]
    let (home, version) = (config.roots.os_home.clone(), config.version.clone());
    let result = ycoding_core::exec::spawn_blocking(move || {
        let result = cleanup_store_rollback_for_storage(&storage, &store_metadata);
        #[cfg(unix)]
        if matches!(&storage, Storage::File(file) if file.slot)
            && matches!(&result, Some(Ok(report)) if report.retained.is_empty())
            && let Err(error) = cleanup_installer_rollback(&home, &version)
        {
            tracing::warn!(%error, "installer rollback cleanup deferred");
        }
        result
    })
    .await;
    match result {
        Ok(Some(Ok(report))) => {
            if !report.removed.is_empty() || !report.retained.is_empty() || report.manifest_removed
            {
                tracing::info!(
                    removed = report.removed.len(),
                    reclaimed_bytes = report.reclaimed_bytes,
                    retained = report.retained.len(),
                    manifest_removed = report.manifest_removed,
                    "store upgrade rollback cleanup settled after verified readiness"
                );
            }
        }
        Ok(Some(Err(error))) => {
            tracing::warn!(
                %error,
                "store upgrade rollback cleanup deferred after verified readiness"
            );
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(
                %error,
                "store upgrade rollback cleanup task failed after verified readiness"
            );
        }
    }
}

fn disk_guard(
    storage: &Storage,
    client: ycoding_core::ycoding_store::Client,
) -> impl FnOnce() + use<> {
    let directory = match storage {
        Storage::File(storage) => storage.file.parent().map(std::path::Path::to_path_buf),
        Storage::Memory { .. } => None,
    };
    move || {
        if let Some(directory) = directory {
            client.require_free_space(move || {
                ycoding_core::session::history_pruning::free_bytes(&directory).ok()
            });
        }
    }
}

fn open_store(config: &LaunchConfig, existing: bool) -> Result<Store, BootFailure> {
    let catalog = native::catalog(native::DatabaseKind::Core);
    let Storage::File(storage) = &config.storage else {
        return Store::disposable(Options::core(), catalog, metadata()?)
            .map_err(|error| BootFailure::Retained(message(error)));
    };
    if existing {
        return Store::open(&storage.file, Options::core(), catalog).map_err(|error| {
            tracing::error!(%error, "Store open failed");
            BootFailure::Refused(store_refusal(&error))
        });
    }
    let store = Store::initialize(&storage.file, Options::core(), catalog, metadata()?).map_err(
        |error| match error {
            ycoding_core::ycoding_store::Error::Rejected(_) => {
                BootFailure::Refused(store_refusal(&error))
            }
            _ => BootFailure::Retained(store_refusal(&error)),
        },
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) =
            std::fs::set_permissions(&storage.file, std::fs::Permissions::from_mode(0o600))
        {
            return Err(BootFailure::Retained(followed_by(
                error.into(),
                store.shutdown().map_err(message),
            )));
        }
    }
    Ok(store)
}

struct Scratch(Option<PathBuf>);

impl Drop for Scratch {
    fn drop(&mut self) {
        let Some(directory) = self.0.take() else {
            return;
        };
        if let Err(error) = std::fs::remove_dir_all(&directory)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::error!(%error, "Disposable runtime files could not be removed");
        }
    }
}

fn select_storage(
    channel: &str,
    roots: &config::Roots,
    database: Option<&str>,
    selector: bool,
) -> Result<Storage, LaunchError> {
    let mut slot = slot_storage(channel, roots, selector);
    let Some(database) = database else {
        return Ok(Storage::File(slot));
    };
    if database == ":memory:" {
        return Ok(Storage::Memory {
            analytics: roots.tmp.join(format!("analytics-{}", source_epoch()?)),
        });
    }
    let requested = roots.data.join(database);
    if resolve(&requested) == resolve(&slot.file) {
        return Ok(Storage::File(slot));
    }
    slot.lease = companion(&requested, ".runtime.lock");
    slot.analytics = companion(&requested, ".analytics");
    slot.file = requested;
    slot.slot = false;
    Ok(Storage::File(slot))
}

fn slot_storage(channel: &str, roots: &config::Roots, selector: bool) -> FileStorage {
    let suffix = if channel == "beta" || matches!(channel, "latest" | "prod") || selector {
        String::new()
    } else {
        format!("-{}", sanitize(channel))
    };
    FileStorage {
        file: roots.data.join(if suffix.is_empty() && channel != "beta" {
            "core.redb".to_owned()
        } else {
            format!("ycoding{suffix}.redb")
        }),
        lease: roots.data.join(format!("runtime{suffix}.lock")),
        analytics: roots.data.join(format!("analytics{suffix}")),
        slot: true,
    }
}

fn sanitize(channel: &str) -> String {
    channel
        .chars()
        .flat_map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                vec![character]
            } else {
                vec!['-'; character.len_utf16()]
            }
        })
        .collect()
}

fn companion(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn resolve(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved = existing_prefix(&resolved);
                resolved.pop();
            }
            other => resolved.push(other.as_os_str()),
        }
    }
    existing_prefix(&resolved)
}

fn existing_prefix(path: &Path) -> PathBuf {
    let mut head = path.to_path_buf();
    let mut tail = Vec::new();
    loop {
        if let Ok(mut real) = std::fs::canonicalize(&head) {
            real.extend(tail.iter().rev());
            return real;
        }
        let Some(name) = head.file_name().map(ToOwned::to_owned) else {
            return path.to_path_buf();
        };
        tail.push(name);
        head.pop();
    }
}

fn validate_storage(config: &LaunchConfig) -> Result<(), LaunchError> {
    let Storage::File(storage) = &config.storage else {
        return Ok(());
    };
    if !storage.slot {
        validate_target(storage, &config.roots.data)?;
    }
    Ok(())
}

fn validate_target(storage: &FileStorage, data: &Path) -> Result<(), LaunchError> {
    let parent = storage
        .file
        .parent()
        .ok_or_else(|| refusal("the target has no parent directory"))?;
    if parent
        .components()
        .any(|component| component == Component::ParentDir)
        || resolve(parent) != resolve(data)
    {
        match std::fs::symlink_metadata(parent) {
            Ok(info) if info.is_dir() => {}
            _ => {
                return Err(refusal(
                    "the target parent is missing, is not a directory, or is a symbolic link; nothing was changed",
                ));
            }
        }
    }
    match std::fs::symlink_metadata(&storage.file) {
        Ok(info) if info.is_file() => {
            let mut header = [0; 16];
            let sqlite = std::fs::File::open(&storage.file)
                .and_then(|mut file| io::Read::read_exact(&mut file, &mut header))
                .is_ok()
                && &header == b"SQLite format 3\0";
            if sqlite {
                return Err(refusal(
                    "the target is a SQLite database and was left unchanged; name a new native store file instead",
                ));
            }
            Ok(())
        }
        Ok(_) => Err(refusal(
            "the target is not a regular file; nothing was changed",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(refusal(
            "the target cannot be inspected; nothing was changed",
        )),
    }
}

fn refusal(reason: &str) -> LaunchError {
    LaunchError::Message(format!("YCODING_DB: {reason}"))
}

fn source_epoch() -> Result<String, LaunchError> {
    ycoding_core::meeting::store::uuid().map_err(message)
}

fn random_password() -> Result<String, LaunchError> {
    Ok(format!(
        "{}{}",
        source_epoch()?.replace('-', ""),
        source_epoch()?.replace('-', "")
    ))
}

fn encode_base64(input: &[u8]) -> String {
    const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::new();
    for chunk in input.chunks(3) {
        let value = chunk.iter().enumerate().fold(0u32, |value, (index, byte)| {
            value | (u32::from(*byte) << (16 - 8 * index))
        });
        for index in 0..4 {
            if index <= chunk.len() {
                output.push(STANDARD[((value >> (18 - 6 * index)) & 0x3f) as usize] as char);
            } else {
                output.push('=');
            }
        }
    }
    output
}

pub fn sha1_hex(input: &[u8]) -> String {
    sha1(input)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sha1(input: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let bit_length = (input.len() as u64).wrapping_mul(8);
    let mut padded = input.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend(bit_length.to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (index, word) in words.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                block[index * 4],
                block[index * 4 + 1],
                block[index * 4 + 2],
                block[index * 4 + 3],
            ]);
        }
        for index in 16..80 {
            words[index] =
                (words[index - 3] ^ words[index - 8] ^ words[index - 14] ^ words[index - 16])
                    .rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) =
            (state[0], state[1], state[2], state[3], state[4]);
        for (index, word) in words.iter().enumerate() {
            let (function, constant) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5a827999),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(function)
                .wrapping_add(e)
                .wrapping_add(constant)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = next;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
    }
    let mut output = [0u8; 20];
    for (index, word) in state.iter().enumerate() {
        output[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    output
}

#[cfg(test)]
mod frontend_launch_tests {
    use super::{LaunchError, Parsed, parse_launch, production_environment};

    #[test]
    fn composition_error_reports_the_stage_without_internal_details() {
        let failure = crate::production::bootstrap_failure(
            crate::Failure::Unavailable("shell ledger unavailable".into()),
            Err(crate::Failure::Unavailable(
                "synthetic private details".into(),
            )),
        );
        assert_eq!(
            LaunchError::Production(failure).to_string(),
            "shell ledger: unavailable"
        );
        let failure = crate::Failure::Unavailable("synthetic private contents unavailable".into());
        assert_eq!(
            LaunchError::Production(failure).to_string(),
            "production: unavailable"
        );
        let failure = crate::production::bootstrap_failure(
            crate::Failure::ServiceUnavailable {
                service: crate::production::TELEMETRY_PRUNING,
                message: "storage request queue full".into(),
            },
            Err(crate::Failure::Unavailable(
                "synthetic private details".into(),
            )),
        );
        assert_eq!(
            LaunchError::Production(failure).to_string(),
            "telemetry pruning: storage request queue full"
        );
    }

    #[test]
    fn shutdown_errors_retain_the_owner_report_and_later_host_failures() {
        let report = crate::Report::library(Err(ycoding_core::cca::error::ExecutorError::new(
            -32603,
            "synthetic cleanup",
        )));
        let error = super::launch_results([
            Err(LaunchError::Message("first host failure".into())),
            Err(LaunchError::Owner(report.clone())),
            Err(LaunchError::Message("last host failure".into())),
        ])
        .unwrap_err();
        let LaunchError::Shutdown { first, later } = error else {
            panic!("expected complete shutdown report")
        };
        assert_eq!(first.to_string(), "first host failure");
        assert!(matches!(&later[0], LaunchError::Owner(actual) if actual == &report));
        assert_eq!(later[1].to_string(), "last host failure");
        assert_eq!(
            later[0].to_string(),
            "production owner shutdown failed: library executor error -32603"
        );
        let stopped = LaunchError::CoreShutdown(crate::Failure::Unavailable(
            "analytics maintainer did not stop in time".into(),
        ));
        assert_eq!(
            stopped.to_string(),
            "production shutdown failed: analytics maintainer did not stop in time"
        );
    }

    #[test]
    fn production_environment_retains_only_explicit_frontend_metadata() {
        let home = std::env::temp_dir().join("ycoding-frontend-rebuild");
        let executable = home.join("node").to_string_lossy().into_owned();
        let Parsed::Run(config) = parse_launch(
            &["--frontend-executable".into(), executable.clone()],
            |key| (key == "HOME").then(|| home.to_string_lossy().into_owned()),
        )
        .unwrap() else {
            panic!("expected launch configuration")
        };
        let inherited = || {
            [
                (
                    "YCODING_FRONTEND_EXECUTABLE".into(),
                    "untrusted-executable".into(),
                ),
                (
                    "YCODING_FRONTEND_ARGUMENTS".into(),
                    "untrusted-arguments".into(),
                ),
                ("YCODING_PASSWORD".into(), "synthetic-password".into()),
                (
                    "YCODING_SERVER_PASSWORD".into(),
                    "synthetic-password".into(),
                ),
                ("PATH".into(), "synthetic-path".into()),
            ]
            .into_iter()
        };
        let rebuilt = production_environment(&config, inherited());
        assert_eq!(
            rebuilt.get("YCODING_FRONTEND_EXECUTABLE"),
            Some(&executable)
        );
        assert!(!rebuilt.contains_key("YCODING_FRONTEND_ARGUMENTS"));
        assert!(!rebuilt.contains_key("YCODING_PASSWORD"));
        assert!(!rebuilt.contains_key("YCODING_SERVER_PASSWORD"));
        let Parsed::Run(empty) = parse_launch(&[], |key| {
            (key == "HOME").then(|| home.to_string_lossy().into_owned())
        })
        .unwrap() else {
            panic!("expected launch configuration")
        };
        let expected = std::collections::BTreeMap::from([("PATH".into(), "synthetic-path".into())]);
        assert_eq!(production_environment(&empty, inherited()), expected);
    }

    #[test]
    fn frontend_launch_flag_is_explicit_absolute_and_not_read_from_environment() {
        let home = std::env::temp_dir().join("ycoding-frontend-launch");
        let frontend = home.join("installed").join("ycoding");
        let env = |key: &str| match key {
            "HOME" => Some(home.to_string_lossy().into_owned()),
            "YCODING_FRONTEND_EXECUTABLE" => Some("untrusted-environment-value".into()),
            _ => None,
        };
        let Parsed::Run(config) = parse_launch(
            &[
                "--frontend-executable".into(),
                frontend.to_string_lossy().into_owned(),
            ],
            env,
        )
        .unwrap() else {
            panic!("expected launch configuration")
        };
        assert_eq!(
            config.environment.get("YCODING_FRONTEND_EXECUTABLE"),
            Some(&frontend.to_string_lossy().into_owned())
        );
        let Parsed::Run(config) = parse_launch(&[], env).unwrap() else {
            panic!("expected launch configuration")
        };
        assert!(
            !config
                .environment
                .contains_key("YCODING_FRONTEND_EXECUTABLE")
        );
        assert!(matches!(
            parse_launch(
                &["--frontend-executable".into(), "relative/ycoding".into()],
                env
            ),
            Err(LaunchError::Usage(_))
        ));
        assert!(matches!(
            parse_launch(&["--frontend-executable".into()], env),
            Err(LaunchError::Usage(_))
        ));
    }

    #[test]
    fn readiness_rollback_cleanup_removes_only_verified_owned_copies_and_preserves_user_backups() {
        use ycoding_core::ycoding_store::{
            Catalog, Metadata, Options, Store, native,
            upgrade::{self, RetainedReason, rollback_manifest_path},
        };

        struct CleanupDir(std::path::PathBuf);
        impl Drop for CleanupDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let unique = format!(
            "ycoding-launch-rollback-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = CleanupDir(std::env::temp_dir().join(unique));
        std::fs::create_dir_all(&dir.0).unwrap();

        let database = dir.0.join("ycoding.redb");
        let target = native::catalog(native::DatabaseKind::Core);
        let predecessor = Catalog::new(
            target.version - 1,
            Box::leak(
                target
                    .tables()
                    .iter()
                    .copied()
                    .filter(|table| {
                        !ycoding_core::ycoding_store::session::prepared::TABLES.contains(table)
                    })
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            ),
        );
        let store = Store::initialize(
            &database,
            Options::core(),
            predecessor,
            Metadata::new([7; 16], 1),
        )
        .unwrap();
        store.shutdown().unwrap();

        let user_backup = dir.0.join("ycoding.redb.user-backup");
        std::fs::write(&user_backup, b"user-backup-bytes").unwrap();

        upgrade::core(&database, Options::core(), |_| Ok(u64::MAX)).unwrap();

        let owned_backup = dir.0.join(format!(
            "ycoding.redb.pre-upgrade-v{}-backup",
            target.version
        ));
        let manifest = rollback_manifest_path(&database);
        assert!(owned_backup.exists());
        assert!(manifest.exists());
        let expected_reclaimed = std::fs::metadata(&owned_backup).unwrap().len();

        let reopened = Store::open(&database, Options::core(), target).unwrap();
        let active_meta = reopened.metadata().clone();
        reopened.shutdown().unwrap();

        let storage = super::Storage::File(super::FileStorage {
            file: database.clone(),
            lease: dir.0.join("ycoding.lock"),
            analytics: dir.0.join("analytics"),
            slot: false,
        });

        let wrong_meta = Metadata::new(active_meta.database_identity, active_meta.generation + 1);
        let mismatched = super::cleanup_store_rollback_for_storage(&storage, &wrong_meta)
            .unwrap()
            .unwrap();
        assert!(mismatched.removed.is_empty());
        assert_eq!(mismatched.reclaimed_bytes, 0);
        assert_eq!(mismatched.retained.len(), 1);
        assert_eq!(
            mismatched.retained[0].reason,
            RetainedReason::DatabaseIdentityMismatch
        );
        assert!(owned_backup.exists());
        assert!(manifest.exists());
        assert!(user_backup.exists());

        let verified = super::cleanup_store_rollback_for_storage(&storage, &active_meta)
            .unwrap()
            .unwrap();
        assert_eq!(verified.removed, vec![owned_backup.clone()]);
        assert_eq!(verified.reclaimed_bytes, expected_reclaimed);
        assert!(verified.retained.is_empty());
        assert!(verified.manifest_removed);
        assert!(!owned_backup.exists());
        assert!(!manifest.exists());
        assert!(user_backup.exists());
    }
}
