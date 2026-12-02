use super::{Envelope, Error, MAX_PROMPT_BYTES, MAX_STREAM_BYTES};
use crate::platform::{process, sandbox};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};
use ycoding_schema::model;

pub const AGENT_ID: &str = "agy";

pub fn executable(path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(if cfg!(windows) { "agy.exe" } else { AGENT_ID }))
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
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

pub(crate) fn slug(selection: &model::Ref) -> Result<&str, Error> {
    if selection.provider_id.0.as_str() != Some(AGENT_ID) || selection.profile.is_some() {
        return Err(Error::InvalidSelection);
    }
    let slug = selection
        .id
        .as_str()
        .filter(|slug| valid_slug(slug))
        .ok_or(Error::InvalidSelection)?;
    if selection.variant.is_some() {
        return Err(Error::EffortUnavailable);
    }
    Ok(slug)
}

pub(crate) struct Invocation {
    command: process::Command,
    conversation: Option<String>,
    pub resource: String,
}

pub(crate) struct Reply {
    pub conversation: String,
    pub text: String,
}

impl Invocation {
    pub(crate) fn new(
        executable: &Path,
        directory: &Path,
        selection: &model::Ref,
        prompt: &str,
        conversation: Option<&str>,
        mode: sandbox::Mode,
    ) -> Result<Self, Error> {
        let slug = slug(selection)?;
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
            r#"{"modelProvider":""}"#,
            "--model",
            slug,
            "--output-format",
            "json",
            "--print-timeout",
            "10m",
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
        command.env = [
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
        .collect();
        let command = sandbox::Selection::prepare(command, mode)
            .map_err(|_| Error::ConfinementUnavailable)?
            .command;
        Ok(Self {
            command,
            resource,
            conversation: conversation.map(str::to_owned),
        })
    }

    pub(crate) async fn run(self) -> Result<Reply, Error> {
        let result = process::run(
            self.command,
            process::RunOptions {
                max_output_bytes: Some(MAX_STREAM_BYTES as usize),
                max_error_bytes: Some(MAX_STREAM_BYTES as usize),
                ..Default::default()
            },
        )
        .await
        .map_err(|_| Error::ExecutionFailed)?;
        if result.stdout_truncated || result.stderr_truncated {
            return Err(Error::OutputLimit);
        }
        if result.exit.code != Some(0)
            && [&result.stdout, &result.stderr].into_iter().any(|stream| {
                String::from_utf8_lossy(stream)
                    .to_ascii_lowercase()
                    .contains("authentication required")
            })
        {
            return Err(Error::AuthenticationRequired);
        }
        let settled: Envelope = serde_json::from_slice(&result.stdout).map_err(|_| {
            if result.exit.code == Some(0) {
                Error::InvalidResponse
            } else {
                Error::Unsuccessful
            }
        })?;
        if result.exit.code != Some(0) || settled.status != "SUCCESS" || settled.error.is_some() {
            return Err(Error::Unsuccessful);
        }
        let text = settled
            .response
            .filter(|text| !text.trim().is_empty())
            .ok_or(Error::InvalidResponse)?;
        let conversation = settled
            .conversation_id
            .filter(|id| {
                id.len() <= 128
                    && valid_slug(id)
                    && self
                        .conversation
                        .as_ref()
                        .is_none_or(|expected| expected == id)
            })
            .ok_or(Error::InvalidResponse)?;
        Ok(Reply { conversation, text })
    }
}
