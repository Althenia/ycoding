use std::{
    fs::{self, File},
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
};

use crate::{ANTHROPIC, array, field, json, optional, quoted, stringify_json, text};

const SUBSCRIPTION: &str = r#"{"state":"authenticated","accounts":[{"id":"fixture-account","label":"Claude Max","active":true,"_meta":{"claudeCode":{"kind":"account","plan":"Claude Max"}}}]}"#;
const API_KEY: &str = r#"{"state":"authenticated","accounts":[{"id":"fixture-api","label":"Anthropic API key","active":true,"_meta":{"claudeCode":{"kind":"apiKey"}}}]}"#;

#[test]
#[ignore = "invoked only as the native runtime's synthetic Claude bridge"]
fn bridge_peer() {
    let temp = std::env::temp_dir();
    let scenario = scenario(&temp);
    let marker = temp.join("claude-fixture-failure");
    std::panic::set_hook(Box::new(move |info| {
        let _ = fs::write(&marker, info.to_string());
    }));
    let profile = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    let ownership = fs::read_to_string(profile.join("synthetic-login")).unwrap();
    assert!(std::env::var_os("ANTHROPIC_API_KEY").is_none());
    let mut records = File::options()
        .create(true)
        .append(true)
        .open(temp.join("claude-trace.jsonl"))
        .unwrap();
    let mut out = wire_output();
    let id = format!("fixture-bridge-{}", std::process::id());
    let mut turns = 0;
    for line in io::stdin().lock().lines() {
        let request = line.unwrap();
        writeln!(
            records,
            r#"{{"connection":"{id}","profile":{},"scenario":{},"wire":{request}}}"#,
            quoted(&ownership),
            quoted(&scenario)
        )
        .unwrap();
        let request = json(&request);
        match text(field(&request, "type")) {
            "open" => {
                let model = optional(&request, "model").map(text).unwrap_or(ANTHROPIC);
                let effort = optional(&request, "effort").map(text).unwrap_or("low");
                let account = match scenario.as_str() {
                    "adapter_api_key" => {
                        r#"{"subscriptionType":"max","tokenSource":"api_key","apiProvider":"firstParty"}"#
                    }
                    "adapter_unknown_auth" => {
                        r#"{"subscriptionType":"max","tokenSource":"unknown","apiProvider":"firstParty"}"#
                    }
                    _ => {
                        r#"{"subscriptionType":"max","tokenSource":"claude.ai","apiProvider":"firstParty"}"#
                    }
                };
                if scenario == "adapter_auth_required" {
                    send(&mut out, r#"{"type":"error","kind":"authentication"}"#);
                    continue;
                }
                let model = if scenario == "different_model" {
                    "claude-foreign-model"
                } else {
                    model
                };
                let effort = if scenario == "different_effort" {
                    "medium"
                } else {
                    effort
                };
                send(
                    &mut out,
                    &format!(
                        r#"{{"type":"ready","version":"2.1.328","account":{account},"models":[{{"value":"{ANTHROPIC}","displayName":"Claude Haiku 5.5","resolvedModel":"{ANTHROPIC}","supportedEffortLevels":["low","medium","high"],"contextWindow":200000}}],"sessionId":"{id}","model":{},"effort":{}}}"#,
                        quoted(model),
                        quoted(effort)
                    ),
                );
            }
            "prompt" => {
                turns += 1;
                let prompt = text(field(&request, "text"));
                let api_key = if scenario == "different_stream_identity" {
                    "user"
                } else {
                    "none"
                };
                let model = if scenario == "different_stream_model" {
                    "claude-foreign-model"
                } else {
                    ANTHROPIC
                };
                let mode = if scenario == "different_stream_mode" {
                    "acceptEdits"
                } else {
                    "dontAsk"
                };
                let tools = if scenario == "unexpected_native_tool" {
                    r#"["Bash"]"#
                } else {
                    "[]"
                };
                bridge_event(
                    &mut out,
                    &id,
                    &format!(
                        r#"{{"type":"system","subtype":"init","model":"{model}","claude_code_version":"2.1.328","apiKeySource":"{api_key}","permissionMode":"{mode}","tools":{tools}}}"#
                    ),
                );
                if scenario == "unmatched_tool" {
                    send(
                        &mut out,
                        r#"{"type":"tool","id":"foreign-call","name":"foreign-tool","arguments":{}}"#,
                    );
                    continue;
                }
                if scenario == "rpc_auth_required" || scenario == "rpc_failure" {
                    let kind = if scenario == "rpc_auth_required" {
                        "authentication"
                    } else {
                        "protocol"
                    };
                    send(&mut out, &format!(r#"{{"type":"error","kind":"{kind}"}}"#));
                    continue;
                }
                if prompt == "cancel this turn" {
                    bridge_event(
                        &mut out,
                        &id,
                        r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#,
                    );
                    bridge_event(
                        &mut out,
                        &id,
                        r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"pending"}}}"#,
                    );
                    continue;
                }
                let answer = if prompt.starts_with("Previous YCoding conversation,") {
                    "reopened answer"
                } else if turns == 2 {
                    "follow-up answer"
                } else if prompt == "."
                    && matches!(
                        scenario.as_str(),
                        "normal" | "thinking_usage" | "zero_thinking_usage"
                    )
                {
                    "first answer"
                } else {
                    "fixture answer"
                };
                let stop = if turns == 2 { "max_tokens" } else { "end_turn" };
                if answer == "first answer" {
                    let frames = [
                        format!(r#"{{"type":"message_start","message":{{"id":"msg_fixture_{turns}","model":"{model}","usage":{{"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens":1}}}}}}"#),
                        r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#.into(),
                        r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"synthetic reasoning"}}"#.into(),
                        r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"synthetic-signature"}}"#.into(),
                        r#"{"type":"content_block_stop","index":0}"#.into(),
                        r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#.into(),
                        r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"first "}}"#.into(),
                        r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"answer"}}"#.into(),
                        r#"{"type":"content_block_stop","index":1}"#.into(),
                        format!(r#"{{"type":"message_delta","delta":{{"stop_reason":"end_turn"}},"usage":{}}}"#, match scenario.as_str() {
                            "thinking_usage" => r#"{"output_tokens":4,"output_tokens_details":{"thinking_tokens":2}}"#,
                            "zero_thinking_usage" => r#"{"output_tokens":4,"output_tokens_details":{"thinking_tokens":0}}"#,
                            _ => r#"{"output_tokens":4}"#,
                        }),
                        r#"{"type":"message_stop"}"#.into(),
                    ];
                    for frame in frames {
                        bridge_event(
                            &mut out,
                            &id,
                            &format!(
                                r#"{{"type":"stream_event","parent_tool_use_id":null,"event":{frame}}}"#
                            ),
                        );
                    }
                    bridge_event(
                        &mut out,
                        &id,
                        &format!(
                            r#"{{"type":"assistant","message":{{"id":"msg_fixture_{turns}","model":"{model}","stop_reason":"end_turn","content":[{{"type":"thinking","thinking":"synthetic reasoning","signature":"synthetic-signature"}},{{"type":"text","text":"first answer"}}]}}}}"#
                        ),
                    );
                } else {
                    bridge_event(
                        &mut out,
                        &id,
                        &format!(
                            r#"{{"type":"assistant","message":{{"id":"msg_fixture_{turns}","model":"{model}","stop_reason":"{stop}","content":[{{"type":"text","text":{}}}]}}}}"#,
                            quoted(answer)
                        ),
                    );
                }
                if scenario != "missing_raw_result" {
                    let usage = if scenario == "result_usage" {
                        r#", "usage":{"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens":11}"#
                    } else {
                        ""
                    };
                    bridge_event(
                        &mut out,
                        &id,
                        &format!(
                            r#"{{"type":"result","subtype":"success","is_error":false,"stop_reason":"{stop}"{usage}}}"#
                        ),
                    );
                }
            }
            "close" => break,
            other => panic!("unexpected bridge message: {other}"),
        }
    }
}

fn bridge_event(out: &mut impl Write, id: &str, message: &str) {
    let fields = message.strip_prefix('{').unwrap();
    send(
        out,
        &format!(
            r#"{{"type":"event","message":{{"session_id":{},{} }}"#,
            quoted(id),
            fields
        ),
    );
}

#[test]
#[ignore = "invoked only as the native runtime's synthetic Claude CLI"]
fn cli_peer() {
    let mut out = wire_output();
    let profile = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    let temp = PathBuf::from(std::env::var_os("CLAUDE_FIXTURE_DIR").unwrap());
    let login = profile.join("synthetic-login");
    match std::env::var("CLAUDE_FIXTURE_CLI").unwrap().as_str() {
        "login" => {
            send(
                &mut out,
                "Sign in at: https://claude.com/cai/oauth/authorize?state=synthetic-claude-boundary",
            );
            let mut code = String::new();
            io::stdin().read_line(&mut code).unwrap();
            assert!(matches!(
                code.trim(),
                "fixture-primary" | "fixture-secondary"
            ));
            fs::write(login, code.trim()).unwrap();
        }
        "status" => {
            let scenario = scenario(&temp);
            let logged_in = login.is_file();
            let (directory, method) = match (scenario.as_str(), logged_in) {
                ("cli_wrong_directory", _) => (profile.parent().unwrap(), "claude.ai"),
                ("cli_api_key", _) => (profile.as_path(), "api_key"),
                (_, true) => (profile.as_path(), "claude.ai"),
                (_, false) => (profile.as_path(), "none"),
            };
            send(
                &mut out,
                &format!(
                    r#"{{"configDirectory":{},"authMethod":"{method}","loggedIn":{logged_in},"apiProvider":"firstParty"}}"#,
                    quoted(directory.to_str().unwrap())
                ),
            );
            if !logged_in {
                std::process::exit(1);
            }
        }
        command => panic!("unexpected synthetic CLI command: {command}"),
    }
}

#[test]
#[ignore = "invoked only as the native runtime's synthetic ACP peer"]
fn acp_peer() {
    let temp = std::env::temp_dir();
    let scenario = scenario(&temp);
    let marker = temp.join("claude-fixture-failure");
    std::panic::set_hook(Box::new(move |info| {
        let _ = fs::write(&marker, info.to_string());
    }));
    let profile = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    let ownership = fs::read_to_string(profile.join("synthetic-login")).unwrap();
    let budget = std::env::var("CLAUDE_CODE_MAX_OUTPUT_TOKENS").unwrap_or_default();
    assert_eq!(std::env::var("CLAUDE_AGENT_ACP_PROTOCOL").unwrap(), "v1");
    assert!(std::env::var_os("ANTHROPIC_API_KEY").is_none());
    assert!(std::env::var_os("CLAUDE_CODE_OAUTH_TOKEN").is_none());
    assert_eq!(
        std::env::var("CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK").unwrap(),
        "1"
    );
    assert_eq!(
        std::env::var("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK").unwrap(),
        "1"
    );
    assert_eq!(
        std::env::var("CLAUDE_CODE_DISABLE_AUTO_MEMORY").unwrap(),
        "1"
    );
    let mut records = File::options()
        .create(true)
        .append(true)
        .open(temp.join("claude-trace.jsonl"))
        .unwrap();
    let mut out = wire_output();
    let stdin = io::stdin();
    let lines = stdin.lock().lines();
    let mut mode = "acceptEdits".to_owned();
    let mut model = "default".to_owned();
    let mut effort = "medium".to_owned();
    let mut turns = 0;
    let mut held = None;
    let mut submitted = None;
    let mut initialized = false;
    let id = format!("fixture-acp-{}", std::process::id());
    for line in lines {
        let request = line.unwrap();
        records
            .write_all(
                format!(
                r#"{{"connection":"{id}","profile":{},"scenario":{},"budget":{},"wire":{request}}}
"#,
                quoted(&ownership),
                quoted(&scenario),
                quoted(&budget)
                )
                .as_bytes(),
            )
            .unwrap();
        let request = json(&request);
        let method = text(field(&request, "method"));
        let params = field(&request, "params");
        let response = match method {
            "initialize" => {
                assert_eq!(field(params, "protocolVersion"), &json("1"));
                let adapter = if scenario == "wrong_adapter" {
                    "fixture-other-agent"
                } else {
                    "@agentclientprotocol/claude-agent-acp"
                };
                let version = if scenario == "adapter_too_old" {
                    "0.113.9"
                } else {
                    "0.114.0"
                };
                let system = if scenario == "missing_override" {
                    r#"{"mode":{"append":{}}}"#
                } else {
                    r#"{"mode":{"override":{}}}"#
                };
                format!(
                    r#"{{"protocolVersion":1,"agentInfo":{{"name":"{adapter}","version":"{version}"}},"agentCapabilities":{{"auth":{{"status":{{}}}},"sessionCapabilities":{{"systemPrompt":{system},"close":{{}},"title":{{}}}}}}}}"#
                )
            }
            "auth/status" => match scenario.as_str() {
                "adapter_api_key" => API_KEY.into(),
                "adapter_unknown_auth" => r#"{"state":"unknown"}"#.into(),
                _ => SUBSCRIPTION.into(),
            },
            "session/new" => {
                let cwd = Path::new(text(field(params, "cwd")));
                assert_eq!(cwd, std::env::current_dir().unwrap());
                assert_ne!(cwd, profile);
                assert_eq!(fs::read_dir(cwd).unwrap().count(), 0);
                assert_eq!(field(params, "mcpServers"), &json("[]"));
                if let Some(system) = optional(params, "systemPrompt") {
                    if scenario == "adapter_auth_required" {
                        reject(&mut out, &request, -32000);
                        continue;
                    }
                    let [system] = array(field(system, "content")) else {
                        panic!("one ACP text system block expected")
                    };
                    assert_eq!(text(field(system, "type")), "text");
                } else {
                    model = ANTHROPIC.into();
                }
                format!(
                    r#"{{"sessionId":"{id}","configOptions":{}}}"#,
                    options(&mode, &model, &effort)
                )
            }
            "session/set_config_option" => {
                assert_eq!(text(field(params, "sessionId")), id);
                let choice = text(field(params, "value"));
                match text(field(params, "configId")) {
                    "mode" if scenario != "different_mode" => mode = choice.into(),
                    "model" if scenario != "different_model" => model = choice.into(),
                    "effort" if scenario != "different_effort" => effort = choice.into(),
                    "mode" | "model" | "effort" => (),
                    _ => panic!("unexpected ACP config ID"),
                }
                format!(r#"{{"configOptions":{}}}"#, options(&mode, &model, &effort))
            }
            "session/set_title" => {
                assert_eq!(text(field(params, "sessionId")), id);
                let title = if scenario == "different_title" {
                    "unexpected title"
                } else {
                    text(field(params, "title"))
                };
                format!(r#"{{"title":{}}}"#, quoted(title))
            }
            "session/prompt" => {
                submitted = Some(stringify_json(field(&request, "id")));
                assert_eq!(text(field(params, "sessionId")), id);
                let [part] = array(field(params, "prompt")) else {
                    panic!("expected one ACP text block")
                };
                assert_eq!(text(field(part, "type")), "text");
                let prompt = text(field(part, "text"));
                assert_eq!(mode, "default");
                assert_eq!(model, ANTHROPIC);
                assert_eq!(effort, "low");
                if matches!(
                    prompt.split_whitespace().next(),
                    Some("/plugin" | "/plugins" | "/marketplace" | "/remote-control")
                ) {
                    send(
                        &mut out,
                        &format!(
                            r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"{id}","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"fixture adapter command settled"}}}}}}}}"#
                        ),
                    );
                    result(
                        &mut out,
                        &stringify_json(field(&request, "id")),
                        r#"{"stopReason":"end_turn"}"#,
                    );
                    continue;
                }
                if !initialized {
                    let api_key = if scenario == "different_stream_identity" {
                        "user"
                    } else {
                        "none"
                    };
                    let version = if scenario == "different_stream_version" {
                        "2.1.327"
                    } else {
                        "2.1.328"
                    };
                    let permissions = if scenario == "different_stream_mode" {
                        "acceptEdits"
                    } else {
                        "default"
                    };
                    let tools = if scenario == "unexpected_native_tool" {
                        r#"["Bash"]"#
                    } else {
                        "[]"
                    };
                    let owner = if scenario == "foreign_stream_session" {
                        "fixture-foreign"
                    } else {
                        &id
                    };
                    sdk(
                        &mut out,
                        owner,
                        &format!(
                            r#"{{"type":"system","subtype":"init","model":"{model}","claude_code_version":"{version}","apiKeySource":"{api_key}","permissionMode":"{permissions}","tools":{tools}}}"#
                        ),
                    );
                    initialized = true;
                }
                turns += 1;
                let message = format!("msg_fixture_{turns}");
                if matches!(scenario.as_str(), "rpc_failure" | "rpc_auth_required") {
                    reject(
                        &mut out,
                        &request,
                        if scenario == "rpc_auth_required" {
                            -32000
                        } else {
                            -32603
                        },
                    );
                    continue;
                }
                if scenario == "invalid_request" {
                    sdk(
                        &mut out,
                        &id,
                        r#"{"type":"assistant","error":"invalid_request","is_api_error_message":true,"api_error_status":400,"api_error_type":"invalid_request_error","message":{"content":[{"type":"text","text":"API Error: 400 system: fixture-private-body"}]}}"#,
                    );
                } else if scenario == "lost_subscription" {
                    send(
                        &mut out,
                        r#"{"jsonrpc":"2.0","method":"auth/status_update","params":{"state":"unauthenticated","accounts":[]}}"#,
                    );
                } else if prompt == "cancel this turn" {
                    event(
                        &mut out,
                        &id,
                        &format!(
                            r#"{{"type":"message_start","message":{{"id":"{message}","model":"{model}"}}}}"#
                        ),
                    );
                    event(
                        &mut out,
                        &id,
                        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
                    );
                    event(
                        &mut out,
                        &id,
                        r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"pending"}}"#,
                    );
                    held = submitted.clone();
                    continue;
                } else if matches!(
                    scenario.as_str(),
                    "normal" | "thinking_usage" | "zero_thinking_usage"
                ) && prompt == "."
                    && turns == 1
                {
                    stream_first(&mut out, &id, &message, &scenario);
                } else {
                    let stream_model = if scenario == "different_stream_model" {
                        "claude-foreign-model"
                    } else {
                        &model
                    };
                    let (answer, stop) = if prompt.starts_with("Previous YCoding conversation,") {
                        ("reopened answer", "end_turn")
                    } else if turns == 2 {
                        ("follow-up answer", "max_tokens")
                    } else {
                        (
                            "fixture answer",
                            match scenario.as_str() {
                                "inconsistent_stops" => "tool_use",
                                "cancelled_after_max_tokens" => "max_tokens",
                                _ => "end_turn",
                            },
                        )
                    };
                    let usage = if matches!(scenario.as_str(), "result_usage" | "placeholder_usage")
                    {
                        r#", "usage":{"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens":1}"#
                    } else {
                        ""
                    };
                    sdk(
                        &mut out,
                        &id,
                        &format!(
                            r#"{{"type":"assistant","message":{{"id":"{message}","model":"{stream_model}","stop_reason":"{stop}","content":[{{"type":"text","text":"{answer}"}}]{usage}}}}}"#
                        ),
                    );
                }
                if scenario != "missing_raw_result" {
                    sdk(
                        &mut out,
                        &id,
                        if scenario == "result_usage" {
                            r#"{"type":"result","subtype":"success","is_error":false,"usage":{"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens":11},"modelUsage":{"claude-haiku-5-5":{"outputTokens":99}}}"#
                        } else {
                            r#"{"type":"result","subtype":"success","is_error":false}"#
                        },
                    );
                }
                let reason = if scenario == "cancelled_after_max_tokens" {
                    "cancelled"
                } else if turns == 2 {
                    "max_tokens"
                } else {
                    "end_turn"
                };
                format!(r#"{{"stopReason":"{reason}"}}"#)
            }
            "session/cancel" => {
                assert_eq!(text(field(params, "sessionId")), id);
                if let Some(rpc_id) = held.take() {
                    result(&mut out, &rpc_id, r#"{"stopReason":"cancelled"}"#);
                }
                continue;
            }
            "$/cancel_request" => {
                let request_id = stringify_json(field(params, "requestId"));
                assert_eq!(submitted.as_ref(), Some(&request_id));
                continue;
            }
            "session/close" => {
                assert_eq!(text(field(params, "sessionId")), id);
                assert!(held.is_none());
                "{}".into()
            }
            other => panic!("unexpected ACP method: {other}"),
        };
        result(&mut out, &stringify_json(field(&request, "id")), &response);
    }
}

fn stream_first(out: &mut impl Write, id: &str, message: &str, scenario: &str) {
    event(
        out,
        id,
        &format!(
            r#"{{"type":"message_start","message":{{"id":"{message}","model":"{ANTHROPIC}","usage":{{"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens":1}}}}}}"#
        ),
    );
    for frame in [
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"synthetic reasoning"}}"#,
        r#"{"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"synthetic-signature"}}"#,
        r#"{"type":"content_block_stop","index":0}"#,
        r#"{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"first "}}"#,
        r#"{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"answer"}}"#,
        r#"{"type":"content_block_stop","index":1}"#,
    ] {
        event(out, id, frame);
    }
    let usage = match scenario {
        "thinking_usage" => {
            r#"{"output_tokens":4,"input_tokens":7,"cache_read_input_tokens":3,"cache_creation_input_tokens":2,"output_tokens_details":{"thinking_tokens":2}}"#
        }
        "zero_thinking_usage" => {
            r#"{"output_tokens":4,"output_tokens_details":{"thinking_tokens":0}}"#
        }
        _ => r#"{"output_tokens":4}"#,
    };
    event(
        out,
        id,
        &format!(
            r#"{{"type":"message_delta","delta":{{"stop_reason":"end_turn"}},"usage":{usage}}}"#
        ),
    );
    event(out, id, r#"{"type":"message_stop"}"#);
    sdk(
        out,
        id,
        &format!(
            r#"{{"type":"assistant","message":{{"id":"{message}","model":"{ANTHROPIC}","stop_reason":"end_turn","content":[{{"type":"thinking","thinking":"synthetic reasoning","signature":"synthetic-signature"}},{{"type":"text","text":"first answer"}}]}}}}"#
        ),
    );
}

fn options(mode: &str, model: &str, effort: &str) -> String {
    format!(
        r#"[{{"id":"mode","name":"Permission mode","type":"select","category":"mode","currentValue":"{mode}","options":[{{"value":"default","name":"Default"}},{{"value":"acceptEdits","name":"Accept edits"}}]}},{{"id":"model","name":"Model","type":"select","category":"model","currentValue":"{model}","options":[{{"value":"default","name":"Default"}},{{"value":"{ANTHROPIC}","name":"Claude Haiku 5.5"}}]}},{{"id":"effort","name":"Effort","type":"select","currentValue":"{effort}","options":[{{"value":"low","name":"Low"}},{{"value":"medium","name":"Medium"}},{{"value":"high","name":"High"}}]}}]"#
    )
}

fn scenario(temp: &Path) -> String {
    fs::read_to_string(temp.join("claude-scenario")).unwrap_or_else(|_| "normal".to_owned())
}
fn wire_output() -> File {
    File::options().write(true).open("/dev/fd/3").unwrap()
}
fn send(out: &mut impl Write, value: &str) {
    writeln!(out, "{value}").unwrap();
    out.flush().unwrap();
}
fn event(out: &mut impl Write, id: &str, event: &str) {
    sdk(
        out,
        id,
        &format!(r#"{{"type":"stream_event","parent_tool_use_id":null,"event":{event}}}"#),
    );
}
fn sdk(out: &mut impl Write, id: &str, message: &str) {
    send(
        out,
        &format!(
            r#"{{"jsonrpc":"2.0","method":"_claude/sdkMessage","params":{{"sessionId":"{id}","message":{message}}}}}"#
        ),
    );
}
fn result(out: &mut impl Write, rpc: &str, data: &str) {
    send(
        out,
        &format!(r#"{{"jsonrpc":"2.0","id":{rpc},"result":{data}}}"#),
    );
}

fn reject(out: &mut impl Write, request: &crate::JsonValue, code: i32) {
    let id = stringify_json(field(request, "id"));
    send(
        out,
        &format!(
            r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{code},"message":"fixture-private-error"}}}}"#
        ),
    );
}
