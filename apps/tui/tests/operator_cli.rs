use std::process::Command;

fn cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn api_help_and_invalid_requests_do_not_start_the_tui() {
    let help = cli(&["api", "--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("<operation>"));

    for (args, expected) in [
        (
            vec!["api", "session.get", "--server", "http://127.0.0.1:0"],
            "Missing path parameter: sessionID",
        ),
        (
            vec![
                "--server",
                "http://127.0.0.1:0",
                "api",
                "session.snapshot",
                "--param",
                "sessionID=ses_fixture",
                "--param",
                "limit=one",
            ],
            "Invalid parameter: limit",
        ),
        (
            vec![
                "api",
                "session.autonomy.set",
                "--server",
                "http://127.0.0.1:0",
                "--param",
                "sessionID=ses_fixture",
                "--data",
                "{",
            ],
            "Invalid JSON request body",
        ),
    ] {
        let output = cli(&args);
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{stderr}");
    }
}

#[test]
fn help_lists_update_and_a_missing_starting_directory_is_named() {
    let help = cli(&["--help"]);
    assert!(help.status.success());
    assert!(
        String::from_utf8_lossy(&help.stdout)
            .contains("ycoding update [--version <version>] [--force]")
    );

    assert!(
        String::from_utf8_lossy(&help.stdout)
            .contains("ycoding remote <enroll|connect|disconnect|status|sessions> --help")
    );
    let remote = cli(&["remote", "--help"]);
    assert!(remote.status.success());
    let remote_usage = String::from_utf8_lossy(&remote.stdout);
    for expected in ["enroll", "connect", "disconnect", "status", "sessions"] {
        assert!(remote_usage.contains(expected), "{remote_usage}");
    }
    let enroll = cli(&["remote", "enroll", "--help"]);
    assert!(enroll.status.success());
    let enroll_usage = String::from_utf8_lossy(&enroll.stdout);
    for expected in [
        "<enrollmentID>",
        "--relay <origin>",
        "--name <name>",
        "--replace",
    ] {
        assert!(enroll_usage.contains(expected), "{enroll_usage}");
    }
    let code_argument = cli(&["remote", "enroll", "enr_x", "ABCD-EFGH-JKLM-NPQR-STUV"]);
    assert_eq!(code_argument.status.code(), Some(2));

    let update = cli(&["update", "--help"]);
    assert!(update.status.success());
    let usage = String::from_utf8_lossy(&update.stdout);
    for expected in [
        "Usage: ycoding update",
        "--version <version>",
        "-f, --force",
    ] {
        assert!(usage.contains(expected), "{usage}");
    }

    let service = cli(&["service", "--help"]);
    assert!(service.status.success());
    let service_usage = String::from_utf8_lossy(&service.stdout);
    for expected in [
        "Usage: ycoding service <start|stop|restart|status|compact>",
        "start",
        "stop",
        "restart",
        "status",
        "compact",
    ] {
        assert!(service_usage.contains(expected), "{service_usage}");
    }

    let directory = std::env::temp_dir().join(format!("ycoding-cli-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("notes.txt"), "file").unwrap();
    for (argument, expected) in [
        (
            "meeting",
            "\"meeting\" is not a ycoding command or an existing directory",
        ),
        ("notes.txt", "\"notes.txt\" is not a directory"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_ycoding-tui"))
            .arg(argument)
            .current_dir(&directory)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{stderr}");
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn config_commands_run_the_bundled_runtime_and_keep_its_exit_code() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("ycoding-config-cli-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let client = root.join("ycoding");
    std::fs::copy(env!("CARGO_BIN_EXE_ycoding-tui"), &client).unwrap();
    let runtime = root.join("ycoding-runtime");
    std::fs::write(&runtime, "#!/bin/sh\necho \"runtime $*\"\nexit 1\n").unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str]| Command::new(&client).args(args).output().unwrap();

    let check = run(&["config", "update", "--check"]);
    assert_eq!(check.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&check.stdout),
        "runtime config update --check\n"
    );
    let help = run(&["config", "--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("ycoding config <update|restore>"));
    let unknown = run(&["config", "reset"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(unknown.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&run(&["--help"]).stdout)
            .contains("ycoding config <update|restore>")
    );
    std::fs::remove_dir_all(root).unwrap();
}
