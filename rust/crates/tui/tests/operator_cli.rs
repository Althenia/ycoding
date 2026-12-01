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
