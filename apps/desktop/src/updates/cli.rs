use compio::process::Command;
use std::{path::Path, process::Stdio, time::Duration};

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
    let service = |action: &str| {
        let mut command = Command::new(&cli);
        command
            .args(["service", action])
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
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
        match crate::runtime::timeout(Duration::from_secs(30), service("status").output()).await {
            Ok(Ok(output)) => {
                output.status.success()
                    && output
                        .stdout
                        .starts_with(b"Managed runtime already running")
            }
            _ => false,
        };
    running && run(service("restart"), Duration::from_secs(120)).await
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
