use super::Error;
use crate::exec::{fs, timeout};
use compio::{io::AsyncReadExt, process::Command};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

const CONFIG_DIRECTORY_VERSION: (u32, u32, u32) = (2, 1, 268);
const MAX_OUTPUT: u64 = 8192;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// Evidence that the selected CLI reported an authenticated claude.ai
/// configuration directory. Its version does not establish inference support.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CliProfilePreflight {
    version: (u32, u32, u32),
}

impl CliProfilePreflight {
    pub fn version(self) -> (u32, u32, u32) {
        self.version
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthStatus {
    config_directory: PathBuf,
    auth_method: String,
    logged_in: bool,
    api_provider: Option<String>,
    api_key_source: Option<String>,
}

fn version(output: &[u8]) -> Result<(u32, u32, u32), Error> {
    let line = std::str::from_utf8(output)
        .map_err(|_| Error::Rejected)?
        .trim();
    let numeric = line.strip_suffix(" (Claude Code)").unwrap_or(line);
    let mut parts = numeric.split('.');
    let mut next = || {
        let part = parts.next().ok_or(Error::Rejected)?;
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(Error::Rejected);
        }
        part.parse::<u32>().map_err(|_| Error::Rejected)
    };
    let version = (next()?, next()?, next()?);
    if parts.next().is_some() || version < CONFIG_DIRECTORY_VERSION {
        return Err(Error::Rejected);
    }
    Ok(version)
}

async fn status(output: &[u8], directory: &Path, exit_code: Option<i32>) -> Result<(), Error> {
    let status: AuthStatus =
        serde_json::from_slice(output).map_err(|_| Error::ClaudeCliIncompatible)?;
    if !reports_directory(&status.config_directory, directory).await {
        return Err(Error::ClaudeCliIncompatible);
    }
    let subscription_route = matches!(status.api_provider.as_deref(), None | Some("firstParty"))
        && status.api_key_source.is_none();
    match (exit_code, status.logged_in, status.auth_method.as_str()) {
        (Some(0), true, "claude.ai") if subscription_route => Ok(()),
        (Some(1), false, "none") if subscription_route => Err(Error::ClaudeCliUnauthenticated),
        (
            Some(0),
            true,
            "claude.ai" | "oauth_token" | "api_key" | "api_key_helper" | "third_party",
        )
        | (Some(1), false, "none") => Err(Error::ClaudeCliNonSubscription),
        _ => Err(Error::ClaudeCliIncompatible),
    }
}

async fn reports_directory(reported: &Path, selected: &Path) -> bool {
    if reported.as_os_str() == selected.as_os_str() {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        let (Some(reported_text), Some(selected_text)) = (reported.to_str(), selected.to_str())
        else {
            return false;
        };
        if icu_normalizer::ComposingNormalizer::new_nfc().normalize(selected_text) != reported_text
        {
            return false;
        }
        let (Ok(reported), Ok(selected)) = (
            fs::symlink_metadata(reported).await,
            fs::symlink_metadata(selected).await,
        ) else {
            return false;
        };
        reported.is_dir()
            && selected.is_dir()
            && (reported.dev(), reported.ino()) == (selected.dev(), selected.ino())
    }
    #[cfg(not(unix))]
    false
}

async fn check_directory(directory: &Path) -> Result<(), Error> {
    if !directory.is_absolute()
        || !fs::symlink_metadata(directory)
            .await
            .map_err(|_| Error::ClaudeCliProfileUnavailable)?
            .is_dir()
        || fs::canonicalize(directory)
            .await
            .map_err(|_| Error::ClaudeCliProfileUnavailable)?
            .as_os_str()
            != directory.as_os_str()
    {
        return Err(Error::ClaudeCliProfileUnavailable);
    }
    match fs::symlink_metadata(directory.join(".credentials.json")).await {
        Ok(file) if file.is_file() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if file.nlink() != 1 {
                    return Err(Error::ClaudeCliProfileUnavailable);
                }
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(Error::ClaudeCliProfileUnavailable),
    }
}

async fn output(
    executable: &Path,
    directory: &Path,
    prefix: &[String],
    args: &[&str],
) -> Result<(Vec<u8>, std::process::ExitStatus), Error> {
    output_with_timeout(executable, directory, prefix, args, COMMAND_TIMEOUT).await
}

async fn output_with_timeout(
    executable: &Path,
    directory: &Path,
    prefix: &[String],
    args: &[&str],
    deadline: Duration,
) -> Result<(Vec<u8>, std::process::ExitStatus), Error> {
    let executable = executable.to_path_buf();
    let directory = directory.to_path_buf();
    let prefix = prefix.to_vec();
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    crate::exec::spawn_local(async move {
        let mut command = Command::new(&executable);
        command
            .args(&prefix)
            .args(&args)
            .current_dir(&directory)
            .env_clear();
        for key in [
            "HOME",
            "PATH",
            "TMPDIR",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "DBUS_SESSION_BUS_ADDRESS",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command.env("CLAUDE_CONFIG_DIR", &directory);
        let _ = command.stdin(Stdio::null());
        let _ = command.stdout(Stdio::piped());
        let _ = command.stderr(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);
        let mut child = crate::platform::process::tree::Owned::new(
            command.spawn().map_err(|_| Error::ClaudeCliMissing)?,
            cfg!(unix),
        );
        let stdout = child.stdout.take().ok_or(Error::Rejected)?;
        let settled = timeout(deadline, async {
            let compio::BufResult(res, output) =
                stdout.take(MAX_OUTPUT + 1).read_to_end(Vec::new()).await;
            res.map_err(|_| Error::Rejected)?;
            if output.len() as u64 > MAX_OUTPUT {
                return Err(Error::ClaudeCliIncompatible);
            }
            let status = child
                .wait()
                .await
                .map_err(|_| Error::ClaudeCliIncompatible)?;
            Ok((output, status))
        })
        .await;
        let error = match settled {
            Ok(Ok(result)) => return Ok(result),
            Ok(Err(error)) => error,
            Err(_) => Error::Rejected,
        };
        #[cfg(unix)]
        if let Some(pid) = child.id() {
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        let _ = child.start_kill();
        let _ = child.wait().await;
        Err(error)
    })
    .await
    .map_err(|_| Error::Rejected)?
}

pub(super) async fn probe(
    executable: &Path,
    directory: &Path,
) -> Result<CliProfilePreflight, Error> {
    probe_command(executable, &[], directory).await
}

pub(super) async fn probe_command(
    executable: &Path,
    prefix: &[String],
    directory: &Path,
) -> Result<CliProfilePreflight, Error> {
    if !executable.is_absolute() {
        return Err(Error::Rejected);
    }
    let executable = fs::canonicalize(executable)
        .await
        .map_err(|_| Error::ClaudeCliMissing)?;
    if !fs::metadata(&executable)
        .await
        .map_err(|_| Error::Rejected)?
        .is_file()
    {
        return Err(Error::Rejected);
    }
    check_directory(directory).await?;
    let (version_output, exit) = output(&executable, directory, prefix, &["--version"]).await?;
    if !exit.success() {
        return Err(Error::ClaudeCliIncompatible);
    }
    let version = version(&version_output).map_err(|_| Error::ClaudeCliIncompatible)?;
    check_directory(directory).await?;
    let (auth_output, exit) = output(
        &executable,
        directory,
        prefix,
        &["--setting-sources", "", "auth", "status"],
    )
    .await?;
    status(&auth_output, directory, exit.code()).await?;
    check_directory(directory).await?;
    Ok(CliProfilePreflight { version })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!(
                "ycoding-profile-preflight-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&base).unwrap();
            let base = base.canonicalize().unwrap();
            std::fs::create_dir(base.join("profile")).unwrap();
            Self(base)
        }

        fn executable(&self, status: &str) -> PathBuf {
            let path = self.0.join("fixture-claude");
            let script = format!(
                r#"#!/bin/sh
[ "$CLAUDE_CONFIG_DIR" = "$PWD" ] || exit 22
[ -z "$ANTHROPIC_API_KEY" ] || exit 23
case "$#" in
  1) [ "$1" = "--version" ] || exit 24; printf '2.1.268 (Claude Code)\n' ;;
  4) [ "$1" = --setting-sources ] && [ -z "$2" ] && [ "$3" = auth ] && [ "$4" = status ] || exit 25
{status}
     ;;
  *) exit 26 ;;
esac
"#
            );
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const MATCH: &str = r#"printf '{"configDirectory":"%s","authMethod":"claude.ai","loggedIn":true}\n' "$CLAUDE_CONFIG_DIR""#;

    #[compio::test]
    async fn subprocess_rejects_credentials_linked_outside_the_selected_profile() {
        let fixture = Fixture::new();
        let profile = fixture.0.join("profile");
        let outside = fixture.0.join("other-profile-credentials");
        let credentials = profile.join(".credentials.json");
        std::fs::write(&outside, "{}").unwrap();
        let exe = fixture.executable(MATCH);

        symlink(&outside, &credentials).unwrap();
        assert_eq!(
            probe(&exe, &profile).await,
            Err(Error::ClaudeCliProfileUnavailable)
        );
        std::fs::remove_file(&credentials).unwrap();
        std::fs::hard_link(&outside, &credentials).unwrap();
        assert_eq!(
            probe(&exe, &profile).await,
            Err(Error::ClaudeCliProfileUnavailable)
        );
        std::fs::remove_file(&credentials).unwrap();
        std::fs::write(&credentials, "{}").unwrap();
        assert!(probe(&exe, &profile).await.is_ok());
    }

    #[compio::test]
    async fn subprocess_requires_the_exact_profile_and_authentication_method() {
        let fixture = Fixture::new();
        let profile = fixture.0.join("profile");
        let exe = fixture.executable(MATCH);
        assert_eq!(probe(&exe, &profile).await.unwrap().version(), (2, 1, 268));
        let alias = fixture.0.join("alias");
        symlink(&profile, &alias).unwrap();
        assert!(probe(&exe, &alias).await.is_err());
        assert!(probe(Path::new("fixture-claude"), &profile).await.is_err());

        let wrong_dir = MATCH.replace("$CLAUDE_CONFIG_DIR", "$CLAUDE_CONFIG_DIR/../profile");
        let wrong_method = MATCH.replace("claude.ai", "oauth_token");
        let contradictory = MATCH.replace("true", "false");
        let contradictory_exit = format!("{MATCH}\nexit 1");
        let signed_out = format!(
            "{}\nexit 1",
            MATCH.replace("claude.ai", "none").replace("true", "false")
        );
        assert_eq!(
            probe(&fixture.executable(&signed_out), &profile).await,
            Err(Error::ClaudeCliUnauthenticated)
        );
        assert_eq!(
            probe(
                &fixture.executable(&format!("{wrong_dir}\nexit 1")),
                &profile
            )
            .await,
            Err(Error::ClaudeCliIncompatible)
        );
        let oversize = format!("{MATCH}\nprintf '{}'", "x".repeat(MAX_OUTPUT as usize));
        for script in [
            wrong_dir,
            wrong_method,
            contradictory,
            contradictory_exit,
            oversize,
        ] {
            assert!(probe(&fixture.executable(&script), &profile).await.is_err());
        }
    }

    #[compio::test]
    async fn parser_requires_a_supported_version_and_complete_unambiguous_status() {
        for input in [
            b"2.1.267".as_slice(),
            b"2.1",
            b"2.1.268-dev",
            b"2.1.268 2.1.269",
            b"\xff",
        ] {
            assert!(version(input).is_err());
        }
        let directory = Path::new("/profile");
        for input in [
            r#"{"authMethod":"claude.ai"}"#,
            r#"{"configDirectory":"/profile","authMethod":"claude.ai"}"#,
            r#"{"configDirectory":"/profile","authMethod":"none"}"#,
            r#"{"configDirectory":"/profile","authMethod":"api_key"}"#,
            r#"{"configDirectory":"/profile","authMethod":"api_key_helper"}"#,
            r#"{"configDirectory":"/profile","authMethod":"third_party"}"#,
            r#"{"configDirectory":"/profile","authMethod":"claude.ai","apiProvider":"gateway","loggedIn":true}"#,
            r#"{"configDirectory":"/profile","configDirectory":"/profile","authMethod":"claude.ai"}"#,
            r#"{"configDirectory":"/profile","authMethod":"claude.ai"}{}"#,
        ] {
            assert!(status(input.as_bytes(), directory, Some(0)).await.is_err());
        }
        assert!(
            status(
                br#"{"configDirectory":"/profile","authMethod":"claude.ai","loggedIn":true}"#,
                directory,
                Some(0),
            )
            .await
            .is_ok()
        );
        assert_eq!(
            status(
                br#"{"configDirectory":"/profile","authMethod":"claude.ai","loggedIn":true,"apiKeySource":"apiKeyHelper"}"#,
                directory,
                Some(0),
            )
            .await,
            Err(Error::ClaudeCliNonSubscription)
        );
    }

    #[compio::test]
    async fn output_timeout_kills_forked_descendant_process_group() {
        let fixture = Fixture::new();
        let profile = fixture.0.join("profile");
        let pid_file = fixture.0.join("descendant-pid");
        let path = fixture.0.join("hang-claude");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nsleep 30 >/dev/null 2>&1 &\nprintf '%s\\n' \"$!\" > \"{}\"\nwait\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let result = output_with_timeout(
            &path,
            &profile,
            &[],
            &["--version"],
            Duration::from_millis(400),
        )
        .await;
        assert_eq!(result, Err(Error::Rejected));
        let descendant: u32 = std::fs::read_to_string(&pid_file)
            .expect("descendant pid file must exist")
            .trim()
            .parse()
            .expect("valid descendant pid");
        let gone = crate::exec::timeout(Duration::from_secs(3), async {
            while crate::platform::process::is_alive(descendant).unwrap_or(false) {
                crate::exec::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        if gone.is_err() {
            unsafe {
                libc::kill(descendant as libc::pid_t, libc::SIGKILL);
            }
        }
        assert!(
            gone.is_ok(),
            "forked descendant remained alive after timeout"
        );
    }
}
