#![cfg(unix)]

#[path = "support/launcher.rs"]
mod launcher;
#[path = "fixtures/provider_claude/peer.rs"]
mod peer;

use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use ycoding_client::{Client, Endpoint, Location, Scope, Subscription, from_json, to_json};
use ycoding_core::exec::timeout;
use ycoding_core::ycoding_schema::{JsonValue, parse_json, stringify_json};

const PASSWORD: &str = "synthetic-claude-runtime";
const ANTHROPIC: &str = "claude-haiku-5-5";
const PROFILE: &str = "Claude fixture primary";
const SELECTION: &str = r#"{"providerID":"anthropic","id":"claude-haiku-5-5","profile":"Claude fixture primary","variant":"low"}"#;

const EMPTY_RESPONSE_NOTE: &str = r#"{"role":"user","text":"Your previous response was empty (no visible answer or tool call). Continue and respond to the user's latest request now, or call the needed tool."}"#;

#[compio::test]
async fn claude_acp_recovers_an_empty_response_on_a_fresh_provider_session() {
    let mut fixture = Fixture::start().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    fixture.scenario("empty_response");
    let session = fixture.create().await;
    fixture.select_initial(&session).await;
    let mut events = fixture.events(&session).await;
    fixture
        .prompt(&session, "msg_claude_empty", "Answer this request")
        .await;
    let outcome = collect(&mut events, "session.execution.succeeded").await;
    assert_eq!(
        outcome
            .iter()
            .filter(|event| event_type(event) == "session.step.started")
            .count(),
        2
    );
    assert!(
        outcome
            .iter()
            .any(|event| event_type(event) == "session.text.ended"
                && text(field(data(event), "text")) == "fixture answer")
    );
    let trace = fixture.trace();
    let prompts: Vec<_> = trace
        .iter()
        .filter(|row| method(row) == Some("session/prompt"))
        .collect();
    let [original, recovery] = prompts.as_slice() else {
        panic!("expected one original prompt and one recovery")
    };
    assert_eq!(current_request(prompt(original)), "Answer this request");
    let current = "]\n\nCurrent user request:";
    let (history, request) = prompt(original).split_once(current).unwrap();
    assert_eq!(
        prompt(recovery),
        format!("{history},{EMPTY_RESPONSE_NOTE}{current}{request}")
    );
    assert_ne!(connection(original), connection(recovery));
    fixture.finish().await;
}

#[compio::test]
async fn claude_acp_output_limit_recovers_once_without_repeating_tools() {
    let mut fixture = Fixture::start().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    let session = fixture.create().await;
    fixture.select_initial(&session).await;
    fixture.scenario("output_limit");
    let mut events = fixture.events(&session).await;
    fixture
        .prompt(&session, "msg_limit", "Finish this request")
        .await;
    let outcome = collect(&mut events, "session.execution.succeeded").await;
    let steps = outcome
        .iter()
        .filter(|event| {
            matches!(
                event_type(event),
                "session.step.failed" | "session.step.ended"
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(steps.len(), 2);
    assert_eq!(event_type(steps[0]), "session.step.failed");
    assert!(stringify_json(data(steps[0])).contains("output limit"));
    assert_eq!(text(field(data(steps[1]), "finish")), "stop");
    assert!(
        !outcome
            .iter()
            .any(|event| event_type(event) == "session.tool.input.started")
    );
    let trace = fixture.trace();
    let prompts = trace
        .iter()
        .filter(|row| method(row) == Some("session/prompt"))
        .collect::<Vec<_>>();
    assert_eq!(prompts.len(), 2);
    assert_ne!(connection(prompts[0]), connection(prompts[1]));
    fixture.finish().await;
}

#[compio::test]
async fn claude_acp_keeps_adapter_slash_commands_in_model_text() {
    let mut fixture = Fixture::start().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    let session = fixture.create().await;
    fixture.select_initial(&session).await;
    let mut events = fixture.events(&session).await;
    let literal = "  /plugins list\n";
    fixture.prompt(&session, "msg_claude_slash", literal).await;
    let outcome = collect(&mut events, "session.execution.succeeded").await;
    assert_answer(&outcome, "fixture answer", "stop", false);
    let trace = fixture.trace();
    let submitted: Vec<_> = trace
        .iter()
        .filter(|row| method(row) == Some("session/prompt"))
        .collect();
    let [submitted] = submitted.as_slice() else {
        panic!("expected one model prompt")
    };
    assert!(prompt(submitted).ends_with(&format!("Current user request:\n{literal}")));
    fixture.finish().await;
}

#[compio::test]
async fn claude_acp_preserves_current_text_through_followups_and_reopen() {
    let mut fixture = Fixture::start().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    fixture
        .enroll("Claude fixture secondary", "fixture-secondary")
        .await;
    let models = fixture
        .call(
            "model.list",
            Scope::Location(fixture.location.clone()),
            r#"{"query":{}}"#,
        )
        .await;
    let anthropic: Vec<_> = array(data(&models))
        .iter()
        .filter(|model| text(field(model, "providerID")) == "anthropic")
        .collect();
    let [haiku] = anthropic.as_slice() else {
        panic!("the picker should list Haiku once for both profiles")
    };
    assert_eq!(text(field(haiku, "id")), ANTHROPIC);
    assert_eq!(
        text(field(haiku, "package")),
        "@ycoding-ai/ai/providers/claude-agent"
    );
    let profiles = array(field(haiku, "profiles"));
    assert_eq!(profiles.len(), 2);
    for name in [PROFILE, "Claude fixture secondary"] {
        let selected = profiles
            .iter()
            .find(|profile| text(field(profile, "name")) == name)
            .unwrap();
        assert!(
            array(field(selected, "variants"))
                .iter()
                .any(|variant| text(variant) == "low")
        );
    }
    let session = fixture.create().await;
    fixture.select_initial(&session).await;
    let startup = fixture.trace();
    assert!(
        startup
            .iter()
            .all(|row| method(row) != Some("session/prompt"))
    );
    assert_setup(&startup);

    let mut events = fixture.events(&session).await;
    fixture.prompt(&session, "msg_claude_first", ".").await;
    let first = collect(&mut events, "session.execution.succeeded").await;
    assert_answer(&first, "first answer", "stop", true);
    let resumed = "  second request\nline Ω  ";
    fixture.prompt(&session, "msg_claude_second", resumed).await;
    let second = collect(&mut events, "session.execution.succeeded").await;
    assert_answer(&second, "follow-up answer", "stop", false);

    fixture
        .prompt(&session, "msg_claude_cancel", "cancel this turn")
        .await;
    let partial = collect(&mut events, "session.text.delta").await;
    assert_eq!(
        text(field(data(partial.last().unwrap()), "delta")),
        "pending"
    );
    fixture
        .call(
            "session.interrupt",
            Scope::Session(session.clone()),
            &session_request(&session),
        )
        .await;
    collect(&mut events, "session.execution.interrupted").await;

    let first_steer = "new request after interruption";
    let second_steer = "second steer in the same batch";
    fixture
        .call(
            "session.prompt",
            Scope::Session(session.clone()),
            &format!(r#"{{"params":{{"sessionID":{}}},"payload":{{"id":"msg_claude_fresh","text":{},"delivery":"steer","resume":false}}}}"#, quoted(&session), quoted(first_steer)),
        )
        .await;
    fixture
        .prompt(&session, "msg_claude_steer", second_steer)
        .await;
    let fresh = collect(&mut events, "session.execution.succeeded").await;
    assert_answer(&fresh, "reopened answer", "stop", false);

    let trace = fixture.trace();
    let prompts: Vec<_> = trace
        .iter()
        .filter(|row| method(row) == Some("session/prompt"))
        .collect();
    assert_eq!(prompts.len(), 4);
    assert_eq!(current_request(prompt(prompts[0])), ".");
    assert_eq!(current_request(prompt(prompts[1])), resumed);
    assert_eq!(current_request(prompt(prompts[2])), "cancel this turn");
    assert_eq!(connection(prompts[0]), connection(prompts[1]));
    assert_eq!(connection(prompts[1]), connection(prompts[2]));
    assert_ne!(connection(prompts[2]), connection(prompts[3]));
    let (history, actual) = prompt(prompts[3])
        .split_once("\n\nCurrent user request:\n")
        .unwrap();
    assert_eq!(actual, format!("{first_steer}\n\n{second_steer}"));
    let history = parse_json(history.split_once('\n').unwrap().1).unwrap();
    let history = array(&history);
    for (role, expected) in [
        ("user", "."),
        ("assistant", "first answer"),
        ("user", resumed),
        ("assistant", "follow-up answer"),
        ("user", "cancel this turn"),
    ] {
        assert_eq!(
            history
                .iter()
                .filter(|entry| text(field(entry, "role")) == role
                    && text(field(entry, "text")) == expected)
                .count(),
            1
        );
    }
    assert!(
        !history
            .iter()
            .any(|entry| [first_steer, second_steer].contains(&text(field(entry, "text"))))
    );
    assert!(
        prompts
            .iter()
            .all(|row| text(field(row, "profile")) == "fixture-primary")
    );
    assert!(
        prompts
            .iter()
            .all(|row| text(field(row, "budget")) == "1234")
    );
    for connection in [connection(prompts[0]), connection(prompts[3])] {
        let opened = trace
            .iter()
            .find(|row| {
                field(row, "connection") == connection && method(row) == Some("session/new")
            })
            .unwrap();
        let params = field(field(opened, "wire"), "params");
        assert!(optional(params, "systemPrompt").is_none());
        let system = field(field(params, "_meta"), "systemPrompt");
        assert_eq!(text(field(system, "type")), "preset");
        assert_eq!(text(field(system, "preset")), "claude_code");
        assert_eq!(field(system, "snapshot"), &JsonValue::Bool(false));
        let prompt_text = text(field(system, "append"));
        assert!(
            prompt_text
                .contains("You are a downstream inference provider operating within YCoding.")
        );
        assert!(prompt_text.contains("CLAUDE_SYNTHETIC_SYSTEM"));
    }
    let old = trace
        .iter()
        .filter(|row| connection(row) == connection(prompts[2]))
        .collect::<Vec<_>>();
    let cancel = old
        .iter()
        .position(|row| method(row) == Some("session/cancel"))
        .unwrap();
    let close = old
        .iter()
        .position(|row| method(row) == Some("session/close"))
        .unwrap();
    assert!(cancel < close);
    assert_eq!(
        field(field(field(old[cancel], "wire"), "params"), "sessionId"),
        connection(prompts[2])
    );
    assert_eq!(
        field(field(field(old[close], "wire"), "params"), "sessionId"),
        connection(prompts[2])
    );
    fixture.finish().await;
}

#[compio::test]
async fn claude_acp_accounts_final_usage_without_counting_placeholders_or_thinking_twice() {
    let mut fixture = Fixture::start().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    for (scenario, output, thinking) in [
        ("thinking_usage", "2", "2"),
        ("zero_thinking_usage", "4", "0"),
        ("result_usage", "11", "0"),
        ("placeholder_usage", "0", "0"),
    ] {
        let session = fixture.create().await;
        let mut events = fixture.events(&session).await;
        fixture.select_initial(&session).await;
        fixture.scenario(scenario);
        fixture
            .prompt(&session, &format!("msg_claude_{scenario}"), ".")
            .await;
        let outcome = collect(&mut events, "session.execution.succeeded").await;
        let [step] = outcome
            .iter()
            .filter(|event| event_type(event) == "session.step.ended")
            .collect::<Vec<_>>()
            .try_into()
            .expect("one step settlement");
        let tokens = field(data(step), "tokens");
        assert_eq!(field(tokens, "input"), &json("7"));
        assert_eq!(field(tokens, "cache"), &json(r#"{"read":3,"write":2}"#));
        assert_eq!(field(tokens, "output"), &json(output), "{scenario}");
        assert_eq!(field(tokens, "reasoning"), &json(thinking), "{scenario}");
    }
    fixture.finish().await;
}

#[compio::test]
async fn claude_acp_requires_verified_subscription_and_exact_option_receipts() {
    let mut fixture = Fixture::start().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    let session = fixture.create().await;
    fixture.select_initial(&session).await;
    let requested = SELECTION.replace("\"low\"", "\"high\"");
    for (scenario, started) in [
        ("cli_wrong_directory", false),
        ("cli_api_key", false),
        ("cli_too_old", false),
        ("adapter_too_old", true),
        ("missing_override", true),
        ("wrong_adapter", true),
        ("adapter_api_key", true),
        ("adapter_unknown_auth", true),
        ("adapter_auth_required", true),
        ("different_mode", true),
        ("different_model", true),
        ("different_effort", true),
        ("different_title", true),
    ] {
        fixture.scenario(scenario);
        let error = fixture.select(&session, &requested).await.unwrap_err();
        let ycoding_client::Error::Server { payload, .. } = error else {
            panic!("expected typed switch failure: {scenario}")
        };
        let error = to_json(payload).unwrap();
        assert_eq!(text(field(&error, "kind")), "claude-cli", "{scenario}");
        if scenario == "adapter_auth_required" {
            assert_eq!(
                text(field(&error, "message")),
                "The selected Claude Code profile is not signed in"
            );
        }
        let actual = fixture
            .call(
                "session.get",
                Scope::Session(session.clone()),
                &session_request(&session),
            )
            .await;
        let model = field(data(&actual), "model");
        for (name, expected) in [
            ("id", ANTHROPIC),
            ("providerID", "anthropic"),
            ("profile", PROFILE),
            ("variant", "low"),
        ] {
            assert_eq!(text(field(model, name)), expected, "{scenario}");
        }
        let trace = fixture.trace();
        let attempts = trace
            .iter()
            .filter(|row| text(field(row, "scenario")) == scenario)
            .collect::<Vec<_>>();
        assert_eq!(
            attempts.iter().any(|row| method(row) == Some("initialize")),
            started,
            "{scenario}"
        );
        assert!(
            attempts
                .iter()
                .all(|row| method(row) != Some("session/prompt")),
            "{scenario}"
        );
        if scenario == "adapter_api_key" || scenario == "adapter_unknown_auth" {
            assert!(
                attempts
                    .iter()
                    .all(|row| method(row) != Some("session/set_config_option")),
                "{scenario}"
            );
        }
    }
    fixture.finish().await;
}

#[compio::test]
async fn claude_acp_failed_turns_do_not_replay_or_publish_success() {
    let mut fixture = Fixture::start().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    for (scenario, diagnostic) in [
        (
            "invalid_request",
            "HTTP status: 400; upstream type: invalid_request_error; rejected field: system",
        ),
        ("different_stream_model", "changed the selected model"),
        (
            "different_stream_identity",
            "did not use the selected subscription",
        ),
        (
            "different_stream_version",
            "changed the selected model or executable",
        ),
        ("different_stream_mode", "changed its tool permission mode"),
        (
            "unexpected_native_tool",
            "enabled tools outside the YCoding registry",
        ),
        (
            "foreign_stream_session",
            "Claude Agent ACP could not open a verified Claude Code session",
        ),
        ("lost_subscription", "subscription"),
        ("rpc_failure", "did not settle the submitted prompt"),
        (
            "rpc_auth_required",
            "The selected Claude Code profile is not signed in",
        ),
        (
            "missing_raw_result",
            "did not return a consistent response stream",
        ),
        (
            "inconsistent_stops",
            "did not return a consistent response stream",
        ),
        (
            "cancelled_after_max_tokens",
            "did not return a consistent response stream",
        ),
    ] {
        let session = fixture.create().await;
        fixture.select_initial(&session).await;
        fixture.scenario(scenario);
        let mut events = fixture.events(&session).await;
        fixture
            .prompt(&session, &format!("msg_claude_{scenario}"), ".")
            .await;
        let failed = collect(&mut events, "session.execution.failed").await;
        let error = field(data(failed.last().unwrap()), "error");
        assert_eq!(
            text(field(error, "type")),
            match scenario {
                "invalid_request" => "provider.invalid-request",
                "rpc_auth_required" => "provider.auth",
                _ => "provider.invalid-output",
            },
            "{scenario}"
        );
        let message = text(field(error, "message"));
        assert!(message.contains(diagnostic), "{scenario}: {message}");
        assert!(
            !message.contains("fixture-private"),
            "{scenario}: {message}"
        );
        for forbidden in [
            "session.step.rerouted",
            "session.tool.input.started",
            "session.execution.succeeded",
        ] {
            assert!(
                failed.iter().all(|event| event_type(event) != forbidden),
                "{scenario}: {forbidden}"
            );
        }
        assert_eq!(
            failed
                .iter()
                .filter(|event| event_type(event) == "session.step.started")
                .count(),
            1,
            "{scenario}"
        );
        let trace = fixture.trace();
        let prompts = trace
            .iter()
            .filter(|row| {
                method(row) == Some("session/prompt") && text(field(row, "scenario")) == scenario
            })
            .collect::<Vec<_>>();
        assert_eq!(prompts.len(), 1, "{scenario}");
        assert_eq!(current_request(prompt(prompts[0])), ".");
        assert!(
            trace.iter().any(|row| method(row) == Some("session/close")
                && connection(row) == connection(prompts[0])),
            "{scenario}"
        );
        fixture.scenario("normal");
    }
    fixture.finish().await;
}

struct Fixture {
    runtime: launcher::Runtime,
    drain: Option<std::thread::JoinHandle<std::io::Result<u64>>>,
    directory: launcher::Directory,
    client: Client,
    location: Location,
}

impl Fixture {
    async fn start() -> Self {
        let directory = launcher::Directory::new();
        let project = directory.0.join("project");
        let config = directory.0.join("config/ycoding");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(directory.0.join("tmp")).unwrap();
        fs::write(config.join("AGENTS.md"), "CLAUDE_SYNTHETIC_SYSTEM\n").unwrap();
        let executable = std::env::current_exe().unwrap();
        let trace = directory.0.join("tmp");
        let adapter = directory.0.join("claude-agent-acp");
        let cli = directory.0.join("claude");
        script(
            &adapter,
            &format!(
                "#!/bin/sh\nexec '{}' --ignored --exact peer::acp_peer --nocapture 3>&1 >/dev/null\n",
                executable.display(),
            ),
        );
        script(
            &cli,
            &format!(
                r#"#!/bin/sh
[ "$PWD" = "$CLAUDE_CONFIG_DIR" ] || exit 21
[ -z "$ANTHROPIC_API_KEY" ] || exit 22
export CLAUDE_FIXTURE_DIR='{}'
if [ "$1" = --version ]; then
  if [ "$(/bin/cat "$CLAUDE_FIXTURE_DIR/claude-scenario" 2>/dev/null)" = cli_too_old ]; then
    printf '2.1.327 (Claude Code)\n'
  else
    printf '2.1.328 (Claude Code)\n'
  fi
  exit 0
fi
[ "$1" = --setting-sources ] && [ -z "$2" ] && [ "$3" = auth ] || exit 23
case "$4" in status|login) export CLAUDE_FIXTURE_CLI="$4" ;; *) exit 24 ;; esac
exec '{}' --ignored --exact peer::cli_peer --nocapture 3>&1 >/dev/null
"#,
                trace.display(),
                executable.display()
            ),
        );
        let catalog = directory.0.join("models.json");
        fs::write(&catalog, r#"{"anthropic":{"id":"anthropic","name":"Anthropic","env":["ANTHROPIC_API_KEY"],"npm":"@ai-sdk/anthropic","models":{"claude-haiku-5-5":{"id":"claude-haiku-5-5","name":"Claude Haiku 5.5","release_date":"2026-01-01","attachment":false,"reasoning":true,"tool_call":true,"modalities":{"input":["text"],"output":["text"]},"limit":{"context":200000,"output":8192}}}}}"#).unwrap();
        let mut command = directory.command("0.1.0", "dev");
        command.current_dir(&project)
            .env("PATH", "/usr/bin:/bin")
            .env("YCODING_CLAUDE_EXECUTABLE", &cli)
            .env("YCODING_CLAUDE_AGENT_ACP", &adapter)
            .env("YCODING_MODELS_PATH", &catalog)
            .env("YCODING_PASSWORD", PASSWORD)
            .env("YCODING_CONFIG_CONTENT", r#"{"providers":{"anthropic":{"route":"acp"}},"capabilities":{"tools":{"enabled":false},"mcp":{"enabled":false},"plugins":{"enabled":false},"skills":{"enabled":false},"builtin_instructions":{"enabled":false},"home_roots":false},"efficiency":{"title":"off","goal_synthesis":"local"},"agents":{"god":{"request":{"body":{"max_tokens":1234}}}},"permissions":[{"action":"shell","resource":"*","effect":"allow"}]}"#);
        let mut runtime = launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
        let mut stderr = runtime.child.stderr.take().unwrap();
        let drain = std::thread::spawn(move || std::io::copy(&mut stderr, &mut std::io::sink()));
        let url = launcher::string(&json(&runtime.ready()), "url");
        let client = Client::connect(Endpoint::explicit(&url, Some(PASSWORD.into())).unwrap())
            .await
            .unwrap();
        let location = Location {
            directory: project.display().to_string(),
            workspace_id: None,
        };
        Self {
            runtime,
            drain: Some(drain),
            directory,
            client,
            location,
        }
    }

    async fn call(&self, op: &str, scope: Scope, request: &str) -> JsonValue {
        let response = timeout(
            Duration::from_secs(35),
            self.client.call(op, scope, from_json(json(request))),
        )
        .await
        .unwrap_or_else(|_| panic!("{op} timed out"))
        .unwrap_or_else(|error| panic!("{op}: {error:?}"));
        to_json(response).unwrap()
    }

    async fn create(&self) -> String {
        let created = self
            .call(
                "session.create",
                Scope::Location(self.location.clone()),
                r#"{"payload":{"title":"Synthetic Claude boundary","agent":"god"}}"#,
            )
            .await;
        text(field(data(&created), "id")).to_owned()
    }

    async fn select_initial(&self, session: &str) {
        if let Err(error) = self.select(session, SELECTION).await {
            if let ycoding_client::Error::Server { payload, .. } = error {
                panic!(
                    "initial model switch: {}",
                    stringify_json(&to_json(payload).unwrap())
                );
            }
            panic!("initial model switch: {error:?}");
        }
    }

    async fn enroll(&self, profile: &str, code: &str) {
        let scope = Scope::Location(self.location.clone());
        let mut notifications = self
            .client
            .subscribe(
                "event.subscribe",
                Scope::Global,
                from_json(json(r#"{"scope":{"global":{}}}"#)),
            )
            .await
            .unwrap();
        let started = self.call("integration.oauth.connect", scope.clone(), &format!(r#"{{"params":{{"integrationID":"anthropic"}},"query":{{}},"payload":{{"methodID":"claude-code","inputs":{{}},"label":{}}}}}"#, quoted(profile))).await;
        let id = text(field(data(&started), "attemptID"));
        self.call("integration.oauth.complete", scope.clone(), &format!(r#"{{"params":{{"integrationID":"anthropic","attemptID":{}}},"query":{{}},"payload":{{"code":{}}}}}"#, quoted(id), quoted(code))).await;
        timeout(Duration::from_secs(20), async {
            loop {
                let event = to_json(notifications.next().await.unwrap().unwrap()).unwrap();
                if optional(&event, "type").map(text) == Some("integration.connection.updated") {
                    assert_eq!(text(field(data(&event), "integrationID")), "anthropic");
                    break;
                }
            }
        })
        .await
        .expect("synthetic Claude enrollment did not settle");
        let completed = self
            .call(
                "integration.oauth.status",
                scope,
                &format!(
                    r#"{{"params":{{"integrationID":"anthropic","attemptID":{}}},"query":{{}}}}"#,
                    quoted(id)
                ),
            )
            .await;
        assert_eq!(text(field(data(&completed), "status")), "complete");
        self.call(
            "provider.refresh",
            Scope::Location(self.location.clone()),
            r#"{"query":{}}"#,
        )
        .await;
    }

    async fn select(&self, session: &str, model: &str) -> Result<(), ycoding_client::Error> {
        let value = format!(
            r#"{{"params":{{"sessionID":{}}},"payload":{{"model":{model}}}}}"#,
            quoted(session)
        );
        timeout(
            Duration::from_secs(35),
            self.client.call(
                "session.switchModel",
                Scope::Session(session.into()),
                from_json(json(&value)),
            ),
        )
        .await
        .expect("switch timed out")
        .map(|_| ())
    }

    async fn events(&self, session: &str) -> Subscription {
        self.client
            .subscribe(
                "event.subscribe",
                Scope::Global,
                from_json(json(&format!(
                    r#"{{"scope":{{"session":{}}}}}"#,
                    quoted(session)
                ))),
            )
            .await
            .unwrap()
    }

    async fn prompt(&self, session: &str, id: &str, text: &str) {
        self.call("session.prompt", Scope::Session(session.into()), &format!(r#"{{"params":{{"sessionID":{}}},"payload":{{"id":{id},"text":{text},"delivery":"steer","resume":true}}}}"#, quoted(session), id=quoted(id), text=quoted(text))).await;
    }

    fn scenario(&self, scenario: &str) {
        fs::write(self.directory.0.join("tmp/claude-scenario"), scenario).unwrap();
    }

    fn trace(&self) -> Vec<JsonValue> {
        fs::read_to_string(self.directory.0.join("tmp/claude-trace.jsonl"))
            .unwrap()
            .lines()
            .map(json)
            .collect()
    }

    async fn finish(&mut self) {
        self.client.shutdown().await.unwrap();
        drop(self.runtime.child.stdin.take());
        assert!(self.runtime.wait().success());
        self.drain.take().unwrap().join().unwrap().unwrap();
        if let Ok(error) = fs::read_to_string(self.directory.0.join("tmp/claude-fixture-failure")) {
            panic!("synthetic ACP peer: {error}");
        }
    }
}

fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn assert_setup(trace: &[JsonValue]) {
    let new = trace
        .iter()
        .filter(|row| method(row) == Some("session/new"))
        .collect::<Vec<_>>();
    assert!(new.iter().any(|row| {
        let params = field(field(row, "wire"), "params");
        let options = field(field(field(params, "_meta"), "claudeCode"), "options");
        optional(options, "model").is_none()
    }));
    let selected = new
        .iter()
        .filter(|row| {
            let params = field(field(row, "wire"), "params");
            let options = field(field(field(params, "_meta"), "claudeCode"), "options");
            optional(options, "model").is_some()
        })
        .collect::<Vec<_>>();
    assert_eq!(selected.len(), 1);
    let row = selected[0];
    assert_eq!(text(field(row, "profile")), "fixture-primary");
    let params = field(field(row, "wire"), "params");
    assert_eq!(field(params, "mcpServers"), &json("[]"));
    assert!(optional(params, "systemPrompt").is_none());
    let records = trace
        .iter()
        .filter(|candidate| connection(candidate) == connection(row))
        .collect::<Vec<_>>();
    let stages = records
        .iter()
        .map(|row| method(row).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        stages,
        [
            "initialize",
            "session/new",
            "auth/status",
            "session/set_config_option",
            "session/set_config_option",
            "session/set_config_option",
            "session/set_title",
            "session/close"
        ]
    );
    for (row, id, value) in [
        (records[3], "mode", "default"),
        (records[4], "model", ANTHROPIC),
        (records[5], "effort", "low"),
    ] {
        let params = field(field(row, "wire"), "params");
        assert_eq!(text(field(params, "configId")), id);
        assert_eq!(text(field(params, "value")), value);
    }
    let opts = field(field(field(params, "_meta"), "claudeCode"), "options");
    for (key, expected) in [
        ("tools", "[]"),
        ("skills", "[]"),
        ("settingSources", "[]"),
        ("disallowedTools", "[\"*\"]"),
        ("persistSession", "false"),
        ("strictMcpConfig", "true"),
        ("promptSuggestions", "false"),
        ("allowDangerouslySkipPermissions", "false"),
        ("thinking", r#"{"type":"adaptive","display":"summarized"}"#),
    ] {
        assert_eq!(field(opts, key), &json(expected));
    }
    let settings = field(opts, "settings");
    assert_eq!(field(settings, "disableAllHooks"), &JsonValue::Bool(true));
    assert!(optional(settings, "availableModels").is_none());
    assert!(optional(settings, "fallbackModel").is_none());
}

fn assert_answer(events: &[JsonValue], expected: &str, finish: &str, usage: bool) {
    let of_kind = |kind| events.iter().filter(move |event| event_type(event) == kind);
    let outputs = of_kind("session.text.ended")
        .map(|event| text(field(data(event), "text")))
        .collect::<Vec<_>>();
    assert_eq!(outputs, [expected]);
    let reasoning = of_kind("session.reasoning.ended")
        .map(|event| text(field(data(event), "text")))
        .collect::<Vec<_>>();
    if usage {
        assert_eq!(reasoning, ["synthetic reasoning"]);
    } else {
        assert!(reasoning.is_empty());
    }
    let steps = of_kind("session.step.ended").map(data).collect::<Vec<_>>();
    assert_eq!(steps.len(), 1);
    assert_eq!(text(field(steps[0], "finish")), finish);
    let tokens = field(steps[0], "tokens");
    if usage {
        assert_eq!(field(tokens, "input"), &json("7"));
        assert_eq!(field(tokens, "output"), &json("4"));
        assert_eq!(field(tokens, "cache"), &json(r#"{"read":3,"write":2}"#));
    } else {
        assert_eq!(field(tokens, "input"), &json("0"));
        assert_eq!(field(tokens, "output"), &json("0"));
    }
    assert_eq!(of_kind("session.tool.input.started").count(), 0);
}

async fn collect(events: &mut Subscription, expected: &str) -> Vec<JsonValue> {
    timeout(Duration::from_secs(30), async {
        let mut batch = Vec::new();
        loop {
            let event = to_json(events.next().await.unwrap().unwrap()).unwrap();
            let kind = event_type(&event);
            let found = kind == expected;
            if !found
                && matches!(
                    kind,
                    "session.execution.failed"
                        | "session.execution.succeeded"
                        | "session.execution.interrupted"
                )
            {
                panic!("expected {expected}, received {}", stringify_json(&event));
            }
            batch.push(event);
            if found {
                return batch;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("waiting for {expected}"))
}

fn session_request(id: &str) -> String {
    format!(r#"{{"params":{{"sessionID":{}}}}}"#, quoted(id))
}

fn connection(row: &JsonValue) -> &JsonValue {
    field(row, "connection")
}
fn method(row: &JsonValue) -> Option<&str> {
    optional(field(row, "wire"), "method").map(text)
}
fn data(value: &JsonValue) -> &JsonValue {
    field(value, "data")
}
fn event_type(event: &JsonValue) -> &str {
    text(field(event, "type"))
}

fn current_request(wire: &str) -> &str {
    wire.rsplit_once("\n\nCurrent user request:\n")
        .map_or(wire, |(_, current)| current)
}

fn prompt(row: &JsonValue) -> &str {
    let params = field(field(row, "wire"), "params");
    assert_eq!(field(params, "sessionId"), connection(row));
    let [part] = array(field(params, "prompt")) else {
        panic!("expected one text content block")
    };
    assert_eq!(text(field(part, "type")), "text");
    text(field(part, "text"))
}

fn json(value: &str) -> JsonValue {
    parse_json(value).unwrap()
}
fn quoted(value: &str) -> String {
    stringify_json(&JsonValue::String(value.into()))
}
fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    optional(value, key).unwrap_or_else(|| panic!("missing {key}"))
}
fn optional<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    let JsonValue::Object(fields) = value else {
        return None;
    };
    fields.get(&key.into())
}
fn text(value: &JsonValue) -> &str {
    let JsonValue::String(value) = value else {
        panic!("expected string")
    };
    value.as_str().unwrap()
}
fn array(value: &JsonValue) -> &[JsonValue] {
    let JsonValue::Array(values) = value else {
        panic!("expected array")
    };
    values
}
