use super::{
    MODEL, PASSWORD, call, field, kind, launcher, log, next, prompt, quoted, string, subscribe,
};
use std::{os::unix::fs::PermissionsExt, path::Path, process::Command, time::Duration};
use ycoding_client::{Client, Endpoint, Location, Scope};
use ycoding_core::ycoding_schema::parse_json;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an active paid Antigravity CLI subscription and sends one synthetic prompt"]
async fn native_antigravity_subscription_read_smoke() {
    tokio::time::timeout(Duration::from_secs(120), exercise())
        .await
        .unwrap();
}

async fn exercise() {
    let executable = std::env::var_os("YCODING_TEST_AGY_EXECUTABLE")
        .expect("set YCODING_TEST_AGY_EXECUTABLE to the official agy executable");
    let executable = Path::new(&executable);
    assert!(executable.is_absolute() && executable.is_file());
    let agy_home = std::env::home_dir().expect("the native Antigravity profile needs HOME");
    assert!(agy_home.is_absolute() && agy_home.is_dir());
    let shell_quote = |path: &Path| format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"));
    let fixture = launcher::Directory::new();
    let project = fixture.0.join("project");
    let bin = fixture.0.join("bin");
    for path in [&project, &bin, &fixture.0.join("tmp")] {
        std::fs::create_dir(path).unwrap();
    }
    let git = Command::new("git")
        .current_dir(&project)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .unwrap();
    assert!(
        git.status.code() == Some(128)
            && String::from_utf8_lossy(&git.stderr).contains("not a git repository"),
        "the synthetic Location must be outside a Git checkout"
    );
    let wrapper = bin.join("agy");
    std::fs::write(
        &wrapper,
        format!(
            r#"#!/bin/sh
[ "$1" = --settings ] || exit 1
case "$3" in
models) ;;
acp)
  [ "$4" = --sandbox ] && [ "$5" = --disable-telemetry ] &&
    [ "$6" = --include-default-customizations=false ] || exit 1
  case "$PWD" in "$TMPDIR"/ycoding-antigravity-*) ;; *) exit 1 ;; esac
  ;;
*) exit 1 ;;
esac
HOME={} exec {} "$@"
"#,
            shell_quote(&agy_home),
            shell_quote(executable),
        ),
    )
    .unwrap();
    std::fs::set_permissions(wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let result = "ANTIGRAVITY_NATIVE_READ_OK";
    let file = project.join("synthetic.txt");
    std::fs::write(&file, format!("{result}\n")).unwrap();
    let configuration = format!(
        r#"{{"efficiency":{{"title":"local","goal_synthesis":"local"}},"permissions":[{{"action":"*","resource":"*","effect":"deny"}},{{"action":"shell","resource":{},"effect":"allow"}},{{"action":"read","resource":"synthetic.txt","effect":"allow"}}]}}"#,
        quoted(&format!(
            "{} *",
            bin.join("agy").canonicalize().unwrap().display()
        )),
    );
    let mut command = fixture.command("0.1.0", "dev");
    command
        .current_dir(&project)
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                .unwrap(),
        )
        .env("YCODING_PASSWORD", PASSWORD)
        .env("YCODING_CONFIG_CONTENT", configuration);
    let mut runtime = launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
    let ready = parse_json(&runtime.ready()).unwrap();
    let url = launcher::string(&ready, "url");
    let client = Client::connect(Endpoint::explicit(&url, Some(PASSWORD.into())).unwrap())
        .await
        .unwrap();
    let location_scope = Scope::Location(Location {
        directory: project.canonicalize().unwrap().display().to_string(),
        workspace_id: None,
    });
    let created = call(
        &client,
        "session.create",
        location_scope,
        r#"{"payload":{"title":"Native Antigravity read smoke"}}"#,
    )
    .await;
    let session = launcher::string(field(&created, "data"), "id");
    call(
        &client,
        "session.switchModel",
        Scope::Session(session.clone()),
        &format!(r#"{{"params":{{"sessionID":"{session}"}},"payload":{{"model":{MODEL}}}}}"#),
    )
    .await;
    let mut events = subscribe(&client, &session).await;
    prompt(
        &client,
        &session,
        "msg_native_antigravity_read",
        "Use the YCoding read tool once with path synthetic.txt. Reply with the line in that file and nothing else. Do not access other files or run other tools.",
    )
    .await;
    next(&mut events, "session.execution.succeeded", None, false).await;
    let replay = log(&client, &session, None).await;
    let calls = replay
        .iter()
        .filter(|event| kind(event) == Some("session.tool.input.started"))
        .map(|event| field(event, "data"))
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 1);
    assert_eq!(string(field(calls[0], "name")), Some("read"));
    let call_id = field(calls[0], "callID");
    assert!(
        replay
            .iter()
            .any(|event| kind(event) == Some("session.tool.success")
                && field(field(event, "data"), "callID") == call_id)
    );
    assert!(
        replay
            .iter()
            .any(|event| kind(event) == Some("session.text.ended")
                && string(field(field(event, "data"), "text")).map(str::trim) == Some(result))
    );
    drop(events);
    client.shutdown().await.unwrap();
    drop(runtime.child.stdin.take());
    assert!(runtime.wait().success());
}
