use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    process::{Child, Command, Stdio},
};
use ycoding_core::ycoding_schema::{JsonValue, parse_json, stringify_json};

#[test]
#[ignore = "spawned by the provider ACP acceptance test"]
fn provider_acp_fixture() {
    std::panic::set_hook(Box::new(|info| {
        if let Some(location) = info.location() {
            let _ = std::fs::write(
                std::env::temp_dir().join("fixture.failure"),
                location.line().to_string(),
            );
        }
    }));
    let claude = std::env::var("CLAUDE_AGENT_ACP_PROTOCOL").as_deref() == Ok("v1");
    let mut out = File::options().write(true).open("/dev/fd/3").unwrap();
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut server = None;
    let mut relay: Option<Child> = None;
    let mut model = if claude {
        "claude-haiku-5-5"
    } else {
        "gemini-4-neon"
    }
    .to_owned();
    let mut thought = "high".to_owned();
    let effort = if claude { "effort" } else { "thought_level" };
    let mut explicit_mode = false;
    while let Some(line) = lines.next() {
        let input = parse_json(&line.unwrap()).unwrap();
        let params = field(&input, "params");
        let reply = match string(field(&input, "method")) {
            "initialize" => {
                assert_eq!(stringify_json(field(params, "protocolVersion")), "1");
                if claude {
                    r#"{"protocolVersion":1,"agentInfo":{"name":"@agentclientprotocol/claude-agent-acp","version":"0.114.0"},"agentCapabilities":{"sessionCapabilities":{"systemPrompt":{"mode":{"override":{}}}}}}"#.into()
                } else {
                    r#"{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"close":{}},"_meta":{"antigravity":{"tier":true,"systemPrompt":{"append":true}}}}}"#.into()
                }
            }
            "session/new" => {
                explicit_mode = false;
                assert!(
                    std::path::Path::new(string(field(params, "cwd"))).is_dir(),
                    "ACP session/new: invalid working directory"
                );
                let servers = list(field(params, "mcpServers"));
                assert!(servers.len() <= 1, "ACP session/new: unexpected MCP relays");
                server = servers.first().cloned();
                if server.is_some() {
                    let instructions = if claude {
                        if let Some(system) = optional(params, "systemPrompt") {
                            assert_eq!(string(field(system, "mode")), "override");
                            let [block] = list(field(system, "content")) else {
                                panic!("one ACP text system block expected");
                            };
                            assert_eq!(string(field(block, "type")), "text");
                            string(field(block, "text")).to_owned()
                        } else {
                            let meta = field(params, "_meta");
                            let system = field(meta, "systemPrompt");
                            assert_eq!(string(field(system, "type")), "preset");
                            assert_eq!(string(field(system, "preset")), "claude_code");
                            assert_eq!(field(system, "snapshot"), &JsonValue::Bool(false));
                            string(field(system, "append")).to_owned()
                        }
                    } else {
                        let meta = field(params, "_meta");
                        let provider = field(meta, "antigravity");
                        string(field(field(provider, "systemPrompt"), "append")).to_owned()
                    };
                    assert!(
                        instructions.contains(
                            "You are a downstream inference provider operating within YCoding."
                        ),
                        "ACP session/new: missing downstream behavioral contract"
                    );
                    assert!(
                        instructions.contains("ACP_SCOPE_FIXTURE"),
                        "ACP session/new: missing synthetic instructions"
                    );
                }
                if claude {
                    format!(r#"{{"sessionId":"fixture-session","configOptions":{}}}"#, config(&model, effort, &thought, true))
                } else {
                    let tier = match std::env::temp_dir().join("tier").is_file().then(|| std::fs::read_to_string(std::env::temp_dir().join("tier")).unwrap()).as_deref() {
                        None => r#", "_meta":{"antigravity":{"tier":{"id":"g1-ultra-tier","name":"Google AI Ultra"}}}"#,
                        Some("free") => r#", "_meta":{"antigravity":{"tier":{"id":"free-tier","name":"Free"}}}"#,
                        Some("missing") => "",
                        _ => panic!("unsupported fixture tier"),
                    };
                    format!(r#"{{"sessionId":"fixture-session"{tier}}}"#)
                }
            }
            "auth/status" if claude => r#"{"state":"authenticated","accounts":[{"active":true,"_meta":{"claudeCode":{"kind":"account","plan":"Claude Max"}}}]}"#.into(),
            "session/set_title" if claude => r#"{"title":"YCoding"}"#.into(),
            "session/set_config_option" => {
                let value = string(field(params, "value"));
                match string(field(params, "configId")) {
                    "mode" if claude => {
                        assert_eq!(value, "default");
                        explicit_mode = true;
                    }
                    id if id == effort => {
                        assert!(!claude || explicit_mode);
                        thought = value.to_owned();
                    }
                    "model" => {
                        assert!(!claude || explicit_mode);
                        model = value.to_owned();
                    }
                    _ => panic!("unsupported fixture configuration"),
                }
                let options = config(&model, effort, &thought, claude);
                update(
                    &mut out,
                    &format!(
                        r#"{{"sessionUpdate":"config_option_update","configOptions":{options}}}"#
                    ),
                );
                update(
                    &mut out,
                    r#"{"sessionUpdate":"usage_update","used":0,"size":100000}"#,
                );
                format!(r#"{{"configOptions":{options}}}"#)
            }
            "session/prompt" => {
                assert_eq!(string(field(params, "sessionId")), "fixture-session");
                if !claude {
                    let mut prompts = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(std::env::temp_dir().join("antigravity-prompts"))
                        .unwrap();
                    writeln!(prompts, "{}", stringify_json(params)).unwrap();
                }
                let prompt = list(field(params, "prompt"));
                let has = |text: &str| {
                    prompt.iter().any(|part| {
                        optional(part, "text").is_some_and(|value| string(value).contains(text))
                    })
                };
                let [part] = prompt else { panic!("expected one ACP text block") };
                let submitted = string(field(part, "text"));
                let current = submitted.split_once("\n\nCurrent user request:\n").map_or(submitted, |(_, current)| current);
                if !claude && current == "recover fixture output limit" {
                    let first = match File::options().write(true).create_new(true).open(std::env::temp_dir().join("agy-empty-response")) {
                        Ok(_) => true,
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => false,
                        Err(error) => panic!("could not record the fixture response: {error}"),
                    };
                    let stop = if first {
                        "max_tokens"
                    } else {
                        chunk(&mut out, "recovered fixture answer");
                        "end_turn"
                    };
                    let id = stringify_json(field(&input, "id"));
                    send(&mut out, &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"stopReason":"{stop}"}}}}"#));
                    continue;
                }
                if !claude && current == "interrupt fixture turn" {
                    chunk(&mut out, "waiting");
                    continue;
                }
                let server = server.as_ref().expect("no negotiated MCP relay");
                if current == "route five workers" {
                    relay = Some(exercise_mcp(server, &mut out, &mut lines, claude, true));
                } else if claude && current == "." {
                    assert_eq!(model, "claude-haiku-5-5");
                    assert_eq!(thought, "low");
                    assert!(explicit_mode);
                    sdk_init(&mut out);
                    sdk(&mut out, r#"{"type":"assistant","error":"invalid_request","is_api_error_message":true,"api_error_status":400,"api_error_type":"invalid_request_error","message":{"content":[{"type":"text","text":"API Error: 400 unrecognized_field: synthetic-upstream-marker"}]}}"#);
                } else if claude {
                    assert!(has("Current user request:") && has("run Claude fixture tools"));
                    assert!(has("dispatching"));
                    relay = Some(exercise_mcp(server, &mut out, &mut lines, true, false));
                } else if current.ends_with("fresh fixture steer") {
                    chunk(&mut out, "fresh answer");
                } else {
                    assert!(has("run fixture tools"));
                    chunk(&mut out, "dispatching ");
                    gate("turn-gate");
                    relay = Some(exercise_mcp(server, &mut out, &mut lines, false, false));
                    gate("finish-gate");
                    chunk(&mut out, "complete");
                }
                r#"{"stopReason":"end_turn"}"#.into()
            }
            "session/cancel" => continue,
            "session/close" => {
                if let Some(mut relay) = relay.take() {
                    assert!(relay.wait().unwrap().success());
                }
                "{}".into()
            }
            _ => panic!("unsupported ACP fixture request"),
        };
        let id = stringify_json(field(&input, "id"));
        send(
            &mut out,
            &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{reply}}}"#),
        );
    }
    if let Some(mut relay) = relay {
        assert!(relay.wait().unwrap().success());
    }
}

#[test]
#[ignore = "spawned by the synthetic Claude CLI enrollment path"]
fn provider_acp_fixture_login() {
    let directory = std::env::var("CLAUDE_CONFIG_DIR").unwrap();
    let directory = std::path::Path::new(&directory);
    let marker = directory.join("synthetic-login");
    let mut out = File::options().write(true).open("/dev/fd/3").unwrap();
    match std::env::var("YCODING_FIXTURE_AUTH").unwrap().as_str() {
        "login" => {
            send(
                &mut out,
                "Sign in at: https://claude.com/cai/oauth/authorize?state=synthetic-acp-fixture",
            );
            let mut code = String::new();
            std::io::stdin().read_line(&mut code).unwrap();
            assert_eq!(code.trim(), "synthetic-acp-code");
            std::fs::write(marker, b"fixture-enrolled").unwrap();
        }
        "status" => {
            let logged_in = marker.is_file();
            let method = if logged_in { "claude.ai" } else { "none" };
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
        _ => panic!("unsupported fixture authentication request"),
    }
}

#[test]
#[ignore = "spawned as a local MCP server by the provider ACP acceptance test"]
fn provider_mcp_fixture() {
    let mut out = File::options().write(true).open("/dev/fd/3").unwrap();
    for line in std::io::stdin().lock().lines() {
        let input = parse_json(&line.unwrap()).unwrap();
        let Some(id) = optional(&input, "id") else {
            assert_eq!(string(field(&input, "method")), "notifications/initialized");
            continue;
        };
        let id = stringify_json(id);
        let result = match string(field(&input, "method")) {
            "server/discover" => {
                send(
                    &mut out,
                    &format!(
                        r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"Method not found"}}}}"#
                    ),
                );
                continue;
            }
            "initialize" => {
                r#"{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}}"#
            }
            "tools/list" => {
                r#"{"tools":[{"name":"inspect","description":"Inspect a synthetic value.","inputSchema":{"type":"object","properties":{"value":{"type":"string"}},"required":["value"],"additionalProperties":false}}]}"#
            }
            "tools/call" => {
                let params = field(&input, "params");
                assert_eq!(string(field(params, "name")), "inspect");
                assert_eq!(string(field(field(params, "arguments"), "value")), "violet");
                r#"{"content":[{"type":"text","text":"provider-inspected-violet"}]}"#
            }
            method => panic!("unexpected synthetic MCP method: {method}"),
        };
        send(
            &mut out,
            &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#),
        );
    }
}

fn select(id: &str, value: &str) -> String {
    let options = if matches!(id, "effort" | "thought_level") {
        r#"{"value":"low","name":"Low"},{"value":"high","name":"High"}"#.to_owned()
    } else {
        let name = match value {
            "claude-haiku-5-5" => "Haiku 5.5",
            "gemini-4-neon" => "Gemini 4 Neon",
            "default" => "Default",
            _ => panic!("unsupported fixture model"),
        };
        format!(r#"{{"value":{},"name":"{name}"}}"#, quoted(value))
    };
    let value = quoted(value);
    format!(
        r#"{{"id":"{id}","name":"{id}","type":"select","currentValue":{value},"options":[{options}]}}"#
    )
}

fn config(model: &str, effort: &str, thought: &str, claude: bool) -> String {
    let mode = if claude {
        format!(",{}", select("mode", "default"))
    } else {
        String::new()
    };
    format!(
        "[{},{}{mode}]",
        select("model", model),
        select(effort, thought)
    )
}

fn agy_allow(
    out: &mut impl Write,
    lines: &mut impl Iterator<Item = std::io::Result<String>>,
    id: u32,
    name: &str,
    arguments: &str,
) {
    let (name, arguments) = if name == "subagent" {
        (
            "call_mcp_tool".to_owned(),
            format!(r#"{{"ServerName":"ycoding","ToolName":"subagent","Arguments":{arguments}}}"#),
        )
    } else {
        (format!("mcp_ycoding_{name}"), arguments.to_owned())
    };
    let call = format!(
        r#""toolCallId":"agy-fixture-{id}","name":"{name}","args":{arguments},"status":"pending","kind":"other","title":"Run YCoding tool","rawInput":{arguments}"#
    );
    update(out, &format!(r#"{{"sessionUpdate":"tool_call",{call}}}"#));
    send(
        out,
        &format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"session/request_permission","params":{{"sessionId":"fixture-session","toolCall":{{"sessionUpdate":"tool_call",{call}}},"options":[{{"optionId":"allow_once","name":"Allow once","kind":"allow_once"}},{{"optionId":"reject_once","name":"Reject once","kind":"reject_once"}}]}}}}"#
        ),
    );
    let reply = parse_json(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(stringify_json(field(&reply, "id")), id.to_string());
    let outcome = field(field(&reply, "result"), "outcome");
    assert_eq!(string(field(outcome, "outcome")), "selected");
    assert_eq!(string(field(outcome, "optionId")), "allow_once");
}

fn sdk(out: &mut impl Write, message: &str) {
    send(
        out,
        &format!(
            r#"{{"jsonrpc":"2.0","method":"_claude/sdkMessage","params":{{"sessionId":"fixture-session","message":{message}}}}}"#
        ),
    );
}

fn sdk_init(out: &mut impl Write) {
    sdk(
        out,
        r#"{"type":"system","subtype":"init","model":"claude-haiku-5-5","claude_code_version":"2.1.334","apiKeySource":"none","permissionMode":"default","tools":[]}"#,
    );
}

fn sdk_event(out: &mut impl Write, event: &str) {
    sdk(
        out,
        &format!(r#"{{"type":"stream_event","parent_tool_use_id":null,"event":{event}}}"#),
    );
}

fn start_message(out: &mut impl Write, id: &str) {
    sdk_event(
        out,
        &format!(
            r#"{{"type":"message_start","message":{{"id":"{id}","model":"claude-haiku-5-5","usage":{{"input_tokens":7,"output_tokens":1,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}}}}}}"#
        ),
    );
}

fn close_block(out: &mut impl Write) {
    sdk_event(out, r#"{"type":"content_block_stop","index":0}"#);
}

fn end_message(out: &mut impl Write, reason: &str) {
    close_block(out);
    sdk_event(
        out,
        &format!(
            r#"{{"type":"message_delta","delta":{{"stop_reason":"{reason}"}},"usage":{{"output_tokens":4}}}}"#
        ),
    );
    sdk_event(out, r#"{"type":"message_stop"}"#);
}

fn sdk_text(out: &mut impl Write, text: &str) {
    sdk_event(
        out,
        r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
    );
    sdk_event(
        out,
        &format!(
            r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":{}}}}}"#,
            quoted(text)
        ),
    );
}

fn sdk_tool(out: &mut impl Write, message: u32, alias: &str, arguments: &str, id: &str) {
    start_message(out, &format!("msg_tool_{message}"));
    sdk_event(
        out,
        &format!(
            r#"{{"type":"content_block_start","index":0,"content_block":{{"type":"tool_use","id":"{id}","name":"mcp__ycoding__{alias}","input":{{}}}}}}"#
        ),
    );
    let (first, rest) = arguments.split_at(arguments.find(':').unwrap() + 1);
    for fragment in [first, rest] {
        sdk_event(
            out,
            &format!(
                r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"input_json_delta","partial_json":{}}}}}"#,
                quoted(fragment)
            ),
        );
    }
    end_message(out, "tool_use");
}

fn gate(name: &str) {
    UnixStream::connect(std::env::temp_dir().join(name))
        .unwrap()
        .read_exact(&mut [0_u8; 1])
        .unwrap();
}

fn exercise_mcp(
    server: &JsonValue,
    out: &mut impl Write,
    lines: &mut impl Iterator<Item = std::io::Result<String>>,
    claude: bool,
    delegate: bool,
) -> Child {
    assert_eq!(string(field(server, "name")), "ycoding");
    let mut relay = Command::new(string(field(server, "command")))
        .args(list(field(server, "args")).iter().map(string))
        .env_clear()
        .envs(
            list(field(server, "env"))
                .iter()
                .map(|var| (string(field(var, "name")), string(field(var, "value")))),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(File::create(std::env::temp_dir().join("relay.stderr")).unwrap())
        .spawn()
        .unwrap();
    let mut input = relay.stdin.take().unwrap();
    let mut output = BufReader::new(relay.stdout.take().unwrap());
    let mut request = |input: &mut _, id: u32, method: &str, params: &str| {
        send(
            input,
            &format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#),
        );
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
        let response = parse_json(&line).unwrap();
        assert_eq!(stringify_json(field(&response, "id")), id.to_string());
        field(&response, "result").clone()
    };
    let negotiated = request(
        &mut input,
        1_u32,
        "initialize",
        r#"{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"provider-fixture","version":"1"}}"#,
    );
    assert!(matches!(
        field(field(&negotiated, "capabilities"), "tools"),
        JsonValue::Object(_)
    ));
    send(
        &mut input,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );
    let listed = request(&mut input, 2, "tools/list", "{}");
    let names = list(field(&listed, "tools"))
        .iter()
        .map(|tool| {
            let alias = string(field(tool, "name"));
            let name = if claude && alias.starts_with("tool_") {
                string(field(tool, "description"))
                    .split_once(": ")
                    .unwrap()
                    .0
            } else {
                alias
            };
            (name, alias)
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    assert!(
        ["goal", "memory", "skill", "subagent", "subagent_control"]
            .iter()
            .all(|name| names.contains_key(name))
    );
    for name in ["project", "subagent_report", "write"] {
        assert!(!names.contains_key(name), "unauthorized tool: {name}");
    }
    let inventory = std::env::temp_dir().join("tool-inventory");
    let listed = names.keys().copied().collect::<Vec<_>>().join("\n");
    if delegate {
        if claude {
            sdk_init(out);
        }
        let tool = names["fixture_inspect"];
        let arguments = r#"{"value":"violet"}"#;
        let meta = if claude {
            sdk_tool(out, 8, tool, arguments, "toolu_inspect");
            r#", "_meta":{"claudecode/toolUseId":"toolu_inspect"}"#
        } else {
            agy_allow(out, lines, 8, tool, arguments);
            ""
        };
        let result = request(
            &mut input,
            8,
            "tools/call",
            &format!(r#"{{"name":"{tool}","arguments":{arguments}{meta}}}"#),
        );
        assert!(
            stringify_json(&result).contains("provider-inspected-violet"),
            "{result:?}"
        );
        let tool = names["subagent"];
        for id in 3..8 {
            let arguments = format!(
                r#"{{"agent":"worker","description":"Worker {id}","prompt":"Offline child {id}"}}"#
            );
            let meta = if claude {
                let native = format!("toolu_worker_{id}");
                sdk_tool(out, id, tool, &arguments, &native);
                format!(r#", "_meta":{{"claudecode/toolUseId":"{native}"}}"#)
            } else {
                agy_allow(out, lines, id, tool, &arguments);
                String::new()
            };
            let result = request(
                &mut input,
                id,
                "tools/call",
                &format!(r#"{{"name":"{tool}","arguments":{arguments}{meta}}}"#),
            );
            assert!(
                stringify_json(&result).contains("Subagent launched (id: ses_"),
                "expected native child receipt: {}",
                stringify_json(&result)
            );
        }
        if claude {
            start_message(out, "final");
            sdk_text(out, "routed five workers");
            end_message(out, "end_turn");
            sdk(
                out,
                r#"{"type":"result","subtype":"success","is_error":false}"#,
            );
        } else {
            chunk(out, "routed five workers");
        }
        relay.stdin = Some(input);
        return relay;
    }
    if claude {
        assert_eq!(std::fs::read_to_string(inventory).unwrap(), listed);
        sdk_init(out);
        start_message(out, "msg_before");
        sdk_text(out, "routing ");
        gate("claude-gate");
        end_message(out, "end_turn");
    } else {
        std::fs::write(inventory, listed).unwrap();
        send(
            out,
            r#"{"jsonrpc":"2.0","id":2,"method":"session/request_permission","params":{"sessionId":"fixture-session","toolCall":{"toolCallId":"agy-native-reject","name":"run_command","args":{"CommandLine":"ls"},"rawInput":{"CommandLine":"ls"}},"options":[{"optionId":"allow_once","name":"Allow once","kind":"allow_once"},{"optionId":"reject_once","name":"Reject once","kind":"reject_once"}]}}"#,
        );
        let reply = parse_json(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(stringify_json(field(&reply, "id")), "2");
        let outcome = field(field(&reply, "result"), "outcome");
        assert_eq!(string(field(outcome, "outcome")), "selected");
        assert_eq!(string(field(outcome, "optionId")), "reject_once");
        send(
            out,
            r#"{"jsonrpc":"2.0","id":19,"method":"session/request_permission","params":{"sessionId":"fixture-session","toolCall":{"toolCallId":"agy-external-mcp-reject","name":"call_mcp_tool","args":{"ServerName":"other","ToolName":"read","Arguments":{}},"rawInput":{"ServerName":"other","ToolName":"read","Arguments":{}}},"options":[{"optionId":"allow_once","name":"Allow once","kind":"allow_once"},{"optionId":"reject_once","name":"Reject once","kind":"reject_once"}]}}"#,
        );
        let reply = parse_json(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(stringify_json(field(&reply, "id")), "19");
        let outcome = field(field(&reply, "result"), "outcome");
        assert_eq!(string(field(outcome, "outcome")), "selected");
        assert_eq!(string(field(outcome, "optionId")), "reject_once");
        send(
            out,
            r#"{"jsonrpc":"2.0","id":20,"method":"session/request_permission","params":{"sessionId":"fixture-session","toolCall":{"toolCallId":"agy-bridged-reject","name":"mcp_ycoding_unauthorized","args":{},"rawInput":{}},"options":[{"optionId":"allow_once","name":"Allow once","kind":"allow_once"},{"optionId":"reject_once","name":"Reject once","kind":"reject_once"}]}}"#,
        );
        let reply = parse_json(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(stringify_json(field(&reply, "id")), "20");
        let outcome = field(field(&reply, "result"), "outcome");
        assert_eq!(string(field(outcome, "outcome")), "selected");
        assert_eq!(string(field(outcome, "optionId")), "reject_once");
    }
    let tool = names["skill"];
    for (id, skill, native_id, blocked) in [
        (
            3,
            if claude { "acp-second" } else { "acp-sample" },
            "toolu_fixture_allowed",
            false,
        ),
        (4, "acp-denied", "toolu_fixture_denied", true),
    ] {
        let parameters = if claude {
            sdk_tool(out, id, tool, &format!(r#"{{"id":"{skill}"}}"#), native_id);
            format!(
                r#"{{"name":"{tool}","arguments":{{"id":"{skill}"}},"_meta":{{"claudecode/toolUseId":"{native_id}"}}}}"#
            )
        } else {
            agy_allow(
                out,
                lines,
                id,
                tool,
                &format!(r#"{{"toolSummary":"Load a synthetic skill","id":"{skill}"}}"#),
            );
            format!(
                r#"{{"name":"{tool}","arguments":{{"id":"{skill}"}},"_meta":{{"antigravity.google/artifacts_dir":"/synthetic/artifacts","antigravity.google/conversation_id":"fixture","antigravity.google/root_conversation_id":"fixture","progressToken":{id}}}}}"#
            )
        };
        let result = request(&mut input, id, "tools/call", &parameters);
        assert_eq!(
            optional(&result, "isError").is_some_and(|value| stringify_json(value) == "true"),
            blocked
        );
        let text = stringify_json(&result);
        assert!(!text.contains("Do not expose this fixture."));
        if blocked {
            assert!(text.contains("Permission policy rejected"));
        } else {
            assert!(text.contains("Loaded synthetic fixture."));
        }
        if claude && id == 3 {
            assert_eq!(request(&mut input, 5, "tools/call", &parameters), result);
        }
    }
    relay.stdin = Some(input);
    if claude {
        gate("claude-finish");
        start_message(out, "msg_final");
        sdk_text(out, "complete");
        end_message(out, "end_turn");
        sdk(
            out,
            r#"{"type":"result","subtype":"success","is_error":false}"#,
        );
    }
    relay
}

fn chunk(output: &mut impl Write, text: &str) {
    update(
        output,
        &format!(
            r#"{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":{}}}}}"#,
            quoted(text)
        ),
    );
}

fn update(output: &mut impl Write, update: &str) {
    send(
        output,
        &format!(
            r#"{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"fixture-session","update":{update}}}}}"#
        ),
    );
}

fn send(output: &mut impl Write, value: &str) {
    writeln!(output, "{value}").unwrap();
    output.flush().unwrap();
}

fn field<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    optional(value, key).unwrap_or_else(|| panic!("missing fixture field {key}"))
}

fn optional<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    let JsonValue::Object(value) = value else {
        return None;
    };
    value.get(&key.into())
}

fn list(value: &JsonValue) -> &[JsonValue] {
    let JsonValue::Array(value) = value else {
        panic!("expected fixture array");
    };
    value
}

fn string(value: &JsonValue) -> &str {
    let JsonValue::String(value) = value else {
        panic!("expected fixture string");
    };
    value.as_str().unwrap()
}

fn quoted(value: &str) -> String {
    stringify_json(&JsonValue::String(value.into()))
}
