use compio::{buf::BufResult, io::AsyncRead as _, process::Command};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CStr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};

const ENV_START_MARKER: &[u8] = b"\0__YCODING_ENV_START__\0";
const ENV_END_MARKER: &[u8] = b"\0__YCODING_ENV_END__\0";
const SHELL_ENV_SCRIPT: &str = r"/usr/bin/printf '\0__YCODING_ENV_START__\0'; /usr/bin/env -0; /usr/bin/printf '\0__YCODING_ENV_END__\0'";
const INTERACTIVE_ENV_TIMEOUT: Duration = Duration::from_secs(5);
const LOGIN_ENV_TIMEOUT: Duration = Duration::from_secs(5);
const SHELL_ENV_LIMIT: usize = 1024 * 1024;
const FALLBACK_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "local-bundle")
))]
pub(super) async fn install(version: &str, cli_sha256: &str, runtime_sha256: &str) -> bool {
    let Some(home) = std::env::var_os("HOME").filter(|home| Path::new(home).is_absolute()) else {
        return false;
    };
    run(
        command(Path::new(&home), version, cli_sha256, runtime_sha256),
        Duration::from_secs(900),
    )
    .await
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "local-bundle")
))]
pub(super) fn rollback_manifest_present() -> bool {
    let Some(home) = std::env::var_os("HOME").filter(|home| Path::new(home).is_absolute()) else {
        return false;
    };
    std::fs::symlink_metadata(Path::new(&home).join(".ycoding/bin/.ycoding-rollback-manifest"))
        .is_ok()
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "local-bundle")
))]
pub(super) async fn cleanup_rollback() -> bool {
    let Some(home) = std::env::var_os("HOME").filter(|home| Path::new(home).is_absolute()) else {
        return false;
    };
    let manifest = Path::new(&home).join(".ycoding/bin/.ycoding-rollback-manifest");
    if matches!(
        std::fs::symlink_metadata(&manifest),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    ) {
        return true;
    }
    run(cleanup_command(Path::new(&home)), Duration::from_secs(60)).await
}

const ABANDONED_AFTER: Duration = Duration::from_secs(60);

fn abandoned_install(home: &Path, version: &str, now: SystemTime) -> bool {
    let bin = home.join(".ycoding/bin");
    let Ok(entries) = std::fs::read_dir(&bin) else {
        return false;
    };
    let installed = std::fs::metadata(bin.join(".ycoding-native-release"))
        .and_then(|metadata| metadata.modified())
        .ok();
    entries.filter_map(Result::ok).any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with(".ycoding-native-receipt.")
            && entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|staged| {
                    installed.is_none_or(|installed| installed <= staged)
                        && now
                            .duration_since(staged)
                            .is_ok_and(|age| age >= ABANDONED_AFTER)
                })
            && std::fs::read_to_string(entry.path())
                .is_ok_and(|record| record.split(' ').next() == Some(version))
    })
}

pub(super) fn unfinished_message(version: &str) -> String {
    format!(
        "The terminal update did not finish and could not be repaired now. To finish it, run this in Terminal: curl -fsSL https://raw.githubusercontent.com/Althenia/ycoding/v{version}/script/install.sh | YCODING_VERSION={version} sh. The app tries again the next time you open it."
    )
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "local-bundle")
))]
pub(super) fn abandoned_install_present(version: &str) -> bool {
    let Some(home) = std::env::var_os("HOME").filter(|home| Path::new(home).is_absolute()) else {
        return false;
    };
    abandoned_install(Path::new(&home), version, SystemTime::now())
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "local-bundle")
))]
pub(super) async fn finish_install(version: &str, runtime_sha256: &str) -> bool {
    let Some(home) = std::env::var_os("HOME").filter(|home| Path::new(home).is_absolute()) else {
        return false;
    };
    run(
        finish_command(Path::new(&home), version, runtime_sha256),
        Duration::from_secs(900),
    )
    .await
}

fn finish_command(home: &Path, version: &str, runtime_sha256: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            include_str!("../../../../script/install.sh"),
            "install.sh",
            "--cli-only",
            "--defer-rollback-cleanup",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", home)
        .env("YCODING_VERSION", version)
        .env("YCODING_EXPECTED_RUNTIME_SHA256", runtime_sha256)
        .current_dir("/");
    command
}

fn command(home: &Path, version: &str, cli_sha256: &str, runtime_sha256: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            include_str!("../../../../script/install.sh"),
            "install.sh",
            "--cli-only",
            "--defer-rollback-cleanup",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", home)
        .env("YCODING_VERSION", version)
        .env("YCODING_EXPECTED_CLI_SHA256", cli_sha256)
        .env("YCODING_EXPECTED_RUNTIME_SHA256", runtime_sha256)
        .current_dir("/");
    command
}

fn cleanup_command(home: &Path) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args([
            "-c",
            include_str!("../../../../script/install.sh"),
            "install.sh",
            "--cleanup-rollback",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("HOME", home)
        .current_dir("/");
    command
}

pub(super) async fn restart_service(home: &Path) -> bool {
    let cli = home.join(".ycoding/bin/ycoding");
    let status_cmd = || {
        let mut command = Command::new(&cli);
        command
            .args(["service", "status"])
            .env_clear()
            .env("PATH", FALLBACK_PATH)
            .env("HOME", home)
            .current_dir("/")
            .stdin(Stdio::null())
            .unwrap()
            .stdout(Stdio::piped())
            .unwrap()
            .stderr(Stdio::null())
            .unwrap();
        command
    };
    let running =
        match crate::runtime::timeout(Duration::from_secs(30), status_cmd().output()).await {
            Ok(Ok(output)) => {
                output.status.success()
                    && output
                        .stdout
                        .starts_with(b"Managed runtime already running")
            }
            _ => false,
        };
    if !running {
        return false;
    }
    let inherited_path = std::env::var("PATH").ok();
    let shell = crate::runtime::spawn_blocking(login_shell)
        .await
        .unwrap_or_else(|_| PathBuf::from("/bin/zsh"));
    let login_env = resolve_login_environment(&shell, Some(home), inherited_path.as_deref()).await;
    let mut command = Command::new(&cli);
    command
        .args(["service", "restart"])
        .env_clear()
        .envs(&login_env)
        .env("HOME", home)
        .env(
            "PATH",
            login_env
                .get("PATH")
                .map(String::as_str)
                .filter(|value| !value.is_empty())
                .unwrap_or(FALLBACK_PATH),
        )
        .current_dir("/");
    run(command, Duration::from_secs(120)).await
}

fn login_shell() -> PathBuf {
    let executable = |path: &PathBuf| {
        path.is_absolute()
            && path
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if let Some(shell) = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(executable)
    {
        return shell;
    }
    let mut record = std::mem::MaybeUninit::uninit();
    let mut result = std::ptr::null_mut();
    let mut buffer = [0; 16384];
    unsafe {
        if libc::getpwuid_r(
            libc::getuid(),
            record.as_mut_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut result,
        ) == 0
            && !result.is_null()
            && !(*result).pw_shell.is_null()
            && let Ok(shell) = CStr::from_ptr((*result).pw_shell).to_str()
            && executable(&PathBuf::from(shell))
        {
            return shell.into();
        }
    }
    if Path::new("/bin/zsh").is_file() {
        PathBuf::from("/bin/zsh")
    } else {
        PathBuf::from("/bin/sh")
    }
}

async fn resolve_login_environment(
    shell: &Path,
    home: Option<&Path>,
    inherited_path: Option<&str>,
) -> BTreeMap<String, String> {
    let make = |program: &Path| {
        let mut command = Command::new(program);
        if let Some(home) = home.filter(|path| path.is_dir()) {
            command.current_dir(home);
            command.env("HOME", home);
        }
        command
    };
    let mut env = shell_environment_with_args(make(shell), "-ilc", INTERACTIVE_ENV_TIMEOUT).await;
    if env.is_empty() {
        env = shell_environment_with_args(make(shell), "-lc", LOGIN_ENV_TIMEOUT).await;
    }
    if env.is_empty() && shell != Path::new("/bin/zsh") {
        let fallback = Path::new("/bin/zsh");
        let is_file = crate::runtime::spawn_blocking(move || fallback.is_file())
            .await
            .unwrap_or(false);
        if is_file {
            env = shell_environment_with_args(make(fallback), "-lc", LOGIN_ENV_TIMEOUT).await;
        }
    }
    let base_path = env
        .get("PATH")
        .filter(|value| !value.is_empty())
        .cloned()
        .or_else(|| {
            inherited_path
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| FALLBACK_PATH.to_owned());
    let home_owned = home.map(Path::to_path_buf);
    if let Ok(Some(path)) = crate::runtime::spawn_blocking(move || {
        let candidates = standard_tool_dirs(home_owned.as_deref());
        augment_path_with(Some(&base_path), &candidates)
    })
    .await
    {
        env.insert("PATH".into(), path);
    }
    env
}

fn standard_tool_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(home.join(".ycoding/bin"));
        dirs.push(home.join(".local/share/mise/shims"));
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".cargo/bin"));
    }
    for system in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ] {
        dirs.push(PathBuf::from(system));
    }
    dirs
}

fn augment_path_with(base: Option<&str>, candidates: &[PathBuf]) -> Option<String> {
    let mut entries: Vec<String> = base
        .unwrap_or_default()
        .split(':')
        .filter(|entry| !entry.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let mut seen: BTreeSet<String> = entries
        .iter()
        .map(|entry| entry.trim_end_matches('/').to_owned())
        .collect();
    let mut additions = Vec::new();
    for candidate in candidates {
        if !candidate.is_dir() {
            continue;
        }
        let Some(text) = candidate.to_str() else {
            continue;
        };
        let normalized = text.trim_end_matches('/').to_owned();
        if seen.insert(normalized) {
            additions.push(text.to_owned());
        }
    }
    if additions.is_empty() {
        return base
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
    }
    let insert_at = entries
        .iter()
        .position(|entry| {
            matches!(
                entry.trim_end_matches('/'),
                "/usr/bin" | "/bin" | "/usr/sbin" | "/sbin"
            )
        })
        .unwrap_or(entries.len());
    entries.splice(insert_at..insert_at, additions);
    Some(entries.join(":"))
}

async fn shell_environment_with_args(
    mut command: Command,
    flag: &str,
    timeout: Duration,
) -> BTreeMap<String, String> {
    let shell = command.get_program().to_owned();
    command
        .env("SHELL", shell)
        .env_remove("YCODING_PASSWORD")
        .env_remove("YCODING_SERVER_PASSWORD")
        .env_remove("YCODING_SERVICE_STARTUP_ERROR_FILE")
        .args([flag, SHELL_ENV_SCRIPT]);
    let Some(output) =
        bounded_marker_output(command, SHELL_ENV_LIMIT, timeout, ENV_END_MARKER).await
    else {
        return BTreeMap::new();
    };
    parse_marked_environment(&output)
}

fn parse_marked_environment(output: &[u8]) -> BTreeMap<String, String> {
    let Some(end) = output
        .windows(ENV_END_MARKER.len())
        .position(|window| window == ENV_END_MARKER)
    else {
        return BTreeMap::new();
    };
    let Some(start) = output[..end]
        .windows(ENV_START_MARKER.len())
        .rposition(|window| window == ENV_START_MARKER)
    else {
        return BTreeMap::new();
    };
    output[start + ENV_START_MARKER.len()..end]
        .split(|&b| b == 0)
        .filter_map(|entry| {
            let (key, value) = std::str::from_utf8(entry).ok()?.split_once('=')?;
            (!matches!(
                key,
                "" | "_"
                    | "SHLVL"
                    | "PWD"
                    | "OLDPWD"
                    | "YCODING_PASSWORD"
                    | "YCODING_SERVER_PASSWORD"
                    | "YCODING_SERVICE_STARTUP_ERROR_FILE"
            ))
            .then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}

async fn bounded_marker_output(
    mut command: Command,
    limit: usize,
    timeout: Duration,
    end_marker: &'static [u8],
) -> Option<Vec<u8>> {
    crate::runtime::timeout(
        timeout,
        compio::runtime::spawn(async move {
            let mut child = command
                .stdin(Stdio::null())
                .unwrap()
                .stdout(Stdio::piped())
                .unwrap()
                .stderr(Stdio::null())
                .unwrap()
                .spawn()
                .ok()?;
            let mut stdout = child.stdout.take()?;
            let mut output = Vec::new();
            let mut chunk = vec![0u8; 8192];
            let mut complete = false;
            while output.len() < limit {
                let remaining = limit - output.len();
                let take = chunk.len().min(remaining);
                chunk.truncate(take);
                let BufResult(read, returned) = stdout.read(chunk).await;
                chunk = returned;
                chunk.resize(8192, 0);
                match read {
                    Ok(0) => {
                        complete = true;
                        break;
                    }
                    Ok(n) => {
                        output.extend_from_slice(&chunk[..n]);
                        if output
                            .windows(end_marker.len())
                            .any(|window| window == end_marker)
                        {
                            complete = true;
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            drop(stdout);
            if !complete {
                let _ = child.kill();
            }
            let _ = child.wait().await;
            complete.then_some(output)
        }),
    )
    .await
    .ok()?
    .ok()?
}

struct InstallerGroup(libc::pid_t);

impl InstallerGroup {
    fn signal(&self, signal: libc::c_int) {
        if self.0 > 0 {
            unsafe {
                libc::killpg(self.0, signal);
            }
        }
    }
}

impl Drop for InstallerGroup {
    fn drop(&mut self) {
        self.signal(libc::SIGTERM);
    }
}

async fn run(mut command: Command, timeout: Duration) -> bool {
    let child = command
        .process_group(0)
        .stdin(Stdio::null())
        .unwrap()
        .stdout(Stdio::null())
        .unwrap()
        .stderr(Stdio::null())
        .unwrap()
        .spawn();
    let Ok(child) = child else {
        return false;
    };
    let mut group = InstallerGroup(child.id() as libc::pid_t);
    let mut wait = std::pin::pin!(child.wait());
    let status = match crate::runtime::timeout(timeout, &mut wait).await {
        Ok(status) => status,
        Err(_) => {
            group.signal(libc::SIGTERM);
            match crate::runtime::timeout(Duration::from_secs(15), &mut wait).await {
                Ok(status) => status,
                Err(_) => {
                    group.signal(libc::SIGKILL);
                    wait.await
                }
            }
        }
    };
    if status.is_ok() {
        group.0 = 0;
    }
    status.is_ok_and(|exit| exit.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn installer_is_embedded_and_receives_only_pinned_release_inputs() {
        let cli = "ab".repeat(32);
        let runtime = "cd".repeat(32);
        let command = command(Path::new("/fixture home"), "0.1.2", &cli, &runtime);
        assert_eq!(command.get_program(), "/bin/sh");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "-c",
                include_str!("../../../../script/install.sh"),
                "install.sh",
                "--cli-only",
                "--defer-rollback-cleanup",
            ]
        );
        let env = command
            .get_envs()
            .map(|(key, value)| (key.to_str().unwrap(), value.unwrap().to_str().unwrap()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            env,
            BTreeMap::from([
                ("HOME", "/fixture home"),
                ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"),
                ("YCODING_VERSION", "0.1.2"),
                ("YCODING_EXPECTED_CLI_SHA256", cli.as_str()),
                ("YCODING_EXPECTED_RUNTIME_SHA256", runtime.as_str()),
            ])
        );
    }

    #[test]
    fn a_half_install_is_repaired_only_for_this_version_once_abandoned_and_not_replaced_since() {
        let home =
            std::env::temp_dir().join(format!("ycoding-abandoned-install-{}", std::process::id()));
        let bin = home.join(".ycoding/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let now = SystemTime::now();
        let later = now + ABANDONED_AFTER + Duration::from_secs(1);
        let found = |at| abandoned_install(&home, "0.4.7", at);
        assert!(!found(later));
        std::fs::write(
            bin.join(".ycoding-native-receipt-backup.Ab12Cd"),
            "0.4.7 a\n",
        )
        .unwrap();
        assert!(!found(later));
        let staged = bin.join(".ycoding-native-receipt.Ab12Cd");
        std::fs::write(&staged, "0.4.6 a\n").unwrap();
        assert!(!found(later));
        std::fs::write(&staged, "0.4.7 a\n").unwrap();
        assert!(!found(now));
        assert!(found(later));
        let receipt = bin.join(".ycoding-native-release");
        std::fs::write(&receipt, "0.4.6 a\n").unwrap();
        let file = std::fs::File::options().write(true).open(&receipt).unwrap();
        file.set_modified(now - Duration::from_secs(3600)).unwrap();
        assert!(found(later));
        file.set_modified(now + Duration::from_secs(30)).unwrap();
        assert!(!found(later));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_failed_repair_names_the_command_that_finishes_it() {
        assert!(unfinished_message("0.4.7").contains(
            "curl -fsSL https://raw.githubusercontent.com/Althenia/ycoding/v0.4.7/script/install.sh | YCODING_VERSION=0.4.7 sh."
        ));
    }

    #[test]
    fn finishing_a_half_install_reruns_the_pinned_installer_for_the_running_version() {
        let runtime = "cd".repeat(32);
        let command = finish_command(Path::new("/fixture home"), "0.4.7", &runtime);
        assert_eq!(
            command.get_args().skip(2).collect::<Vec<_>>(),
            ["install.sh", "--cli-only", "--defer-rollback-cleanup"]
        );
        let env = command
            .get_envs()
            .map(|(key, value)| (key.to_str().unwrap(), value.unwrap().to_str().unwrap()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            env,
            BTreeMap::from([
                ("HOME", "/fixture home"),
                ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"),
                ("YCODING_VERSION", "0.4.7"),
                ("YCODING_EXPECTED_RUNTIME_SHA256", runtime.as_str()),
            ])
        );
    }

    #[test]
    fn rollback_cleanup_uses_embedded_installer_without_version_pins() {
        let command = cleanup_command(Path::new("/fixture home"));
        assert_eq!(command.get_program(), "/bin/sh");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "-c",
                include_str!("../../../../script/install.sh"),
                "install.sh",
                "--cleanup-rollback",
            ]
        );
        let env = command
            .get_envs()
            .map(|(key, value)| (key.to_str().unwrap(), value.unwrap().to_str().unwrap()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            env,
            BTreeMap::from([
                ("HOME", "/fixture home"),
                ("PATH", "/usr/bin:/bin:/usr/sbin:/sbin"),
            ])
        );
    }

    #[compio::test]
    async fn restarts_only_a_running_managed_service_through_the_installed_cli() {
        use std::os::unix::fs::PermissionsExt;
        for (status, restarted) in [
            (
                "echo 'Managed runtime already running at http://127.0.0.1:1 (PID 7)'",
                true,
            ),
            ("echo 'Managed runtime already stopped'", false),
            ("exit 1", false),
        ] {
            let home = std::env::temp_dir().join(format!(
                "ycoding-service-restart-{}-{restarted}-{}",
                std::process::id(),
                status.len()
            ));
            let bin = home.join(".ycoding/bin");
            std::fs::create_dir_all(&bin).unwrap();
            let log = home.join("log");
            let cli = bin.join("ycoding");
            std::fs::write(
                &cli,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n[ \"$HOME\" = '{}' ] || exit 9\ncase \"$*\" in\n  'service status') {status} ;;\n  'service restart') echo 'Managed runtime restarted (PID 8)' ;;\n  *) exit 3 ;;\nesac\n",
                    log.display(),
                    home.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(restart_service(&home).await, restarted, "{status}");
            let calls = std::fs::read_to_string(&log).unwrap();
            assert_eq!(
                calls,
                if restarted {
                    "service status\nservice restart\n"
                } else {
                    "service status\n"
                },
                "{status}"
            );
            std::fs::remove_dir_all(home).unwrap();
        }
        assert!(!restart_service(Path::new("/nonexistent ycoding home")).await);
    }

    #[compio::test]
    async fn restart_service_preserves_login_path() {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!(
            "ycoding-service-restart-path-{}",
            std::process::id()
        ));
        let bin = home.join(".ycoding/bin");
        let tool_dir = home.join(".cargo/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&tool_dir).unwrap();
        let path_log = home.join("path.log");
        let cli = bin.join("ycoding");
        std::fs::write(
            &cli,
            format!(
                "#!/bin/sh\ncase \"$*\" in\n  'service status') echo 'Managed runtime already running at http://127.0.0.1:1 (PID 7)' ;;\n  'service restart') printf '%s' \"$PATH\" > '{}' ;;\n  *) exit 3 ;;\nesac\n",
                path_log.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(restart_service(&home).await);
        let restarted_path = std::fs::read_to_string(&path_log).unwrap();
        assert_ne!(restarted_path, "/usr/bin:/bin:/usr/sbin:/sbin");
        assert!(
            std::env::split_paths(&restarted_path).any(|entry| entry == tool_dir),
            "expected {} in restarted PATH {restarted_path}",
            tool_dir.display()
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[compio::test]
    async fn resolve_login_environment_uses_shell_path_and_falls_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ycoding-login-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cargo_bin = dir.join(".cargo/bin");
        std::fs::create_dir_all(&cargo_bin).unwrap();
        let fake_shell = dir.join("fake-shell");
        std::fs::write(
            &fake_shell,
            "#!/bin/sh\n/usr/bin/printf '\\0__YCODING_ENV_START__\\0PATH=/opt/custom/bin:/usr/bin:/bin\\0LANG=en_US.UTF-8\\0__YCODING_ENV_END__\\0'\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_shell, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = resolve_login_environment(&fake_shell, Some(&dir), Some("/usr/bin:/bin")).await;
        let path = env.get("PATH").unwrap();
        assert!(path.starts_with("/opt/custom/bin:"), "{path}");
        assert!(
            std::env::split_paths(path).any(|entry| entry == cargo_bin),
            "expected {} in {path}",
            cargo_bin.display()
        );
        assert_eq!(env.get("LANG").map(String::as_str), Some("en_US.UTF-8"));

        let missing_shell = dir.join("missing-shell");
        let fallback = resolve_login_environment(
            &missing_shell,
            Some(&dir),
            Some("/inherited/bin:/usr/bin:/bin"),
        )
        .await;
        let fallback_path = fallback.get("PATH").unwrap();
        assert!(
            std::env::split_paths(fallback_path).any(|entry| entry == cargo_bin),
            "expected {} in {fallback_path}",
            cargo_bin.display()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[compio::test]
    async fn observes_exit_status_and_stops_timed_out_installer() {
        for (script, limit, success) in [
            ("exit 0", 5000, true),
            ("exit 1", 5000, false),
            ("exec /bin/sleep 30", 50, false),
        ] {
            let mut child = Command::new("/bin/sh");
            child.env_clear().args(["-c", script]);
            assert_eq!(run(child, Duration::from_millis(limit)).await, success);
        }
    }
}
