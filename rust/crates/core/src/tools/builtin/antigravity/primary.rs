use super::{
    Error, MAX_PROMPT_BYTES, MAX_STREAM_BYTES,
    stream::{Reply, Stream, Update},
};
use crate::platform::{process, sandbox};
use std::{
    collections::VecDeque,
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

pub const PROVIDER_ID: &str = "antigravity";

const CHAT_SETTINGS: &str = r#"{"modelProvider":"","toolPermission":"strict","permissions":{"deny":["read_file(*)","write_file(*)","command(*)","mcp(*)","read_url(*)","execute_url(*)"]}}"#;

pub fn executable(path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(if cfg!(windows) { "agy.exe" } else { "agy" }))
        .find(|candidate| {
            let Ok(metadata) = candidate.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            metadata.is_file()
        })
}

pub(super) fn valid_slug(slug: &str) -> bool {
    slug.starts_with(|ch: char| ch.is_ascii_alphanumeric())
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-:".contains(&byte))
}

pub(super) fn environment() -> impl Iterator<Item = (String, String)> {
    [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "SYSTEMROOT",
        "USER",
        "LOGNAME",
        "PATH",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "TMP",
        "TEMP",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
    ]
    .into_iter()
    .filter_map(|key| std::env::var(key).ok().map(|value| (key.to_owned(), value)))
}

pub(crate) struct Invocation {
    command: process::Command,
    conversation: Option<String>,
    pub resource: String,
}

pub(crate) struct Running {
    process: process::Process,
    output: Option<tokio::sync::mpsc::Receiver<process::Chunk>>,
    parser: Stream,
    updates: VecDeque<Update>,
    conversation: Option<String>,
    line: Vec<u8>,
    stderr: Vec<u8>,
    stdout_bytes: usize,
}

impl Invocation {
    pub(crate) fn new(
        executable: &Path,
        directory: &Path,
        slug: &str,
        prompt: &str,
        conversation: Option<&str>,
        mode: sandbox::Mode,
    ) -> Result<Self, Error> {
        if !valid_slug(slug) {
            return Err(Error::InvalidSelection);
        }
        if prompt.trim().is_empty() || prompt.contains('\0') || prompt.len() > MAX_PROMPT_BYTES {
            return Err(Error::InvalidPrompt);
        }
        let executable = executable
            .to_str()
            .filter(|_| executable.is_absolute())
            .ok_or(Error::MissingExecutable)?;
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(Error::InvalidCatalogLocation);
        }
        let print = format!("--print={prompt}");
        let mut args = vec![
            "--settings",
            CHAT_SETTINGS,
            "--model",
            slug,
            "--output-format",
            "stream-json",
            "--print-timeout",
            "10m",
            "--disable-slash-commands",
            &print,
        ];
        if let Some(conversation) = conversation {
            args.extend(["--conversation", conversation]);
        }
        let resource = std::iter::once(executable)
            .chain(args.iter().copied())
            .map(|argument| {
                if argument
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-/=".contains(&byte))
                {
                    argument.to_owned()
                } else {
                    format!("'{}'", argument.replace('\'', "'\\''"))
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let mut command = process::Command::new(executable, args);
        command.cwd = Some(directory.to_owned());
        command.stdin = process::Input::Ignore;
        command.timeout = Duration::from_secs(605);
        command.group_cleanup = true;
        command.kill.force_kill_after = Some(Duration::from_secs(1));
        command.extend_env = false;
        command.env = environment().collect();
        let command = sandbox::Selection::prepare(command, mode)
            .map_err(|_| Error::ConfinementUnavailable)?
            .command;
        Ok(Self {
            command,
            resource,
            conversation: conversation.map(str::to_owned),
        })
    }

    pub(crate) async fn start(self) -> Result<Running, Error> {
        let mut process = process::spawn(self.command)
            .await
            .map_err(|_| Error::ExecutionFailed)?;
        let output = process.take_output().ok_or(Error::ExecutionFailed)?;
        Ok(Running {
            process,
            output: Some(output),
            parser: Stream::new(),
            updates: VecDeque::new(),
            conversation: self.conversation,
            line: Vec::new(),
            stderr: Vec::new(),
            stdout_bytes: 0,
        })
    }
}

impl Running {
    fn push_line(&mut self) -> Result<(), Error> {
        let updates = self.parser.push(&self.line)?;
        self.line.clear();
        for update in updates {
            if let Update::Init(id) = &update
                && (id.len() > 128
                    || !valid_slug(id)
                    || self
                        .conversation
                        .as_ref()
                        .is_some_and(|expected| expected != id))
            {
                return Err(Error::InvalidResponse);
            }
            self.updates.push_back(update);
        }
        Ok(())
    }

    pub(crate) async fn next(&mut self) -> Result<Option<Update>, Error> {
        loop {
            if let Some(update) = self.updates.pop_front() {
                return Ok(Some(update));
            }
            let Some(output) = &mut self.output else {
                return Ok(None);
            };
            let Some(chunk) = output.recv().await else {
                self.output = None;
                if !self.line.is_empty() {
                    self.push_line()?;
                }
                continue;
            };
            match chunk.kind {
                process::StreamKind::Stdout => {
                    self.stdout_bytes += chunk.bytes.len();
                    if self.stdout_bytes > MAX_STREAM_BYTES as usize {
                        return Err(Error::OutputLimit);
                    }
                    for part in chunk.bytes.split_inclusive(|byte| *byte == b'\n') {
                        if let Some(line) = part.strip_suffix(b"\n") {
                            self.line.extend_from_slice(line);
                            self.push_line()?;
                        } else {
                            self.line.extend_from_slice(part);
                        }
                    }
                }
                process::StreamKind::Stderr => {
                    if self.stderr.len() + chunk.bytes.len() > MAX_STREAM_BYTES as usize {
                        return Err(Error::OutputLimit);
                    }
                    self.stderr.extend(chunk.bytes);
                }
                process::StreamKind::Fd(_) => {}
            }
        }
    }

    pub(crate) async fn finish(mut self) -> Result<Reply, Error> {
        if self.output.is_some() || !self.updates.is_empty() {
            return Err(Error::InvalidResponse);
        }
        let exit = self
            .process
            .wait()
            .await
            .map_err(|_| Error::ExecutionFailed)?;
        if exit.reason == process::Termination::Timeout {
            return Err(Error::TimedOut);
        }
        if exit.code != Some(0) {
            if String::from_utf8_lossy(&self.stderr)
                .to_ascii_lowercase()
                .contains("authentication required")
            {
                return Err(Error::AuthenticationRequired);
            }
            return Err(Error::Unsuccessful);
        }
        self.parser.finish()
    }
}
