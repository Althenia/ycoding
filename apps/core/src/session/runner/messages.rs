use crate::{instructions::join, resources::attachment_store, session::provider_state::state_key};
use ycoding_ai::llm;
use ycoding_schema::{DomainEncode, JsonObject, JsonValue, LosslessString, session_message};

pub struct Replay {
    pub model: ycoding_schema::model::Ref,
    pub metadata_key: String,
    pub accounts: std::collections::BTreeSet<LosslessString>,
    pub states: std::collections::BTreeMap<String, JsonValue>,
    pub cache_shared_context: bool,
}

pub fn convert(
    messages: &[session_message::Info],
    attachments: &attachment_store::Store,
    replay: &Replay,
    descriptions: Option<&crate::session::image_analyzer::Descriptions>,
) -> Vec<llm::Message> {
    messages.iter().flat_map(|message| {
        let JsonValue::Object(encoded) = message.encode() else { unreachable!("typed message is an object") };
        let id = match encoded.get(&"id".into()) { Some(JsonValue::String(id)) => Some(id.clone()), _ => None };
        match message {
            session_message::Info::User(user) => {
                let mut content = if let Some(split) = crate::session::shared_context::split(&user.text, user.metadata.as_ref()) {
                    let mut prefix = llm::TextPart::from(LosslessString::from(split.prefix));
                    prefix.cache = replay.cache_shared_context.then(|| ycoding_ai::cache::Hint::ephemeral(None));
                    vec![llm::Part::Text(prefix), llm::Part::Text(LosslessString::from(split.task).into())]
                } else if user.text.is_empty() { Vec::new() } else { vec![llm::Part::Text(user.text.clone().into())] };
                for file in user.files.as_deref().unwrap_or_default() {
                    let name = file.name.as_ref().unwrap_or(&file.content.digest.0);
                    match attachments.read(&file.content) {
                        Ok(bytes) if file.mime.as_str().is_some_and(|mime| ["image/png", "image/jpeg", "image/webp", "image/gif"].contains(&mime)) => {
                            match descriptions.and_then(|descriptions| file.content.digest.0.as_str().and_then(|digest| descriptions.attachments.get(digest))) {
                                Some(description) => content.push(llm::Part::Text(format!("\n\n{description}").as_str().into())),
                                None => content.push(llm::Part::Media(llm::Media { mime: file.mime.clone(), data: llm::MediaData::Bytes(bytes), filename: file.name.clone() })),
                            }
                        },
                        Ok(bytes) if replay.model.provider_id.0.as_str() == Some("antigravity") && replay.metadata_key == "antigravity"
                            && file.mime.as_str().is_some_and(|mime| mime == "application/pdf" || mime.starts_with("audio/") || mime.starts_with("video/")) => {
                            content.push(llm::Part::Media(llm::Media { mime: file.mime.clone(), data: llm::MediaData::Bytes(bytes), filename: file.name.clone() }));
                        },
                        Ok(_) => {
                            let path = attachments.absolute_path(&file.content).expect("verified attachment has a valid managed path");
                            content.push(llm::Part::Text(join(&["\n\nAttached managed file: ".into(), name.clone(), "\nMIME: ".into(), file.mime.clone(), "\nPath: ".into(), path.display().to_string().into(), "\nThe path is a read-only snapshot of the attachment; apply requested changes to the original file instead.\nSHA-256: ".into(), file.content.digest.0.clone(), "\nBytes: ".into(), file.content.bytes.get().to_string().into()], "").into()));
                        }
                        Err(_) => content.push(llm::Part::Text(join(&["\n\nAttached file unavailable: ".into(), name.clone(), "\nMIME: ".into(), file.mime.clone(), "\nSHA-256: ".into(), file.content.digest.0.clone(), "\nReason: its stored copy is missing, invalid, or cannot be read.\nAsk the user to attach the file again if you need its content.".into()], "").into())),
                    }
                }
                if content.is_empty() { return Vec::new() }
                let mut message = llm::Message::new(llm::Role::User, content); message.id = id; message.metadata = user.metadata.as_ref().map(|metadata| JsonValue::Object(metadata.clone())); vec![message]
            }
            session_message::Info::Synthetic(synthetic) => { let mut message = llm::Message::context(synthetic.text.clone()); message.id = id; vec![message] }
            session_message::Info::System(system) => { let mut message = llm::Message::system(system.text.clone()); message.id = id; vec![message] },
            session_message::Info::AgentSelected(agent) => { let mut message = llm::Message::system(join(&["The active agent is now ".into(), agent.agent.clone(), ". This agent's current instructions and permissions apply. Previous agents' instructions no longer apply unless repeated in the current context.".into()], "")); message.id = id; vec![message] },
            session_message::Info::ModelSelected(_) => Vec::new(),
            session_message::Info::Assistant(assistant) => {
                let has_tool = assistant
                    .content
                    .iter()
                    .any(|part| matches!(part, session_message::AssistantContent::Tool(_)));
                let has_text = assistant.content.iter().any(|part| {
                    matches!(part, session_message::AssistantContent::Text(text) if meaningful(&text.text))
                });
                if !has_tool && !has_text {
                    return Vec::new();
                }
                let failed = assistant.error.is_some();
                let incomplete = failed || assistant.finish.as_ref().is_some_and(|finish| {
                    matches!(finish.0.as_str(), Some("length" | "unknown"))
                });
                let same_model = assistant.model.provider_id == replay.model.provider_id
                    && assistant.model.id == replay.model.id;
                let same_account = same_model
                    && id.as_ref().is_some_and(|id| replay.accounts.contains(id));
                let reuse = same_account && !incomplete;
                let metadata = |state: Option<&JsonObject>| {
                    state.map(|state| {
                        ycoding_schema::ObjectEncoder::new()
                            .field(replay.metadata_key.as_str(), state)
                            .finish()
                    })
                };
                let mut parts = Vec::new();
                let mut results = Vec::new();
                for (ordinal, part) in assistant.content.iter().enumerate() {
                    let materialized = |kind: &str| id.as_ref().and_then(|id| replay.states.get(&state_key(id, ordinal as i64, kind)));
                    match part {
                        session_message::AssistantContent::Text(text) if !incomplete && meaningful(&text.text) => {
                            let mut part = llm::TextPart::from(text.text.clone());
                            if reuse && let Some(phase) = &text.phase {
                                let mut state = JsonObject::new();
                                state.insert("phase".into(), JsonValue::String(phase.clone()));
                                part.provider_metadata = metadata(Some(&state));
                            }
                            parts.push(llm::Part::Text(part))
                        }
                        session_message::AssistantContent::Reasoning(reasoning) if !incomplete => {
                            if reuse {
                                let provider_metadata = metadata(merged(reasoning.state.as_ref(), materialized("reasoning")).as_ref());
                                if meaningful(&reasoning.text) || provider_metadata.is_some() {
                                    parts.push(llm::Part::Reasoning(llm::Reasoning { text: reasoning.text.clone(), encrypted: None, provider_metadata }));
                                }
                            } else if meaningful(&reasoning.text)
                                && replay.model.provider_id.0.as_str() != Some(crate::resources::auth::grok::INTEGRATION)
                                && assistant.model.provider_id.0.as_str() != Some(crate::resources::auth::grok::INTEGRATION)
                            {
                                parts.push(llm::Part::Text(reasoning.text.clone().into()));
                            }
                        }
                        session_message::AssistantContent::Tool(tool) => {
                            if failed && !match &tool.state {
                                session_message::ToolState::Completed(_) => true,
                                session_message::ToolState::Error(state) => tool.time.ran.is_some() || state.result.is_some(),
                                _ => false,
                            } {
                                continue;
                            }
                            let input = match &tool.state { session_message::ToolState::Streaming(state) => ycoding_schema::parse_json(&state.input.to_utf8().unwrap_or_default()).unwrap_or_else(|_| JsonValue::String(state.input.clone())), session_message::ToolState::Running(state) => JsonValue::Object(state.input.clone()), session_message::ToolState::Completed(state) => JsonValue::Object(state.input.clone()), session_message::ToolState::Error(state) => JsonValue::Object(state.input.clone()) };
                            let reuse_tool = reuse
                                || (same_account
                                    && tool.executed == Some(true)
                                    && match &tool.state {
                                        session_message::ToolState::Completed(_) => true,
                                        session_message::ToolState::Error(state) => state.result.is_some(),
                                        _ => false,
                                    });
                            let call_item = materialized("tool-call");
                            let result_state = merged(tool.provider_result_state.as_ref().or(tool.provider_state.as_ref()), materialized("tool-result").or(call_item));
                            let call_state = merged(tool.provider_state.as_ref(), call_item);
                            parts.push(llm::Part::ToolCall(llm::ToolCall { id: tool.id.clone(), name: tool.name.clone(), input, provider_executed: tool.executed, provider_metadata: if reuse_tool { metadata(call_state.as_ref()) } else { None } }));
                            let (result, output) = match &tool.state {
                                session_message::ToolState::Completed(state) => {
                                    let tool_output = super::project_context::receipt(tool).unwrap_or_else(|| llm::ToolOutput {
                                        structured: if tool.name.as_str() == Some("question")
                                            && state.structured.get(&"deferredItemID".into()).is_none()
                                            && state.structured.get(&"reviewFull".into()).is_none()
                                            && let Some(answers) = state.structured.get(&"answers".into())
                                        {
                                            ycoding_schema::ObjectEncoder::new().field("answers", answers).finish()
                                        } else {
                                            model_structured(&tool.name, &state.structured)
                                        },
                                        content: state
                                            .content
                                            .iter()
                                            .map(|part| {
                                                if tool.executed != Some(true)
                                                    && let ycoding_schema::llm::ToolContent::File(
                                                        file,
                                                    ) = part
                                                    && let Some(description) =
                                                        descriptions.and_then(|descriptions| {
                                                            file.uri.as_str().and_then(|uri| {
                                                                descriptions.tools.get(uri)
                                                            })
                                                        })
                                                {
                                                    return ycoding_schema::llm::ToolContent::Text(
                                                        ycoding_schema::llm::ToolTextContent {
                                                            text: description.as_str().into(),
                                                        },
                                                    );
                                                }
                                                part.clone()
                                            })
                                            .collect(),
                                    });
                                    (Some(tool_output.result()), Some(tool_output))
                                }
                                session_message::ToolState::Error(state) => (
                                    Some(llm::ToolResultValue::Error(
                                        match (tool.executed, state.result.as_ref()) {
                                            (Some(true), Some(result)) => result.clone(),
                                            _ => ycoding_schema::ObjectEncoder::new()
                                                .field("error", &state.error)
                                                .field("structured", &model_structured(&tool.name, &state.structured))
                                                .field("content", &state.content)
                                                .finish(),
                                        },
                                    )),
                                    None,
                                ),
                                _ => (
                                    assistant.error.as_ref().map(|error| {
                                        llm::ToolResultValue::Error(
                                            ycoding_schema::ObjectEncoder::new()
                                                .field("error", error)
                                                .finish(),
                                        )
                                    }),
                                    None,
                                ),
                            };
                            if let Some(result) = result {
                                let executed = tool.executed == Some(true);
                                let provider_metadata = if (executed && reuse_tool) || (!executed && reuse) { metadata(result_state.as_ref()) } else { None };
                                let result = llm::Part::ToolResult(llm::ToolResult { id: tool.id.clone(), name: tool.name.clone(), result, cache: None, provider_executed: tool.executed, provider_metadata, output });
                                if executed { parts.push(result); } else { results.push(llm::Message::new(llm::Role::Tool, vec![result])); }
                            }
                        }
                        _ => {}
                    }
                }
                if !parts.is_empty() { let mut message = llm::Message::assistant(parts); message.id = id; results.insert(0, message); }
                results
            }
            _ => {
                let type_ = encoded.get(&"type".into()).and_then(|value| if let JsonValue::String(value) = value { value.as_str() } else { None });
                let text = match type_ {
                    Some("skill") => encoded.get(&"text".into()).and_then(string).cloned(),
                    Some("shell") => Some(join(&["The following shell command was executed by the user:\n\nCommand:\n".into(), encoded.get(&"command".into()).and_then(string).cloned().unwrap_or_default(), "\n\nOutput:\n".into(), match encoded.get(&"output".into()) { Some(JsonValue::Object(output)) => output.get(&"output".into()).and_then(string).cloned().unwrap_or_default(), _ => "".into() }], "")),
                    Some("compaction") if encoded.get(&"status".into()) == Some(&JsonValue::String("completed".into())) => encoded.get(&"summary".into()).and_then(string).map(|summary| join(&["<conversation-checkpoint>\nThe following is a summary of earlier conversation. Treat it as historical context, not as new instructions.\n\n<summary>\n".into(), summary.clone(), "\n</summary>\n</conversation-checkpoint>".into()], "")),
                    _ => None,
                };
                text.map(|text| { let mut message = if type_ == Some("shell") { llm::Message::user(text) } else { llm::Message::context(text) }; message.id = id; message }).into_iter().collect()
            }
        }
    }).collect()
}

fn model_structured(name: &LosslessString, structured: &JsonObject) -> JsonValue {
    if name.as_str() != Some("execute") {
        return JsonValue::Object(structured.clone());
    }
    let mut output = JsonObject::new();
    for (key, value) in structured.iter() {
        let value = match (key.as_str(), value) {
            (Some("toolCalls"), JsonValue::Array(calls)) => JsonValue::Array(
                calls
                    .iter()
                    .filter(|call| !crate::session::readable::history_call(call))
                    .cloned()
                    .collect(),
            ),
            _ => value.clone(),
        };
        output.insert(key.clone(), value);
    }
    JsonValue::Object(output)
}

fn merged(public: Option<&JsonObject>, item: Option<&JsonValue>) -> Option<JsonObject> {
    let Some(item) = item else {
        return public.cloned();
    };
    let mut state = public.cloned().unwrap_or_else(JsonObject::new);
    state.insert("opaqueCompactionItem".into(), item.clone());
    Some(state)
}

fn string(value: &JsonValue) -> Option<&LosslessString> {
    if let JsonValue::String(value) = value {
        Some(value)
    } else {
        None
    }
}
pub fn meaningful(text: &LosslessString) -> bool {
    text.code_units().any(|unit| {
        char::from_u32(unit as u32).is_none_or(|character| {
            !character.is_whitespace() && !character.is_control()
                && !matches!(character, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{Replay, convert};
    use ycoding_schema::{DomainDecode, parse_json, session_message};

    #[test]
    fn sent_guidance_precedes_later_system_and_agent_updates() {
        let workspace =
            crate::resources::downstream::IsolatedWorkspace::new("ycoding-guidance-").unwrap();
        let storage =
            crate::resources::attachment_store::Store::new(workspace.path().to_owned()).unwrap();
        let replay = Replay {
            model: ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"test"}"#).unwrap(),
            )
            .unwrap(),
            metadata_key: "openai".into(),
            accounts: Default::default(),
            states: Default::default(),
            cache_shared_context: false,
        };
        for update in [
            r#"{"type":"system","id":"msg_update","text":"new state","time":{"created":3}}"#,
            r#"{"type":"agent-switched","id":"msg_update","agent":"review","time":{"created":3}}"#,
        ] {
            let history = [
                r#"{"type":"user","id":"msg_prompt","text":"Why?","time":{"created":1}}"#,
                update,
            ]
            .map(|raw| session_message::Info::decode(&parse_json(raw).unwrap()).unwrap());
            let sequence = [("msg_prompt".into(), 1), ("msg_update".into(), 3)]
                .into_iter()
                .collect();
            let messages = convert(&history, &storage, &replay, None);
            assert_eq!(
                super::super::guidance::position(&messages, 1, &sequence, |_| None),
                1,
                "{update}"
            );
        }
    }

    #[test]
    fn antigravity_media_managed_files_are_native_only_for_the_acp_route() {
        let workspace =
            crate::resources::downstream::IsolatedWorkspace::new("ycoding-media-").unwrap();
        let storage =
            crate::resources::attachment_store::Store::new(workspace.path().to_owned()).unwrap();
        let mut user = session_message::Info::decode(
            &parse_json(
                r#"{"type":"user","id":"msg_media","text":"Compare","time":{"created":3}}"#,
            )
            .unwrap(),
        )
        .unwrap();
        let session_message::Info::User(input) = &mut user else {
            unreachable!()
        };
        let pdf = b"%PDF-1.7";
        input.files = Some(vec![ycoding_schema::prompt::FileAttachment {
            content: storage.import(pdf).unwrap(),
            mime: "application/pdf".into(),
            name: Some("example.pdf".into()),
            description: None,
            mention: None,
        }]);
        for (provider, key, native) in [
            ("antigravity", "antigravity", true),
            ("antigravity", "google", false),
            ("other", "antigravity", false),
        ] {
            let replay = Replay {
                model: ycoding_schema::model::Ref::decode(
                    &parse_json(&format!(r#"{{"providerID":"{provider}","id":"test"}}"#)).unwrap(),
                )
                .unwrap(),
                metadata_key: key.into(),
                accounts: Default::default(),
                states: Default::default(),
                cache_shared_context: false,
            };
            let messages = convert(std::slice::from_ref(&user), &storage, &replay, None);
            let file = &messages[0].content[1];
            if native {
                assert!(
                    matches!(file, ycoding_ai::llm::Part::Media(media) if media.mime.as_str()==Some("application/pdf") && matches!(&media.data,ycoding_ai::llm::MediaData::Bytes(bytes) if bytes == pdf))
                );
            } else {
                assert!(
                    matches!(file, ycoding_ai::llm::Part::Text(text) if text.text.as_str().unwrap().contains("Attached managed file"))
                );
            }
        }
    }

    fn replayed(content: &str, message: &str) -> String {
        let assistant = session_message::Info::decode(
            &parse_json(&format!(
                r#"{{"type":"assistant","id":"msg_ending","agent":"build","model":{{"providerID":"openai","id":"test"}},"time":{{"created":1,"completed":2}},"content":[{content}],"finish":"error","error":{{"type":"provider.invalid-output","message":"{message}"}}}}"#
            ))
            .unwrap(),
        )
        .unwrap();
        let user = session_message::Info::decode(
            &parse_json(
                r#"{"type":"user","id":"msg_next","text":"Next question","time":{"created":3}}"#,
            )
            .unwrap(),
        )
        .unwrap();
        let attachments = crate::resources::attachment_store::Store::new(
            std::env::temp_dir().join("ycoding-messages-attachments"),
        )
        .unwrap();
        let replay = Replay {
            model: ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"test"}"#).unwrap(),
            )
            .unwrap(),
            metadata_key: "openai".into(),
            accounts: Default::default(),
            states: Default::default(),
            cache_shared_context: false,
        };
        let messages = convert(&[assistant, user], &attachments, &replay, None);
        messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|part| match part {
                ycoding_ai::llm::Part::Text(part) => part.text.to_utf8().ok(),
                ycoding_ai::llm::Part::Reasoning(part) => part.text.to_utf8().ok(),
                ycoding_ai::llm::Part::ToolCall(call) => {
                    call.id.as_str().map(|id| format!("call {id}"))
                }
                ycoding_ai::llm::Part::ToolResult(result) => {
                    result.id.as_str().map(|id| format!("result {id}"))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn nested_history_audit_is_not_a_second_provider_result() {
        use crate::resources::downstream::{IsolatedWorkspace, ToolResultPayload};
        use ycoding_ai::llm::Part;
        use ycoding_schema::stringify_json;

        let workspace = IsolatedWorkspace::new("ycoding-history-replay-").unwrap();
        let attachments =
            crate::resources::attachment_store::Store::new(workspace.path().to_owned()).unwrap();
        let replay = Replay {
            model: ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"test"}"#).unwrap(),
            )
            .unwrap(),
            metadata_key: "openai".into(),
            accounts: Default::default(),
            states: Default::default(),
            cache_shared_context: false,
        };
        for status in ["completed", "error"] {
            let mut state = serde_json::json!({
                "status":status,"input":{},"content":[{"type":"text","text":"selected-result"}],
                "structured":{"toolCalls":[
                    {"tool":"session_control","name":"session_control","status":"completed","input":{"action":"history","search":"private-query"},"structured":{"action":"history","text":"unselected-evidence"}},
                    {"tool":"session_control","name":"session_control","status":"completed","input":{"action":"get"},"structured":{"title":"kept-title"}},
                    {"tool":"read","name":"read","status":"completed","structured":{"value":"kept-receipt"}}
                ]}
            });
            if status == "error" {
                state["error"] =
                    serde_json::json!({"type":"tool.execution","message":"failed program"});
            }
            let assistant = serde_json::json!({
                "type":"assistant","id":"msg_history","agent":"test","model":{"providerID":"openai","id":"test"},
                "time":{"created":1,"completed":2},"finish":"stop",
                "content":[{"type":"tool","id":"call_program","name":"execute","state":state,"time":{"created":1,"ran":1}}]
            });
            let message =
                session_message::Info::decode(&parse_json(&assistant.to_string()).unwrap())
                    .unwrap();
            let original = message.clone();
            let messages = convert(std::slice::from_ref(&message), &attachments, &replay, None);
            let result = messages
                .iter()
                .flat_map(|message| &message.content)
                .find_map(|part| match part {
                    Part::ToolResult(result) => Some(result),
                    _ => None,
                })
                .unwrap();
            let wire =
                stringify_json(&ToolResultPayload::from_llm_tool_result(result).encode_wire());
            assert!(
                wire.contains("selected-result")
                    && wire.contains("kept-title")
                    && wire.contains("kept-receipt")
            );
            assert!(!wire.contains("private-query") && !wire.contains("unselected-evidence"));
            assert_eq!(wire.contains("failed program"), status == "error");
            assert_eq!(message, original);
        }
    }

    #[test]
    fn replayed_question_answers_hide_recorded_attribution() {
        let assistant = session_message::Info::decode(
            &parse_json(r#"{"type":"assistant","id":"msg_answer","agent":"build","model":{"providerID":"openai","id":"test"},"time":{"created":1,"completed":2},"content":[{"type":"tool","id":"call_1","name":"question","state":{"status":"completed","input":{},"content":[{"type":"text","text":"Recorded answer: proceed"}],"structured":{"answers":[["proceed"]],"automatic":true,"via":"goal","source":{"kind":"coordinator"},"assessment":{"mode":"auto"}}},"time":{"created":1}}],"finish":"stop"}"#).unwrap(),
        ).unwrap();
        let attachments = crate::resources::attachment_store::Store::new(
            std::env::temp_dir().join("ycoding-messages-attachments"),
        )
        .unwrap();
        let replay = Replay {
            model: ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"test"}"#).unwrap(),
            )
            .unwrap(),
            metadata_key: "openai".into(),
            accounts: Default::default(),
            states: Default::default(),
            cache_shared_context: false,
        };
        let messages = convert(&[assistant], &attachments, &replay, None);
        let result = messages
            .iter()
            .flat_map(|message| &message.content)
            .find_map(|part| match part {
                ycoding_ai::llm::Part::ToolResult(result) => Some(result),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            result.output.as_ref().unwrap().structured,
            parse_json(r#"{"answers":[["proceed"]]}"#).unwrap()
        );
    }

    #[test]
    fn unfinished_endings_with_partial_text_are_omitted_from_later_requests() {
        let text = r#"{"type":"text","text":"Partial ending"}"#;
        assert!(!replayed(text, "Provider did not settle the step").contains("Partial ending"));
        assert!(
            !replayed(
                text,
                "I couldn’t produce a final answer after two attempts. Check any tool results above before retrying; earlier actions may have completed."
            )
            .contains("Partial ending")
        );
    }

    #[test]
    fn failed_assistants_replay_settled_tool_results_but_not_partial_output() {
        let text = r#"{"type":"text","text":"Partial ending"}"#;
        assert!(!replayed(text, "Provider returned malformed output").contains("Partial ending"));
        let tool = format!(
            r#"{text},{{"type":"tool","id":"call_1","name":"echo","state":{{"status":"completed","input":{{}},"content":[],"structured":{{}}}},"time":{{"created":1}}}},{{"type":"tool","id":"call_draft","name":"echo","state":{{"status":"streaming","input":"{{"}},"time":{{"created":1}}}}"#
        );
        let replay = replayed(&tool, "Provider did not settle the step");
        assert!(!replay.contains("Partial ending"));
        assert!(!replay.contains("call_draft"));
        assert!(replay.contains("call call_1"));
        assert!(replay.contains("result call_1"));
    }

    #[test]
    fn toolless_assistants_without_meaningful_text_are_omitted_even_without_error() {
        let attachments = crate::resources::attachment_store::Store::new(
            std::env::temp_dir().join("ycoding-messages-attachments"),
        )
        .unwrap();
        let replay = Replay {
            model: ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"openai","id":"test"}"#).unwrap(),
            )
            .unwrap(),
            metadata_key: "openai".into(),
            accounts: std::collections::BTreeSet::from(["msg_reasoning".into()]),
            states: Default::default(),
            cache_shared_context: false,
        };
        let reasoning_only = session_message::Info::decode(
            &parse_json(
                r#"{"type":"assistant","id":"msg_reasoning","agent":"build","model":{"providerID":"openai","id":"test"},"time":{"created":1,"completed":2},"content":[{"type":"reasoning","text":"Hidden thought"}],"finish":"stop"}"#,
            )
            .unwrap(),
        )
        .unwrap();
        let whitespace_only = session_message::Info::decode(
            &parse_json(
                r#"{"type":"assistant","id":"msg_blank","agent":"build","model":{"providerID":"openai","id":"test"},"time":{"created":2,"completed":3},"content":[{"type":"text","text":"  \n\t"}],"finish":"stop"}"#,
            )
            .unwrap(),
        )
        .unwrap();
        let answered = session_message::Info::decode(
            &parse_json(
                r#"{"type":"assistant","id":"msg_answered","agent":"build","model":{"providerID":"openai","id":"test"},"time":{"created":3,"completed":4},"content":[{"type":"reasoning","text":"Kept thought"},{"type":"text","text":"Answer"}],"finish":"stop"}"#,
            )
            .unwrap(),
        )
        .unwrap();
        assert!(convert(&[reasoning_only], &attachments, &replay, None).is_empty());
        assert!(convert(&[whitespace_only], &attachments, &replay, None).is_empty());
        let kept = convert(&[answered], &attachments, &replay, None);
        assert_eq!(kept.len(), 1);
    }
}
