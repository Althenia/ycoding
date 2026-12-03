#![cfg(unix)]

#[path = "support/launcher.rs"]
mod launcher;
#[path = "fixtures/provider_claude/peer.rs"]
mod peer;

use std::{fs, os::unix::fs::PermissionsExt, path::Path, time::Duration};
use tokio::time::timeout;
use ycoding_client::{Client, Endpoint, Location, Scope, Subscription, from_json, to_json};
use ycoding_core::ycoding_schema::{JsonValue, parse_json, stringify_json};

const PASSWORD: &str = "synthetic-claude-runtime";
const ANTHROPIC: &str = "claude-haiku-5-5";
const PROFILE: &str = "Claude fixture primary";
const SELECTION: &str = r#"{"providerID":"anthropic","id":"claude-haiku-5-5","profile":"Claude fixture primary","variant":"low"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_bridge_discovers_model_and_streams_text_and_usage() {
    let mut fixture = Fixture::native().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    let models = fixture
        .call(
            "model.list",
            Scope::Location(fixture.location.clone()),
            r#"{"query":{}}"#,
        )
        .await;
    assert!(
        array(data(&models))
            .iter()
            .any(|model| text(field(model, "providerID")) == "anthropic"
                && text(field(model, "id")) == ANTHROPIC)
    );
    let session = fixture.create().await;
    fixture.select_initial(&session).await;
    let mut events = fixture.events(&session).await;
    fixture.prompt(&session, "msg_bridge_stream", ".").await;
    let outcome = collect(&mut events, "session.execution.succeeded").await;
    assert_answer(&outcome, "first answer", "stop", true);
    let deltas = outcome
        .iter()
        .filter(|event| event_type(event) == "session.text.delta")
        .map(|event| text(field(data(event), "delta")))
        .collect::<Vec<_>>();
    assert_eq!(deltas, ["first ", "answer"]);
    let trace = fixture.trace();
    let prompts = trace
        .iter()
        .filter(|row| optional(field(row, "wire"), "type").map(text) == Some("prompt"))
        .collect::<Vec<_>>();
    assert_eq!(prompts.len(), 1);
    assert_eq!(text(field(field(prompts[0], "wire"), "text")), ".");
    let open = trace
        .iter()
        .find(|row| {
            connection(row) == connection(prompts[0])
                && optional(field(row, "wire"), "type").map(text) == Some("open")
        })
        .unwrap();
    let wire = field(open, "wire");
    assert_eq!(text(field(wire, "model")), ANTHROPIC);
    assert_eq!(text(field(wire, "effort")), "low");
    assert_eq!(text(field(wire, "outputTokens")), "1234");
    assert!(text(field(wire, "system")).contains("CLAUDE_SYNTHETIC_SYSTEM"));
    assert_eq!(field(wire, "tools"), &json("[]"));
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_bridge_rejects_unmatched_tool_callback_without_fallback() {
    let mut fixture = Fixture::native().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    let session = fixture.create().await;
    fixture.select_initial(&session).await;
    fixture.scenario("unmatched_tool");
    let mut events = fixture.events(&session).await;
    fixture.prompt(&session, "msg_bridge_unmatched", ".").await;
    let outcome = collect(&mut events, "session.execution.failed").await;
    assert_eq!(
        text(field(field(data(outcome.last().unwrap()), "error"), "type")),
        "provider.invalid-output"
    );
    for kind in [
        "session.tool.input.started",
        "session.step.rerouted",
        "session.execution.succeeded",
    ] {
        assert!(
            outcome.iter().all(|event| event_type(event) != kind),
            "{kind}"
        );
    }
    let trace = fixture.trace();
    assert_eq!(
        trace
            .iter()
            .filter(|row| text(field(row, "scenario")) == "unmatched_tool"
                && optional(field(row, "wire"), "type").map(text) == Some("prompt"))
            .count(),
        1
    );
    assert!(
        trace
            .iter()
            .all(|row| optional(field(row, "wire"), "type").map(text) != Some("tool_result"))
    );
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_bridge_rejects_foreign_stream_identity_and_model() {
    let mut fixture = Fixture::native().await;
    fixture.enroll(PROFILE, "fixture-primary").await;
    for scenario in [
        "different_stream_identity",
        "different_stream_model",
        "different_stream_mode",
        "unexpected_native_tool",
    ] {
        fixture.scenario("normal");
        let session = fixture.create().await;
        fixture.select_initial(&session).await;
        fixture.scenario(scenario);
        let mut events = fixture.events(&session).await;
        fixture
            .prompt(&session, &format!("msg_bridge_{scenario}"), ".")
            .await;
        let outcome = collect(&mut events, "session.execution.failed").await;
        assert_eq!(
            text(field(field(data(outcome.last().unwrap()), "error"), "type")),
            "provider.invalid-output",
            "{scenario}"
        );
        assert!(
            outcome.iter().all(|event| !matches!(
                event_type(event),
                "session.step.rerouted"
                    | "session.tool.input.started"
                    | "session.execution.succeeded"
            )),
            "{scenario}"
        );
    }
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
    assert_eq!(
        prompt(submitted),
        format!("Current user request:\n{literal}")
    );
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
    assert_answer(&second, "follow-up answer", "length", false);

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
    assert_eq!(prompt(prompts[0]), ".");
    assert_eq!(prompt(prompts[1]), resumed);
    assert_eq!(prompt(prompts[2]), "cancel this turn");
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
        let content = array(field(field(params, "systemPrompt"), "content"));
        assert!(text(field(&content[0], "text")).contains("CLAUDE_SYNTHETIC_SYSTEM"));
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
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
        ("rpc_auth_required", "Provider authentication failed"),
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
        assert_eq!(prompt(prompts[0]), ".");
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
    directory: launcher::Directory,
    client: Client,
    location: Location,
}

impl Fixture {
    async fn start() -> Self {
        Self::start_with(false).await
    }

    async fn native() -> Self {
        Self::start_with(true).await
    }

    async fn start_with(native: bool) -> Self {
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
                "#!/bin/sh\nexec '{}' --ignored --exact peer::{} --nocapture 3>&1 >/dev/null\n",
                executable.display(),
                if native { "bridge_peer" } else { "acp_peer" }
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
            .env(if native { "YCODING_CLAUDE_AGENT_BRIDGE" } else { "YCODING_CLAUDE_AGENT_ACP" }, &adapter)
            .env("YCODING_MODELS_PATH", &catalog)
            .env("YCODING_PASSWORD", PASSWORD)
            .env("YCODING_CONFIG_CONTENT", r#"{"capabilities":{"tools":{"enabled":false},"mcp":{"enabled":false},"plugins":{"enabled":false},"skills":{"enabled":false},"builtin_instructions":{"enabled":false},"home_roots":false},"efficiency":{"title":"off","goal_synthesis":"local"},"agents":{"god":{"request":{"body":{"max_tokens":1234}}}},"permissions":[{"action":"shell","resource":"*","effect":"allow"}]}"#);
        let runtime = launcher::Runtime::spawn(command, &["serve", "--stdio", "--port", "0"]);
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
    assert!(
        new.iter()
            .any(|row| optional(field(field(row, "wire"), "params"), "systemPrompt").is_none())
    );
    let selected = new
        .iter()
        .filter(|row| optional(field(field(row, "wire"), "params"), "systemPrompt").is_some())
        .collect::<Vec<_>>();
    assert_eq!(selected.len(), 1);
    let row = selected[0];
    assert_eq!(text(field(row, "profile")), "fixture-primary");
    let params = field(field(row, "wire"), "params");
    assert_eq!(field(params, "mcpServers"), &json("[]"));
    let system = field(params, "systemPrompt");
    assert_eq!(text(field(system, "mode")), "override");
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
    ] {
        assert_eq!(field(opts, key), &json(expected));
    }
    let settings = field(opts, "settings");
    assert_eq!(
        field(settings, "availableModels"),
        &json(r#"["claude-haiku-5-5"]"#)
    );
    assert_eq!(field(settings, "fallbackModel"), &json("[]"));
    assert_eq!(field(settings, "disableAllHooks"), &JsonValue::Bool(true));
    assert_eq!(
        field(settings, "disableClaudeAiConnectors"),
        &JsonValue::Bool(true)
    );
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
