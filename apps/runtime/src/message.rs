use crate::convert::{json_to_value, wire};
use ycoding_core::ycoding_schema::{DomainEncode, JsonValue, LosslessString, session_message};
use ycoding_core::ycoding_store::session::{AdmissionReceipt, Pending};
use ycoding_protocol::v5;

#[derive(Debug)]
pub struct Unrepresentable(pub &'static str);

type R<T> = Result<T, Unrepresentable>;

#[derive(Clone, Copy)]
pub(crate) struct J<'a>(pub(crate) &'a JsonValue);

impl<'a> J<'a> {
    pub(crate) fn opt(self, key: &str) -> Option<J<'a>> {
        let JsonValue::Object(object) = self.0 else {
            return None;
        };
        object.get(&LosslessString::from(key)).map(J)
    }

    pub(crate) fn field(self, key: &'static str) -> R<J<'a>> {
        self.opt(key).ok_or(Unrepresentable(key))
    }

    pub(crate) fn text(self) -> R<v5::LosslessString> {
        match self.0 {
            JsonValue::String(text) => Ok(wire(text)),
            _ => Err(Unrepresentable("string")),
        }
    }

    pub(crate) fn number(self) -> R<f64> {
        match self.0 {
            JsonValue::Number(number) => Ok(*number),
            _ => Err(Unrepresentable("number")),
        }
    }

    pub(crate) fn count(self) -> R<u64> {
        let number = self.number()?;
        if number >= 0.0 && number.fract() == 0.0 && number <= 9_007_199_254_740_991.0 {
            return Ok(number as u64);
        }
        Err(Unrepresentable("count"))
    }

    pub(crate) fn boolean(self) -> R<bool> {
        match self.0 {
            JsonValue::Bool(value) => Ok(*value),
            _ => Err(Unrepresentable("boolean")),
        }
    }

    pub(crate) fn items(self) -> R<&'a [JsonValue]> {
        match self.0 {
            JsonValue::Array(items) => Ok(items),
            _ => Err(Unrepresentable("array")),
        }
    }
}

pub(crate) fn text(json: J, key: &'static str) -> R<v5::LosslessString> {
    json.field(key)?.text()
}

pub(crate) fn opt_text(json: J, key: &str) -> R<Option<v5::LosslessString>> {
    json.opt(key).map(J::text).transpose()
}

pub(crate) fn number(json: J, key: &'static str) -> R<f64> {
    json.field(key)?.number()
}

pub(crate) fn opt_number(json: J, key: &str) -> R<Option<f64>> {
    json.opt(key).map(J::number).transpose()
}

pub(crate) fn count(json: J, key: &'static str) -> R<u64> {
    json.field(key)?.count()
}

pub(crate) fn opt_count(json: J, key: &str) -> R<Option<u64>> {
    json.opt(key).map(J::count).transpose()
}

pub(crate) fn literal(json: J, key: &'static str, table: &[(&str, i32)]) -> R<i32> {
    let JsonValue::String(value) = json.field(key)?.0 else {
        return Err(Unrepresentable(key));
    };
    table
        .iter()
        .find(|(name, _)| value.as_str() == Some(name))
        .map(|(_, number)| *number)
        .ok_or(Unrepresentable(key))
}

pub(crate) fn opt_literal(json: J, key: &'static str, table: &[(&str, i32)]) -> R<Option<i32>> {
    json.opt(key).map(|_| literal(json, key, table)).transpose()
}

pub(crate) fn object_entries<T>(
    value: J,
    make: impl Fn(v5::LosslessString, v5::Value) -> T,
) -> R<Vec<T>> {
    let JsonValue::Object(object) = value.0 else {
        return Err(Unrepresentable("object"));
    };
    Ok(object
        .iter()
        .map(|(key, value)| make(wire(key), json_to_value(value)))
        .collect())
}

macro_rules! entries {
    ($value:expr, $entry:ident) => {
        object_entries($value, |key, value| v5::$entry { key, value })?
    };
}

macro_rules! metadata {
    ($json:expr, $wrapper:ident, $entry:ident) => {
        match $json.opt("metadata") {
            Some(value) => Some(v5::$wrapper {
                entries: entries!(value, $entry),
            }),
            None => None,
        }
    };
}

const TRIGGER: &[(&str, i32)] = &[
    ("consider", 1),
    ("advised", 2),
    ("mandatory", 3),
    ("manual", 4),
];
const REASON: &[(&str, i32)] = &[("auto", 1), ("manual", 2)];

pub fn message(info: &session_message::Info) -> R<v5::SessionMessageInfo> {
    use session_message::Info;
    use v5::session_message_info::Kind;
    let value = info.encode();
    let json = J(&value);
    let kind = match info {
        Info::AgentSelected(_) => Kind::Value1(agent_selected(json)?),
        Info::ModelSelected(_) => Kind::Value2(model_selected(json)?),
        Info::User(_) => Kind::Value3(user(json)?),
        Info::Synthetic(_) => Kind::Value4(synthetic(json)?),
        Info::System(_) => Kind::Value5(system(json)?),
        Info::Skill(_) => Kind::Value6(skill(json)?),
        Info::Shell(_) => Kind::Value7(shell(json)?),
        Info::Assistant(_) => Kind::Value8(assistant(json)?),
        Info::Compaction(compaction) => Kind::Value9(compaction_message(compaction, json)?),
    };
    Ok(v5::SessionMessageInfo { kind: Some(kind) })
}

pub(crate) fn model_ref(json: J) -> R<v5::ModelRef> {
    Ok(v5::ModelRef {
        id: text(json, "id")?,
        provider_id: text(json, "providerID")?,
        variant: opt_text(json, "variant")?,
        profile: opt_text(json, "profile")?,
    })
}

pub(crate) fn tokens(json: J) -> R<v5::TokenUsageInfo> {
    let cache = json.field("cache")?;
    Ok(v5::TokenUsageInfo {
        input: number(json, "input")?,
        output: number(json, "output")?,
        reasoning: number(json, "reasoning")?,
        cache: v5::TokenUsageInfoCache {
            read: number(cache, "read")?,
            write: number(cache, "write")?,
        },
    })
}

pub(crate) fn structured_error(json: J) -> R<v5::SessionStructuredError> {
    Ok(v5::SessionStructuredError {
        r#type: text(json, "type")?,
        message: text(json, "message")?,
    })
}

fn mention(json: J) -> R<v5::PromptMention> {
    Ok(v5::PromptMention {
        start: number(json, "start")?,
        end: number(json, "end")?,
        text: text(json, "text")?,
    })
}

fn agent_attachment(json: J) -> R<v5::PromptAgentAttachment> {
    Ok(v5::PromptAgentAttachment {
        name: text(json, "name")?,
        mention: json.opt("mention").map(mention).transpose()?,
    })
}

fn file_attachment(json: J) -> R<v5::PromptFileAttachment> {
    let content = json.field("content")?;
    Ok(v5::PromptFileAttachment {
        content: v5::PromptManagedAttachmentContent {
            r#type: 1,
            digest: text(content, "digest")?,
            bytes: count(content, "bytes")?,
            path: text(content, "path")?,
        },
        mime: text(json, "mime")?,
        name: opt_text(json, "name")?,
        description: opt_text(json, "description")?,
        mention: json.opt("mention").map(mention).transpose()?,
    })
}

fn files(json: J) -> R<Vec<v5::PromptFileAttachment>> {
    json.items()?
        .iter()
        .map(|item| file_attachment(J(item)))
        .collect()
}

fn agents(json: J) -> R<Vec<v5::PromptAgentAttachment>> {
    json.items()?
        .iter()
        .map(|item| agent_attachment(J(item)))
        .collect()
}

fn skill_deactivations(json: J) -> R<Vec<v5::SessionMessageSkillDeactivation>> {
    json.items()?
        .iter()
        .map(|item| {
            Ok(v5::SessionMessageSkillDeactivation {
                skill: text(J(item), "skill")?,
                reason: literal(J(item), "reason", &[("conflict_resolved", 1)])?,
            })
        })
        .collect()
}

fn agent_selected(json: J) -> R<v5::SessionMessageAgentSelected> {
    Ok(v5::SessionMessageAgentSelected {
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageAgentSelectedMetadata,
            SessionMessageAgentSelectedMetadataEntry
        ),
        time: v5::SessionMessageAgentSelectedTime {
            created: number(json.field("time")?, "created")?,
        },
        r#type: 1,
        agent: text(json, "agent")?,
    })
}

fn model_selected(json: J) -> R<v5::SessionMessageModelSelected> {
    Ok(v5::SessionMessageModelSelected {
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageModelSelectedMetadata,
            SessionMessageModelSelectedMetadataEntry
        ),
        time: v5::SessionMessageModelSelectedTime {
            created: number(json.field("time")?, "created")?,
        },
        r#type: 1,
        model: model_ref(json.field("model")?)?,
        previous: json.opt("previous").map(model_ref).transpose()?,
    })
}

fn user(json: J) -> R<v5::SessionMessageUser> {
    let time = json.field("time")?;
    Ok(v5::SessionMessageUser {
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageUserMetadata,
            SessionMessageUserMetadataEntry
        ),
        time: v5::SessionMessageUserTime {
            created: number(time, "created")?,
            consumed: opt_number(time, "consumed")?,
        },
        text: text(json, "text")?,
        files: json
            .opt("files")
            .map(files)
            .transpose()?
            .map(|items| v5::SessionMessageUserFiles { items }),
        agents: json
            .opt("agents")
            .map(agents)
            .transpose()?
            .map(|items| v5::SessionMessageUserAgents { items }),
        r#type: 1,
    })
}

fn synthetic(json: J) -> R<v5::SessionMessageSynthetic> {
    Ok(v5::SessionMessageSynthetic {
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageSyntheticMetadata,
            SessionMessageSyntheticMetadataEntry
        ),
        time: v5::SessionMessageSyntheticTime {
            created: number(json.field("time")?, "created")?,
        },
        text: text(json, "text")?,
        description: opt_text(json, "description")?,
        r#type: 1,
    })
}

fn system(json: J) -> R<v5::SessionMessageSystem> {
    Ok(v5::SessionMessageSystem {
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageSystemMetadata,
            SessionMessageSystemMetadataEntry
        ),
        time: v5::SessionMessageSystemTime {
            created: number(json.field("time")?, "created")?,
        },
        r#type: 1,
        text: text(json, "text")?,
    })
}

fn skill(json: J) -> R<v5::SessionMessageSkill> {
    let conflicts = json
        .opt("conflicts")
        .map(|conflicts| {
            let list = |key: &'static str| -> R<Vec<v5::LosslessString>> {
                conflicts
                    .field(key)?
                    .items()?
                    .iter()
                    .map(|item| J(item).text())
                    .collect()
            };
            Ok(v5::SkillConflicts {
                skills: v5::SkillConflictsSkills {
                    items: list("skills")?,
                },
                instructions: v5::SkillConflictsInstructions {
                    items: list("instructions")?,
                },
            })
        })
        .transpose()?;
    Ok(v5::SessionMessageSkill {
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageSkillMetadata,
            SessionMessageSkillMetadataEntry
        ),
        time: v5::SessionMessageSkillTime {
            created: number(json.field("time")?, "created")?,
        },
        r#type: 1,
        skill: text(json, "skill")?,
        name: text(json, "name")?,
        text: text(json, "text")?,
        directory: json
            .opt("directory")
            .map(|value| value.text())
            .transpose()?,
        conflicts,
        skill_deactivations: json
            .opt("skillDeactivations")
            .map(skill_deactivations)
            .transpose()?
            .map(|items| v5::SessionMessageSkillSkillDeactivations { items }),
    })
}

fn shell(json: J) -> R<v5::SessionMessageShell> {
    let time = json.field("time")?;
    Ok(v5::SessionMessageShell {
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageShellMetadata,
            SessionMessageShellMetadataEntry
        ),
        time: v5::SessionMessageShellTime {
            created: number(time, "created")?,
            completed: opt_number(time, "completed")?,
        },
        r#type: 1,
        shell_id: text(json, "shellID")?,
        command: text(json, "command")?,
        status: literal(
            json,
            "status",
            &[
                ("running", 1),
                ("exited", 2),
                ("timeout", 3),
                ("memory-limit", 4),
                ("killed", 5),
            ],
        )?,
        exit: opt_number(json, "exit")?,
        output: json
            .opt("output")
            .map(|output| {
                Ok(v5::SessionMessageShellOutput {
                    output: text(output, "output")?,
                    cursor: count(output, "cursor")?,
                    size: count(output, "size")?,
                    truncated: output.field("truncated")?.boolean()?,
                })
            })
            .transpose()?,
    })
}

pub(crate) fn provider_state(json: J) -> R<v5::SessionMessageProviderState> {
    Ok(v5::SessionMessageProviderState {
        entries: entries!(json, SessionMessageProviderStateEntry),
    })
}

fn tool_content(json: J) -> R<v5::LlmToolContent> {
    use v5::llm_tool_content::Kind;
    let kind = match literal(json, "type", &[("text", 1), ("file", 2)])? {
        1 => Kind::Value1(v5::ToolTextContent {
            r#type: 1,
            text: text(json, "text")?,
        }),
        _ => Kind::Value2(v5::ToolFileContent {
            r#type: 1,
            uri: text(json, "uri")?,
            mime: text(json, "mime")?,
            name: opt_text(json, "name")?,
        }),
    };
    Ok(v5::LlmToolContent { kind: Some(kind) })
}

pub(crate) fn tool_contents(json: J) -> R<Vec<v5::LlmToolContent>> {
    json.items()?
        .iter()
        .map(|item| tool_content(J(item)))
        .collect()
}

fn tool_state(json: J) -> R<v5::SessionMessageAssistantToolState> {
    use v5::session_message_assistant_tool_state::Kind;
    let result = json.opt("result").map(|result| json_to_value(result.0));
    let kind = match literal(
        json,
        "status",
        &[
            ("streaming", 1),
            ("running", 2),
            ("completed", 3),
            ("error", 4),
        ],
    )? {
        1 => Kind::Value1(v5::SessionMessageToolStateStreaming {
            status: 1,
            input: text(json, "input")?,
        }),
        2 => Kind::Value2(v5::SessionMessageToolStateRunning {
            status: 1,
            input: v5::SessionMessageToolStateRunningInput {
                entries: entries!(
                    json.field("input")?,
                    SessionMessageToolStateRunningInputEntry
                ),
            },
            structured: v5::SessionMessageToolStateRunningStructured {
                entries: entries!(
                    json.field("structured")?,
                    SessionMessageToolStateRunningStructuredEntry
                ),
            },
            content: v5::SessionMessageToolStateRunningContent {
                items: tool_contents(json.field("content")?)?,
            },
        }),
        3 => Kind::Value3(v5::SessionMessageToolStateCompleted {
            status: 1,
            input: v5::SessionMessageToolStateCompletedInput {
                entries: entries!(
                    json.field("input")?,
                    SessionMessageToolStateCompletedInputEntry
                ),
            },
            content: v5::SessionMessageToolStateCompletedContent {
                items: tool_contents(json.field("content")?)?,
            },
            structured: v5::SessionMessageToolStateCompletedStructured {
                entries: entries!(
                    json.field("structured")?,
                    SessionMessageToolStateCompletedStructuredEntry
                ),
            },
            result,
        }),
        _ => Kind::Value4(v5::SessionMessageToolStateError {
            status: 1,
            input: v5::SessionMessageToolStateErrorInput {
                entries: entries!(json.field("input")?, SessionMessageToolStateErrorInputEntry),
            },
            content: v5::SessionMessageToolStateErrorContent {
                items: tool_contents(json.field("content")?)?,
            },
            structured: v5::SessionMessageToolStateErrorStructured {
                entries: entries!(
                    json.field("structured")?,
                    SessionMessageToolStateErrorStructuredEntry
                ),
            },
            error: structured_error(json.field("error")?)?,
            result,
        }),
    };
    Ok(v5::SessionMessageAssistantToolState { kind: Some(kind) })
}

pub(crate) fn dots_context(json: J) -> R<v5::DotsCoordinationContext> {
    use prost::{Message, Name};
    let bytes = ycoding_protocol::domain_json::encode(
        &v5::DotsCoordinationContext::full_name(),
        &crate::convert::json_domain(json.0),
        1024 * 1024,
    )
    .map_err(|_| Unrepresentable("dots"))?;
    v5::DotsCoordinationContext::decode(bytes.as_slice()).map_err(|_| Unrepresentable("dots"))
}

pub(crate) fn text_breaks(json: J) -> R<Vec<v5::SessionMessageAssistantTextBreak>> {
    json.items()?
        .iter()
        .map(|item| {
            let item = J(item);
            Ok(v5::SessionMessageAssistantTextBreak {
                offset: count(item, "offset")?,
                after: text(item, "after")?,
            })
        })
        .collect()
}

pub(crate) fn coordination_escalation(json: J) -> R<v5::CoordinationEscalation> {
    Ok(v5::CoordinationEscalation {
        reasons: v5::CoordinationEscalationReasons {
            items: json
                .field("reasons")?
                .items()?
                .iter()
                .map(|reason| {
                    let reason = J(reason);
                    Ok(v5::CoordinationEscalationReason {
                        session_id: text(reason, "sessionID")?,
                        reason: text(reason, "reason")?,
                    })
                })
                .collect::<R<_>>()?,
        },
    })
}

fn assistant_item(json: J) -> R<v5::SessionMessageAssistantContentItem> {
    use v5::session_message_assistant_content_item::Kind;
    let kind = match literal(json, "type", &[("text", 1), ("reasoning", 2), ("tool", 3)])? {
        1 => Kind::Value1(v5::SessionMessageAssistantText {
            r#type: 1,
            text: text(json, "text")?,
            phase: opt_literal(json, "phase", &[("commentary", 1), ("final_answer", 2)])?,
            breaks: json
                .opt("breaks")
                .map(|breaks| {
                    text_breaks(breaks).map(|items| v5::SessionMessageAssistantTextBreaks { items })
                })
                .transpose()?,
            time: json
                .opt("time")
                .map(|time| {
                    Ok(v5::SessionMessageAssistantTextTime {
                        created: number(time, "created")?,
                        completed: opt_number(time, "completed")?,
                    })
                })
                .transpose()?,
        }),
        2 => Kind::Value2(v5::SessionMessageAssistantReasoning {
            r#type: 1,
            text: text(json, "text")?,
            state: json.opt("state").map(provider_state).transpose()?,
            time: json
                .opt("time")
                .map(|time| {
                    Ok(v5::SessionMessageAssistantReasoningTime {
                        created: number(time, "created")?,
                        completed: opt_number(time, "completed")?,
                    })
                })
                .transpose()?,
        }),
        _ => {
            let time = json.field("time")?;
            Kind::Value3(v5::SessionMessageAssistantTool {
                r#type: 1,
                id: text(json, "id")?,
                name: text(json, "name")?,
                executed: json.opt("executed").map(J::boolean).transpose()?,
                provider_state: json.opt("providerState").map(provider_state).transpose()?,
                provider_result_state: json
                    .opt("providerResultState")
                    .map(provider_state)
                    .transpose()?,
                state: tool_state(json.field("state")?)?,
                time: v5::SessionMessageAssistantToolTime {
                    created: number(time, "created")?,
                    ran: opt_number(time, "ran")?,
                    completed: opt_number(time, "completed")?,
                },
            })
        }
    };
    Ok(v5::SessionMessageAssistantContentItem { kind: Some(kind) })
}

fn assistant(json: J) -> R<v5::SessionMessageAssistant> {
    let time = json.field("time")?;
    let mut metadata = metadata!(
        json,
        SessionMessageAssistantMetadata,
        SessionMessageAssistantMetadataEntry
    );
    if let Some(used) = json
        .opt("diagnostics")
        .and_then(|details| details.opt("contextUsed"))
    {
        let entries = &mut metadata.get_or_insert_with(Default::default).entries;
        let key = wire(&"ycoding.contextUsed".into());
        entries.retain(|entry| entry.key != key);
        entries.push(v5::SessionMessageAssistantMetadataEntry {
            key,
            value: json_to_value(used.0),
        });
    }
    Ok(v5::SessionMessageAssistant {
        id: text(json, "id")?,
        metadata,
        time: v5::SessionMessageAssistantTime {
            created: number(time, "created")?,
            completed: opt_number(time, "completed")?,
        },
        r#type: 1,
        agent: text(json, "agent")?,
        model: model_ref(json.field("model")?)?,
        content: v5::SessionMessageAssistantContent {
            items: json
                .field("content")?
                .items()?
                .iter()
                .map(|item| assistant_item(J(item)))
                .collect::<R<_>>()?,
        },
        skill_deactivations: json
            .opt("skillDeactivations")
            .map(skill_deactivations)
            .transpose()?
            .map(|items| v5::SessionMessageAssistantSkillDeactivations { items }),
        snapshot: json
            .opt("snapshot")
            .map(|snapshot| {
                Ok(v5::SessionMessageAssistantSnapshot {
                    start: opt_text(snapshot, "start")?,
                    end: opt_text(snapshot, "end")?,
                    unavailable: opt_text(snapshot, "unavailable")?,
                    files: snapshot
                        .opt("files")
                        .map(|files| {
                            files
                                .items()?
                                .iter()
                                .map(|item| J(item).text())
                                .collect::<R<_>>()
                                .map(|items| v5::SessionMessageAssistantSnapshotFiles { items })
                        })
                        .transpose()?,
                })
            })
            .transpose()?,
        finish: opt_literal(
            json,
            "finish",
            &[
                ("stop", 1),
                ("length", 2),
                ("tool-calls", 3),
                ("content-filter", 4),
                ("error", 5),
                ("unknown", 6),
            ],
        )?,
        cost: opt_number(json, "cost")?,
        tokens: json.opt("tokens").map(tokens).transpose()?,
        diagnostics: json.opt("diagnostics").map(diagnostics).transpose()?,
        error: json.opt("error").map(structured_error).transpose()?,
        retry: json
            .opt("retry")
            .map(|retry| {
                Ok(v5::SessionMessageAssistantRetry {
                    attempt: count(retry, "attempt")?,
                    at: number(retry, "at")?,
                    error: structured_error(retry.field("error")?)?,
                })
            })
            .transpose()?,
        reroutes: json
            .opt("reroutes")
            .map(|reroutes| {
                reroutes
                    .items()?
                    .iter()
                    .map(|reroute| {
                        let reroute = J(reroute);
                        Ok(v5::SessionMessageAssistantReroute {
                            from: model_ref(reroute.field("from")?)?,
                            model: model_ref(reroute.field("model")?)?,
                            error: structured_error(reroute.field("error")?)?,
                        })
                    })
                    .collect::<R<_>>()
                    .map(|items| v5::SessionMessageAssistantReroutes { items })
            })
            .transpose()?,
        rating: opt_literal(json, "rating", &[("up", 1), ("down", 2)])?,
    })
}

fn diagnostics(json: J) -> R<v5::SessionMessageAssistantDiagnostics> {
    Ok(v5::SessionMessageAssistantDiagnostics {
        context_limit: opt_count(json, "contextLimit")?,
        context_breakdown: json
            .opt("contextBreakdown")
            .map(|breakdown| {
                Ok(v5::SessionContextBreakdown {
                    system: count(breakdown, "system")?,
                    tools: count(breakdown, "tools")?,
                    user: count(breakdown, "user")?,
                    assistant: count(breakdown, "assistant")?,
                    reasoning: count(breakdown, "reasoning")?,
                    tool_calls: count(breakdown, "toolCalls")?,
                    other: count(breakdown, "other")?,
                })
            })
            .transpose()?,
        provider_cache: json
            .opt("providerCache")
            .map(|cache| {
                Ok(v5::SessionProviderCacheDiagnostics {
                    mechanism: literal(
                        cache,
                        "mechanism",
                        &[
                            ("openai-prefix-cache", 1),
                            ("openrouter-cache-control", 2),
                            ("anthropic-cache-control", 3),
                            ("bedrock-cache-point", 4),
                            ("gemini-prefix-cache", 5),
                            ("provider-reported", 6),
                            ("none", 7),
                        ],
                    )?,
                    read_reported: cache.field("readReported")?.boolean()?,
                    write_reported: cache.field("writeReported")?.boolean()?,
                })
            })
            .transpose()?,
    })
}

fn pressure(json: J) -> R<Option<v5::SessionCompactionPressure>> {
    json.opt("pressure")
        .map(|pressure| {
            Ok(v5::SessionCompactionPressure {
                estimated_input_tokens: count(pressure, "estimatedInputTokens")?,
                safe_input_tokens: count(pressure, "safeInputTokens")?,
            })
        })
        .transpose()
}

fn compaction_time(json: J) -> R<f64> {
    number(json.field("time")?, "created")
}

fn compaction_message(
    domain: &session_message::Compaction,
    json: J,
) -> R<v5::SessionMessageCompaction> {
    use session_message::Compaction as C;
    use v5::{
        session_message_compaction::Kind, session_message_compaction_value2 as running,
        session_message_compaction_value3 as completed,
        session_message_compaction_value4 as failed,
    };
    let kind = match domain {
        C::Pending(_) => Kind::Value1(compaction_pending(json)?),
        C::RunningV1(_) => Kind::Value2(v5::SessionMessageCompactionValue2 {
            kind: Some(running::Kind::Value1(compaction_running_v1(json)?)),
        }),
        C::Running(_) => Kind::Value2(v5::SessionMessageCompactionValue2 {
            kind: Some(running::Kind::Value2(compaction_running(json)?)),
        }),
        C::CompletedV1(_) => Kind::Value3(v5::SessionMessageCompactionValue3 {
            kind: Some(completed::Kind::Value1(compaction_completed_v1(json)?)),
        }),
        C::Completed(_) => Kind::Value3(v5::SessionMessageCompactionValue3 {
            kind: Some(completed::Kind::Value2(compaction_completed(json)?)),
        }),
        C::FailedV1(_) => Kind::Value4(v5::SessionMessageCompactionValue4 {
            kind: Some(failed::Kind::Value1(compaction_failed_v1(json)?)),
        }),
        C::Failed(_) => Kind::Value4(v5::SessionMessageCompactionValue4 {
            kind: Some(failed::Kind::Value2(compaction_failed(json)?)),
        }),
    };
    Ok(v5::SessionMessageCompaction { kind: Some(kind) })
}

fn compaction_pending(json: J) -> R<v5::SessionMessageCompactionPending> {
    Ok(v5::SessionMessageCompactionPending {
        r#type: 1,
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageCompactionPendingMetadata,
            SessionMessageCompactionPendingMetadataEntry
        ),
        time: v5::SessionMessageCompactionPendingTime {
            created: compaction_time(json)?,
        },
        job_id: text(json, "jobID")?,
        trigger: literal(json, "trigger", TRIGGER)?,
        pressure: pressure(json)?,
        status: 1,
        summary: opt_text(json, "summary")?,
        recent: opt_text(json, "recent")?,
    })
}

fn compaction_running_v1(json: J) -> R<v5::SessionMessageCompactionRunningV1> {
    Ok(v5::SessionMessageCompactionRunningV1 {
        r#type: 1,
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageCompactionRunningV1Metadata,
            SessionMessageCompactionRunningV1MetadataEntry
        ),
        time: v5::SessionMessageCompactionRunningV1Time {
            created: compaction_time(json)?,
        },
        reason: literal(json, "reason", REASON)?,
        status: 1,
        summary: text(json, "summary")?,
        recent: text(json, "recent")?,
    })
}

fn compaction_running(json: J) -> R<v5::SessionMessageCompactionRunning> {
    Ok(v5::SessionMessageCompactionRunning {
        r#type: 1,
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageCompactionRunningMetadata,
            SessionMessageCompactionRunningMetadataEntry
        ),
        time: v5::SessionMessageCompactionRunningTime {
            created: compaction_time(json)?,
        },
        job_id: text(json, "jobID")?,
        trigger: literal(json, "trigger", TRIGGER)?,
        pressure: pressure(json)?,
        status: 1,
        summary: opt_text(json, "summary")?,
        recent: opt_text(json, "recent")?,
    })
}

fn compaction_completed_v1(json: J) -> R<v5::SessionMessageCompactionCompletedV1> {
    Ok(v5::SessionMessageCompactionCompletedV1 {
        r#type: 1,
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageCompactionCompletedV1Metadata,
            SessionMessageCompactionCompletedV1MetadataEntry
        ),
        time: v5::SessionMessageCompactionCompletedV1Time {
            created: compaction_time(json)?,
        },
        reason: literal(json, "reason", REASON)?,
        status: 1,
        summary: text(json, "summary")?,
        recent: text(json, "recent")?,
        messages: opt_count(json, "messages")?,
        tokens: json.opt("tokens").map(tokens).transpose()?,
    })
}

fn compaction_completed(json: J) -> R<v5::SessionMessageCompactionCompleted> {
    let boundary = json.field("boundary")?;
    let metrics = json.field("metrics")?;
    Ok(v5::SessionMessageCompactionCompleted {
        r#type: 1,
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageCompactionCompletedMetadata,
            SessionMessageCompactionCompletedMetadataEntry
        ),
        time: v5::SessionMessageCompactionCompletedTime {
            created: compaction_time(json)?,
        },
        job_id: text(json, "jobID")?,
        trigger: literal(json, "trigger", TRIGGER)?,
        pressure: pressure(json)?,
        status: 1,
        revision: count(json, "revision")?,
        boundary: v5::SessionCompactionBoundary {
            message_id: text(boundary, "messageID")?,
            seq: count(boundary, "seq")?,
        },
        metrics: v5::SessionCompactionMetrics {
            excluded_messages: count(metrics, "excludedMessages")?,
            excluded_parts: count(metrics, "excludedParts")?,
            input_tokens: count(metrics, "inputTokens")?,
            retained_tokens: count(metrics, "retainedTokens")?,
        },
        summary: opt_text(json, "summary")?,
        recent: opt_text(json, "recent")?,
    })
}

fn compaction_failed_v1(json: J) -> R<v5::SessionMessageCompactionFailedV1> {
    Ok(v5::SessionMessageCompactionFailedV1 {
        r#type: 1,
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageCompactionFailedV1Metadata,
            SessionMessageCompactionFailedV1MetadataEntry
        ),
        time: v5::SessionMessageCompactionFailedV1Time {
            created: compaction_time(json)?,
        },
        reason: literal(json, "reason", REASON)?,
        status: 1,
        error: structured_error(json.field("error")?)?,
    })
}

fn compaction_failed(json: J) -> R<v5::SessionMessageCompactionFailed> {
    Ok(v5::SessionMessageCompactionFailed {
        r#type: 1,
        id: text(json, "id")?,
        metadata: metadata!(
            json,
            SessionMessageCompactionFailedMetadata,
            SessionMessageCompactionFailedMetadataEntry
        ),
        time: v5::SessionMessageCompactionFailedTime {
            created: compaction_time(json)?,
        },
        job_id: text(json, "jobID")?,
        trigger: literal(json, "trigger", TRIGGER)?,
        pressure: pressure(json)?,
        status: 1,
        code: literal(
            json,
            "code",
            &[
                ("cancelled", 1),
                ("superseded", 2),
                ("invalid_manifest", 3),
                ("protected_state_changed", 4),
                ("context_limit_unresolved", 5),
                ("migration_failed", 6),
                ("provider_failed", 7),
            ],
        )?,
        error: structured_error(json.field("error")?)?,
        summary: opt_text(json, "summary")?,
        recent: opt_text(json, "recent")?,
    })
}

pub(crate) fn delivery(value: Option<&str>) -> R<i32> {
    match value {
        Some("steer") => Ok(1),
        Some("queue") => Ok(2),
        _ => Err(Unrepresentable("delivery")),
    }
}

pub(crate) fn user_data(data: &JsonValue) -> R<v5::SessionPendingUserData> {
    let data = J(data);
    Ok(v5::SessionPendingUserData {
        text: text(data, "text")?,
        files: data
            .opt("files")
            .map(files)
            .transpose()?
            .map(|items| v5::SessionPendingUserDataFiles { items }),
        agents: data
            .opt("agents")
            .map(agents)
            .transpose()?
            .map(|items| v5::SessionPendingUserDataAgents { items }),
        metadata: metadata!(
            data,
            SessionPendingUserDataMetadata,
            SessionPendingUserDataMetadataEntry
        ),
    })
}

pub(crate) fn synthetic_data(data: &JsonValue) -> R<v5::SessionPendingSyntheticData> {
    let data = J(data);
    Ok(v5::SessionPendingSyntheticData {
        text: text(data, "text")?,
        description: opt_text(data, "description")?,
        metadata: metadata!(
            data,
            SessionPendingSyntheticDataMetadata,
            SessionPendingSyntheticDataMetadataEntry
        ),
    })
}

pub fn pending(record: &Pending, include_edit_revision: bool) -> R<v5::SessionPendingInfo> {
    use v5::session_pending_info::Kind;
    let delivery = delivery(record.delivery.as_ref().and_then(LosslessString::as_str))?;
    let admitted_seq =
        u64::try_from(record.admitted_seq).map_err(|_| Unrepresentable("admittedSeq"))?;
    let kind = match record.type_.as_str() {
        Some("user") => Kind::Value1(v5::SessionPendingUser {
            edit_revision: if include_edit_revision {
                ycoding_core::session::pending::edit_revision(record)
            } else {
                None
            },
            admitted_seq,
            id: wire(&record.id),
            session_id: wire(&record.session_id),
            time_created: record.time_created as f64,
            r#type: 1,
            data: user_data(&record.data)?,
            delivery,
        }),
        Some("synthetic") => Kind::Value2(v5::SessionPendingSynthetic {
            admitted_seq,
            id: wire(&record.id),
            session_id: wire(&record.session_id),
            time_created: record.time_created as f64,
            r#type: 1,
            data: synthetic_data(&record.data)?,
            delivery,
        }),
        _ => return Err(Unrepresentable("pending type")),
    };
    Ok(v5::SessionPendingInfo { kind: Some(kind) })
}

pub fn admission_receipt(record: &AdmissionReceipt) -> R<v5::SessionAdmissionReceipt> {
    let admitted_seq = u64::try_from(record.admitted_seq)
        .ok()
        .filter(|value| *value <= 9_007_199_254_740_991)
        .ok_or(Unrepresentable("admittedSeq"))?;
    let type_ = match record.type_.as_str() {
        Some("user") => v5::SessionAdmissionReceiptType::User,
        Some("synthetic") => v5::SessionAdmissionReceiptType::Synthetic,
        _ => return Err(Unrepresentable("admitted type")),
    };
    Ok(v5::SessionAdmissionReceipt {
        admitted_seq,
        id: wire(&record.id),
        session_id: wire(&record.session_id),
        time_created: record.time_created as f64,
        r#type: type_ as i32,
        delivery: delivery(record.delivery.as_ref().and_then(LosslessString::as_str))?,
    })
}

#[cfg(test)]
mod projection_tests {
    use super::*;
    use ycoding_core::ycoding_schema::parse_json;

    fn readable(value: &v5::LosslessString) -> String {
        crate::convert::readable(&crate::convert::domain(value).unwrap())
    }

    #[test]
    fn assistant_text_projects_breaks_and_time_only_when_present() {
        use v5::session_message_assistant_content_item::Kind;
        let item = |json: &str| match assistant_item(J(&parse_json(json).unwrap())).unwrap().kind {
            Some(Kind::Value1(text)) => text,
            _ => panic!("text item expected"),
        };
        let held = item(
            r#"{"type":"text","text":"a\ud800b","breaks":[{"offset":0,"after":"msg_one"},{"offset":3,"after":"msg_two"}],"time":{"created":1,"completed":2}}"#,
        );
        let breaks = held.breaks.unwrap().items;
        assert_eq!(
            breaks
                .iter()
                .map(|item| (item.offset, readable(&item.after)))
                .collect::<Vec<_>>(),
            [(0, "msg_one".to_owned()), (3, "msg_two".to_owned())]
        );
        let time = held.time.unwrap();
        assert_eq!((time.created, time.completed), (1.0, Some(2.0)));
        let open = item(r#"{"type":"text","text":"a","time":{"created":5}}"#);
        assert_eq!(open.breaks, None);
        assert_eq!(open.time.unwrap().completed, None);
        let plain = item(r#"{"type":"text","text":"a","breaks":[]}"#);
        assert_eq!(
            plain.breaks,
            Some(v5::SessionMessageAssistantTextBreaks { items: vec![] })
        );
        assert_eq!(plain.time, None);
        assert!(
            assistant_item(J(&parse_json(
                r#"{"type":"text","text":"a","breaks":[{"offset":-1,"after":"msg_one"}]}"#
            )
            .unwrap()))
            .is_err()
        );
    }

    #[test]
    fn coordination_escalation_keeps_reason_order_and_rejects_a_missing_chain() {
        let held = coordination_escalation(J(&parse_json(
            r#"{"reasons":[{"sessionID":"ses_a","reason":"first"},{"sessionID":"ses_b","reason":"second"}]}"#,
        )
        .unwrap()))
        .unwrap();
        assert_eq!(
            held.reasons
                .items
                .iter()
                .map(|item| (readable(&item.session_id), readable(&item.reason)))
                .collect::<Vec<_>>(),
            [
                ("ses_a".to_owned(), "first".to_owned()),
                ("ses_b".to_owned(), "second".to_owned())
            ]
        );
        assert!(coordination_escalation(J(&parse_json("{}").unwrap())).is_err());
    }

    #[test]
    fn dots_context_decodes_the_disabled_variant_and_rejects_malformed_input() {
        let json = parse_json(r#"{"state":"disabled","generation":3,"reason":"no_task"}"#).unwrap();
        let held = dots_context(J(&json)).unwrap();
        let Some(v5::dots_coordination_context::Kind::Value2(disabled)) = held.kind else {
            panic!("disabled context expected")
        };
        assert_eq!(disabled.generation, 3);
        assert_eq!(disabled.routine, None);
        let invalid =
            parse_json(r#"{"state":"disabled","generation":0,"reason":"no_task"}"#).unwrap();
        assert!(dots_context(J(&invalid)).is_err());
        let extra =
            parse_json(r#"{"state":"disabled","generation":1,"reason":"no_task","extra":true}"#)
                .unwrap();
        assert!(dots_context(J(&extra)).is_err());
    }
}
