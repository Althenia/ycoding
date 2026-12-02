//! One-shot advisory execution through the official Antigravity CLI.
//!
//! Subagent preflight reports the unavailable route until the official CLI can
//! verify an exact selected account and its effective confinement.

use std::{path::PathBuf, process::Stdio, time::Duration};

use serde::Deserialize;
use tokio::{
    io::{self, AsyncRead, AsyncReadExt as _},
    process::Command,
};
use ycoding_schema::{model, session_event::ProfileBinding};

use crate::resources::credential;

const MAX_PROMPT_BYTES: usize = 16 * 1024;
const MAX_STREAM_BYTES: u64 = 128 * 1024;
const DEADLINE: Duration = Duration::from_secs(65);

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("Antigravity headless requires an explicit saved profile.")]
    ProfileRequired,
    #[error("The selected Antigravity profile is unavailable.")]
    ProfileUnavailable,
    #[error("No verified official Antigravity CLI route is available for the selected profile.")]
    Unavailable,
    #[error("The official CLI account does not match the selected Antigravity profile.")]
    ProfileMismatch,
    #[error("Sign in with the official Antigravity CLI before using this profile.")]
    AuthenticationRequired,
    #[error("The official Antigravity CLI execution boundary could not be verified.")]
    ConfinementUnavailable,
    #[error("Enter a bounded advisory prompt for Antigravity.")]
    InvalidPrompt,
    #[error("The official Antigravity CLI could not complete this run.")]
    ExecutionFailed,
    #[error("The Antigravity CLI run timed out.")]
    TimedOut,
    #[error("Antigravity CLI output exceeded its bound.")]
    OutputLimit,
    #[error("Antigravity did not return a valid terminal response.")]
    InvalidResponse,
    #[error("Antigravity reported a terminal state other than success.")]
    Unsuccessful,
    #[error("Antigravity reported diagnostics. Tool completion is unconfirmed.")]
    Unconfirmed,
}

pub(crate) fn unavailable_reason(
    credentials: &credential::Service,
    selection: &model::Ref,
) -> Error {
    let Some(profile) = &selection.profile else {
        return Error::ProfileRequired;
    };
    let provider = &selection.provider_id.0;
    let Ok(binding) = credentials
        .bind(provider.clone(), provider.clone(), profile.0.clone())
        .and_then(|binding| {
            credentials.resolve_selection(provider, provider, &profile.0, &binding)?;
            binding.domain()
        })
    else {
        return Error::ProfileUnavailable;
    };
    match resolve_profile(&binding) {
        Err(error) => error,
        // A verified process would still need a dedicated advisory execution path.
        Ok(_) => Error::Unavailable,
    }
}

struct VerifiedProcess {
    binding: ProfileBinding,
    executable: PathBuf,
    directory: PathBuf,
    authenticated: bool,
    confined: bool,
}

fn resolve_profile(_selected: &ProfileBinding) -> Result<VerifiedProcess, Error> {
    // The public CLI contract supports local sign-in but exposes neither an
    // exact personal account selector nor an identity-bound run receipt.
    // A PATH executable and a cached account do not establish that binding.
    Err(Error::Unavailable)
}

/// Run through a verified official capability, with no fallback to another account.
pub async fn advise(selected: &ProfileBinding, prompt: &str) -> Result<String, Error> {
    run(selected, prompt, resolve_profile).await
}

async fn run(
    selected: &ProfileBinding,
    prompt: &str,
    resolve: impl FnOnce(&ProfileBinding) -> Result<VerifiedProcess, Error>,
) -> Result<String, Error> {
    let prompt = prompt.trim();
    if prompt.is_empty()
        || prompt.starts_with(['/', '-'])
        || prompt.contains('\0')
        || prompt.len() > MAX_PROMPT_BYTES
    {
        return Err(Error::InvalidPrompt);
    }

    let process = resolve(selected)?;
    if process.binding != *selected {
        return Err(Error::ProfileMismatch);
    }
    if !process.authenticated {
        return Err(Error::AuthenticationRequired);
    }
    if !process.confined || !process.executable.is_absolute() || !process.directory.is_absolute() {
        return Err(Error::ConfinementUnavailable);
    }

    let mut child = Command::new(process.executable)
        .args([
            "--mode",
            "plan",
            "--sandbox",
            "--disable-slash-commands",
            "--output-format",
            "json",
            "--print-timeout",
            "60s",
            "-p",
            prompt,
        ])
        .current_dir(process.directory)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| Error::ExecutionFailed)?;
    let stdout = child.stdout.take().ok_or(Error::ExecutionFailed)?;
    let stderr = child.stderr.take().ok_or(Error::ExecutionFailed)?;

    let settled = tokio::time::timeout(DEADLINE, async {
        tokio::try_join!(read_bounded(stdout), read_bounded(stderr), async {
            child.wait().await.map_err(|_| Error::ExecutionFailed)
        })
    })
    .await;

    let error = match settled {
        Ok(Ok((stdout, stderr, status))) => return response(status.success(), &stdout, &stderr),
        Ok(Err(error)) => error,
        Err(_) => Error::TimedOut,
    };
    let _ = child.kill().await;
    let _ = child.wait().await;
    Err(error)
}

async fn read_bounded(stream: impl AsyncRead + Unpin) -> Result<Vec<u8>, Error> {
    let mut output = Vec::new();
    io::copy(&mut stream.take(MAX_STREAM_BYTES + 1), &mut output)
        .await
        .map_err(|_| Error::ExecutionFailed)?;
    if output.len() as u64 > MAX_STREAM_BYTES {
        return Err(Error::OutputLimit);
    }
    Ok(output)
}

#[derive(Deserialize)]
struct Envelope {
    status: String,
    response: Option<String>,
    error: Option<serde_json::Value>,
}

fn response(exit_success: bool, stdout: &[u8], stderr: &[u8]) -> Result<String, Error> {
    let result: Envelope = serde_json::from_slice(stdout).map_err(|_| Error::InvalidResponse)?;
    if !exit_success || result.status != "SUCCESS" || result.error.is_some() {
        return Err(Error::Unsuccessful);
    }
    // A soft permission denial can still exit zero with a response, and its
    // stderr diagnostic has no documented machine-readable denial schema.
    if stderr.iter().any(|byte| !byte.is_ascii_whitespace()) {
        return Err(Error::Unconfirmed);
    }
    result
        .response
        .filter(|text| !text.trim().is_empty())
        .ok_or(Error::InvalidResponse)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{DirBuilderExt, PermissionsExt as _},
        sync::atomic::{AtomicUsize, Ordering},
    };
    use ycoding_schema::{LosslessString, credential, integration_id, model, provider, schema};

    fn binding(profile: &str, generation: i64) -> ProfileBinding {
        ProfileBinding {
            provider_id: provider::Id("antigravity".into()),
            integration_id: integration_id::IntegrationId::new(LosslessString::from("antigravity"))
                .unwrap(),
            profile: model::ProfileName(profile.into()),
            credential_id: credential::Id("credential_fixture".into()),
            account_generation: schema::NonNegativeInt::new(generation).unwrap(),
        }
    }

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
            let directory = std::env::temp_dir().join(format!(
                "ycoding-antigravity-fixture-{}-{sequence}",
                std::process::id()
            ));
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
            Self(directory)
        }

        fn executable(&self, script: &str) -> PathBuf {
            let executable = self.0.join("synthetic-approval");
            fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            executable
        }

        fn verified(&self, binding: ProfileBinding, executable: PathBuf) -> VerifiedProcess {
            VerifiedProcess {
                binding,
                executable,
                directory: self.0.clone(),
                authenticated: true,
                confined: true,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn missing_official_binding_is_unavailable_without_dispatch() {
        assert_eq!(
            advise(&binding("personal-a", 3), "Describe a harmless color.").await,
            Err(Error::Unavailable)
        );
    }

    #[tokio::test]
    async fn actual_runner_uses_exact_one_shot_argv_for_the_verified_profile() {
        let fixture = Fixture::new();
        let executable = fixture.executable(
            r#"
[ "$#" -eq 10 ] &&
[ "$1" = "--mode" ] && [ "$2" = "plan" ] &&
[ "$3" = "--sandbox" ] && [ "$4" = "--disable-slash-commands" ] &&
[ "$5" = "--output-format" ] && [ "$6" = "json" ] &&
[ "$7" = "--print-timeout" ] && [ "$8" = "60s" ] &&
[ "$9" = "-p" ] && [ "${10}" = "Describe a color; without tools." ] || exit 9
printf '%s\n' '{"status":"SUCCESS","response":"Blue."}'
"#,
        );
        let selected = binding("personal-a", 3);
        let output = run(
            &selected,
            "  Describe a color; without tools.  ",
            |request| {
                assert_eq!(*request, selected);
                Ok(fixture.verified(selected.clone(), executable))
            },
        )
        .await;
        assert_eq!(output, Ok("Blue.".into()));
    }

    #[tokio::test]
    async fn mismatched_profile_generation_auth_and_confinement_prevent_dispatch() {
        let fixture = Fixture::new();
        let sentinel = fixture.0.join("executed");
        let executable = fixture.executable("printf '%s' execution > executed");
        let selected = binding("personal-a", 3);
        for (profile, generation, authenticated, confined, expected) in [
            ("personal-b", 3, true, true, Error::ProfileMismatch),
            ("personal-a", 2, true, true, Error::ProfileMismatch),
            ("personal-a", 3, false, true, Error::AuthenticationRequired),
            ("personal-a", 3, true, false, Error::ConfinementUnavailable),
        ] {
            let mut receipt = fixture.verified(binding(profile, generation), executable.clone());
            receipt.authenticated = authenticated;
            receipt.confined = confined;
            let actual = run(&selected, "Describe a harmless color.", |_| Ok(receipt)).await;
            assert_eq!(actual, Err(expected));
        }
        assert_eq!(
            run(&selected, " /model", |_| panic!(
                "slash command must not resolve"
            ))
            .await,
            Err(Error::InvalidPrompt)
        );
        assert!(!sentinel.exists());
    }

    #[tokio::test]
    async fn process_exit_zero_with_tool_denial_is_unconfirmed() {
        let fixture = Fixture::new();
        let executable = fixture.executable(
            r#"printf '%s\n' '{"status":"SUCCESS","response":"Partial answer."}'
printf '%s\n' 'Permission denied for fixture action.' >&2"#,
        );
        let selected = binding("personal-a", 3);
        let output = run(&selected, "Describe a harmless color.", |_| {
            Ok(fixture.verified(selected.clone(), executable))
        })
        .await;
        assert_eq!(output, Err(Error::Unconfirmed));
    }

    #[tokio::test]
    async fn bounded_stream_rejects_excess_output_and_preserves_exact_maximum() {
        assert_eq!(
            read_bounded(tokio::io::repeat(b'x')).await,
            Err(Error::OutputLimit)
        );
        let exact = tokio::io::repeat(b'x').take(MAX_STREAM_BYTES);
        assert_eq!(
            read_bounded(exact).await.unwrap().len() as u64,
            MAX_STREAM_BYTES
        );
    }

    #[tokio::test]
    async fn cancellation_reaps_the_active_cli_process() {
        const WAIT: Duration = Duration::from_secs(3);
        let fixture = Fixture::new();
        let executable =
            fixture.executable(r#"printf '%s\n' "$$" > child-pid; while :; do :; done"#);
        let receipt = fixture.verified(binding("personal-a", 3), executable);
        let task = tokio::spawn(async move {
            run(
                &binding("personal-a", 3),
                "Describe a harmless color.",
                |_| Ok(receipt),
            )
            .await
        });
        let pid = tokio::time::timeout(WAIT, async {
            loop {
                if let Some(pid) = fs::read_to_string(fixture.0.join("child-pid"))
                    .ok()
                    .and_then(|id| id.trim().parse::<libc::pid_t>().ok())
                    .filter(|id| *id > 1)
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let pid = pid.expect("fixture CLI did not start");
        let gone = tokio::time::timeout(WAIT, async {
            loop {
                // Signal zero observes only the private fixture process.
                if unsafe { libc::kill(pid, 0) } != 0
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        if gone.is_err() {
            // Clean up the controlled fixture even if the cancellation assertion fails.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        assert!(gone.is_ok(), "the cancelled fixture CLI remained active");
    }

    #[test]
    fn requires_terminal_success_and_nonempty_response() {
        for state in [
            "ERROR",
            "CANCELED",
            "INTERRUPTED",
            "INVALID",
            "WAITING",
            "RUNNING",
        ] {
            assert_eq!(
                response(
                    true,
                    format!(r#"{{"status":"{state}","response":"Partial"}}"#).as_bytes(),
                    b""
                ),
                Err(Error::Unsuccessful),
            );
        }
        assert_eq!(
            response(false, br#"{"status":"SUCCESS","response":"Blue."}"#, b""),
            Err(Error::Unsuccessful),
        );
        assert_eq!(
            response(true, br#"{"status":"SUCCESS","response":" "}"#, b""),
            Err(Error::InvalidResponse),
        );
        assert_eq!(
            response(
                true,
                br#"{"status":"ERROR","status":"SUCCESS","response":"Blue."}"#,
                b""
            ),
            Err(Error::InvalidResponse),
        );
    }
}
