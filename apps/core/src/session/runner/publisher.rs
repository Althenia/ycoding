use super::{error, event, publication::Queue};
use crate::session::{
    draft,
    provider_state::Capture,
    run_coordinator::{Error, Outcome},
    store::Service,
};
use std::collections::BTreeMap;
use ycoding_ai::llm;
use ycoding_schema::{
    DomainDecode, JsonObject, JsonValue, LosslessString, ObjectEncoder, session, session_message,
};

const OPAQUE_COMPACTION_ITEM: &str = "opaqueCompactionItem";
const RECOVERY_TOOLS_DISABLED_MESSAGE: &str = "Tools are disabled for terminal response recovery";
const DELTA_BATCH_WINDOW_MS: i64 = 12;
const DELTA_BATCH_PRESSURE_WINDOW_MS: i64 = 32;
const DELTA_BATCH_MAX_BYTES: usize = 4 * 1024;

pub(super) struct Invocations {
    store: Service,
    session: session::Id,
    assistant: session_message::Id,
    call: LosslessString,
}

impl Invocations {
    pub(super) fn new(
        store: Service,
        session: session::Id,
        assistant: session_message::Id,
        call: LosslessString,
    ) -> Self {
        Self {
            store,
            session,
            assistant,
            call,
        }
    }

    pub(super) async fn settle(
        &self,
        invocation: ycoding_schema::tool_invocation::Settled,
        now: i64,
    ) -> Outcome {
        let event = super::event(
            &self.session,
            Some(&self.assistant),
            "session.tool.invocation-settled",
            ObjectEncoder::new()
                .field("callID", &self.call)
                .field("invocation", &invocation)
                .finish(),
            now,
        )?;
        crate::session::projector::closing_write(&self.store.client, move |tx| {
            crate::session::projector::append_invocation(tx, &event)
        })
        .await?;
        Ok(())
    }

    pub(super) async fn finish(
        &self,
        mut structured: JsonObject,
        now: i64,
    ) -> Result<JsonObject, Error> {
        if let Some(JsonValue::Array(calls)) = structured.get(&"toolCalls".into()) {
            let mut remaining = Vec::new();
            for call in calls {
                match ycoding_schema::tool_invocation::Settled::decode(call) {
                    Ok(invocation) => self.settle(invocation, now).await?,
                    Err(_) => remaining.push(call.clone()),
                }
            }
            structured.insert("toolCalls".into(), JsonValue::Array(remaining));
        }
        Ok(structured)
    }
}

#[cfg(test)]
use crate::test_support;

struct TextFragment {
    id: LosslessString,
    ordinal: usize,
    content: usize,
    chunks: Vec<LosslessString>,
    state: Option<JsonObject>,
    first_emitted: bool,
    pending_deltas: Vec<LosslessString>,
    pending_bytes: usize,
    pending_since: Option<i64>,
    dirty_draft: String,
    dirty_since: Option<i64>,
    checkpoint_seq: u64,
    checkpoint_offset: usize,
    draft_disabled: bool,
}

impl TextFragment {
    fn full_text(&self) -> LosslessString {
        join_lossless(&self.chunks)
    }
}

struct Fragment {
    id: LosslessString,
    ordinal: usize,
    content: usize,
    text: LosslessString,
    state: Option<JsonObject>,
}
struct Tool {
    name: LosslessString,
    raw: LosslessString,
    ordinal: usize,
    input_open: bool,
    called: bool,
    settled: bool,
    provider: bool,
}

pub struct Publisher {
    pub store: Service,
    events: crate::event_feed::Feed,
    location: ycoding_schema::location::Ref,
    pub session: session::Id,
    pub assistant: session_message::Id,
    pub metadata_key: String,
    pub(super) queue: Queue,
    live_draft: draft::LiveDraft,
    text: Option<TextFragment>,
    reasoning: Option<Fragment>,
    text_ordinal: usize,
    reasoning_ordinal: usize,
    next_content: usize,
    tools: BTreeMap<LosslessString, Tool>,
    pub(super) waits: Vec<llm::ToolCall>,
    pub captures: Vec<Capture>,
    pub(super) scoped_context: bool,
    pub settlement: Option<llm::Finish>,
    pub evidence: bool,
    pub assistant_text: bool,
    pub continuation: bool,
    pub reject_local_tools: bool,
    pub rejected_local_tool: bool,
    pub tool_input_error: bool,
    last_tool_content: Option<usize>,
}

impl Publisher {
    pub fn new(
        store: Service,
        events: crate::event_feed::Feed,
        location: ycoding_schema::location::Ref,
        session: session::Id,
        assistant: session_message::Id,
        metadata_key: String,
        queue: Queue,
    ) -> Self {
        Self {
            store,
            events,
            location,
            session,
            assistant,
            metadata_key,
            queue,
            live_draft: draft::LiveDraft::default(),
            text: None,
            reasoning: None,
            text_ordinal: 0,
            reasoning_ordinal: 0,
            next_content: 0,
            tools: BTreeMap::new(),
            waits: Vec::new(),
            captures: Vec::new(),
            scoped_context: false,
            settlement: None,
            evidence: false,
            assistant_text: false,
            continuation: false,
            reject_local_tools: false,
            rejected_local_tool: false,
            tool_input_error: false,
            last_tool_content: None,
        }
    }
    pub(super) fn with_live_draft(mut self, live_draft: draft::LiveDraft) -> Self {
        self.live_draft = live_draft;
        self
    }
    pub(super) fn pending_flush_delay_ms(&self, now: i64) -> Option<u64> {
        let fragment = self.text.as_ref()?;
        let remaining = |since: i64, interval: i64| {
            if since > now {
                return 0;
            }
            interval.saturating_sub(now.saturating_sub(since)).max(0) as u64
        };
        let delta = fragment
            .pending_since
            .map(|since| remaining(since, delta_batch_window_ms()));
        let checkpoint = fragment
            .dirty_since
            .filter(|_| !fragment.draft_disabled)
            .map(|since| remaining(since, draft::CHECKPOINT_INTERVAL_MS));
        delta.into_iter().chain(checkpoint).min()
    }
    pub(super) async fn flush_due(&mut self, now: i64) -> Outcome {
        self.flush_pending_text_delta()?;
        if self.pending_flush_delay_ms(now) == Some(0) {
            self.flush_dirty_draft(now).await?;
        }
        Ok(())
    }
    pub(super) fn flush_pending_text_delta(&mut self) -> Outcome {
        let Some(fragment) = self.text.as_mut() else {
            return Ok(());
        };
        if fragment.pending_deltas.is_empty() {
            return Ok(());
        }
        let ordinal = fragment.ordinal;
        let batched = join_lossless(&std::mem::take(&mut fragment.pending_deltas));
        fragment.pending_bytes = 0;
        fragment.pending_since = None;
        self.live_draft.clear_pending_delta();
        emit_text_delta(
            &self.events,
            &self.location,
            &self.session,
            &self.assistant,
            ordinal,
            batched,
        )
    }
    pub(super) async fn flush_dirty_draft(&mut self, now: i64) -> Outcome {
        let (ordinal, current_phase, start_seq, start_offset, dirty) = {
            let Some(fragment) = self.text.as_mut() else {
                return Ok(());
            };
            if fragment.draft_disabled || fragment.dirty_draft.is_empty() {
                return Ok(());
            }
            fragment.dirty_since = None;
            (
                fragment.ordinal,
                phase(fragment.state.as_ref()),
                fragment.checkpoint_seq,
                fragment.checkpoint_offset,
                std::mem::take(&mut fragment.dirty_draft),
            )
        };
        let slices = split_utf8_chunks(&dirty, draft::CHECKPOINT_MAX_BYTES);
        if slices.is_empty() {
            return Ok(());
        }
        let session = self.session.as_lossless().clone();
        let assistant = self.assistant.as_lossless().clone();
        let written_chunks = slices.len() as u64;
        let written_bytes = dirty.len();
        let written = self
            .store
            .client
            .submit(move |tx| {
                let mut offset = start_offset;
                for (seq, slice) in (start_seq..).zip(slices) {
                    let len = slice.len();
                    let result = draft::append_chunk(
                        tx,
                        draft::AppendRequest {
                            session: session.clone(),
                            assistant: assistant.clone(),
                            ordinal,
                            phase: current_phase.clone(),
                            chunk_seq: seq,
                            offset,
                            text: slice,
                            now,
                        },
                    )?;
                    if result == draft::AppendOutcome::Skipped {
                        return Ok(draft::AppendOutcome::Skipped);
                    }
                    offset = offset.saturating_add(len);
                }
                Ok(draft::AppendOutcome::Written)
            })?
            .await;
        let outcome = match written {
            Err(ycoding_store::Error::DiskFull) => draft::AppendOutcome::Skipped,
            written => written?,
        };
        if let Some(fragment) = self.text.as_mut() {
            match outcome {
                draft::AppendOutcome::Written => {
                    fragment.checkpoint_seq = start_seq + written_chunks;
                    fragment.checkpoint_offset = start_offset.saturating_add(written_bytes);
                }
                draft::AppendOutcome::Skipped => {
                    fragment.draft_disabled = true;
                }
            }
        }
        Ok(())
    }
    pub fn provider_tool(&self, id: &LosslessString) -> bool {
        self.tools.get(id).is_some_and(|tool| tool.provider)
    }
    pub(super) async fn answer_waits(
        &self,
        shells: &super::react::AsyncShells,
        clock: &dyn super::Clock,
    ) -> Outcome {
        for call in &self.waits {
            let text = shells
                .wait_answer(
                    &self.store,
                    &self.events,
                    &self.session,
                    &call.input,
                    self.tools.len() == 1,
                )
                .await?;
            self.event(
                "session.tool.success",
                ObjectEncoder::new()
                    .field("callID", &call.id)
                    .field("executed", &false)
                    .field("structured", &JsonObject::new())
                    .field(
                        "content",
                        &vec![ycoding_schema::llm::ToolContent::Text(
                            ycoding_schema::llm::ToolTextContent { text: text.into() },
                        )],
                    )
                    .finish(),
                clock.now(),
            )
            .await?;
        }
        Ok(())
    }
    pub(super) fn has_unsettled_provider_tool(&self) -> bool {
        self.tools
            .values()
            .any(|tool| tool.provider && !tool.settled)
    }
    pub(super) fn has_tool_call(&self) -> bool {
        self.tools
            .values()
            .any(|tool| tool.called && (tool.provider || !self.reject_local_tools))
    }
    pub async fn event(&self, kind: &str, fields: JsonValue, now: i64) -> Outcome {
        self.enqueue(kind, fields, now).await?;
        self.settle().await
    }
    pub(super) async fn enqueue(&self, kind: &str, fields: JsonValue, now: i64) -> Outcome {
        self.enqueue_event(Some(&self.assistant), kind, fields, now)
            .await
    }
    pub(super) async fn enqueue_event(
        &self,
        assistant: Option<&session_message::Id>,
        kind: &str,
        fields: JsonValue,
        now: i64,
    ) -> Outcome {
        let event = event(&self.session, assistant, kind, fields, now)?;
        if self.store.client.low_on_space() {
            self.queue.settle().await?;
            self.store.publish_closing(event).await?;
            return Ok(());
        }
        self.queue.submit(&self.store, event).await
    }
    pub(super) async fn settle(&self) -> Outcome {
        self.queue.settle().await
    }
    pub async fn push(
        &mut self,
        event: llm::Event,
        now: i64,
    ) -> Result<Option<llm::ToolCall>, Error> {
        if !matches!(event, llm::Event::TextDelta(_)) {
            self.flush_pending_text_delta()?;
        }
        match event {
            llm::Event::StepStart { index } => {
                if index != 0.0 {
                    return Err(error(
                        "provider.invalid-output",
                        "Provider emitted more than one step in an attempt",
                    ));
                }
            }
            llm::Event::TextStart(block) => {
                if self.text.is_some() {
                    return Err(error(
                        "provider.invalid-output",
                        "Duplicate or overlapping text start",
                    ));
                }
                let ordinal = self.text_ordinal;
                self.text_ordinal += 1;
                let content = self.next_content;
                self.next_content += 1;
                let initial_state = state(&self.metadata_key, block.provider_metadata.as_ref());
                self.live_draft
                    .start(ordinal, phase(initial_state.as_ref()));
                self.text = Some(TextFragment {
                    state: initial_state,
                    id: block.id,
                    ordinal,
                    content,
                    chunks: Vec::new(),
                    first_emitted: false,
                    pending_deltas: Vec::new(),
                    pending_bytes: 0,
                    pending_since: None,
                    dirty_draft: String::new(),
                    dirty_since: None,
                    checkpoint_seq: 0,
                    checkpoint_offset: 0,
                    draft_disabled: false,
                });
                self.enqueue(
                    "session.text.started",
                    ObjectEncoder::new()
                        .field("ordinal", &(ordinal as f64))
                        .finish(),
                    now,
                )
                .await?;
            }
            llm::Event::TextDelta(delta) => {
                let delta_utf8 = delta.text.to_utf8().unwrap_or_else(|_| {
                    String::from_utf16_lossy(&delta.text.code_units().collect::<Vec<_>>())
                });
                let (ordinal, immediate_delta, flush_deltas, checkpoint_due) = {
                    let Some(fragment) = self
                        .text
                        .as_mut()
                        .filter(|fragment| fragment.id == delta.id)
                    else {
                        return Err(error(
                            "provider.invalid-output",
                            "Text delta before matching start",
                        ));
                    };
                    let ordinal = fragment.ordinal;
                    merge(
                        &mut fragment.state,
                        state(&self.metadata_key, delta.provider_metadata.as_ref()),
                    );
                    let current_phase = phase(fragment.state.as_ref());
                    self.evidence |= super::messages::meaningful(&delta.text);

                    let mut immediate_delta = None;
                    let mut flush_deltas = false;
                    if !delta.text.is_empty() {
                        fragment.chunks.push(delta.text.clone());
                        if !fragment.first_emitted {
                            fragment.first_emitted = true;
                            self.live_draft
                                .push_delta(&delta.text, false, current_phase.clone());
                            immediate_delta = Some(delta.text.clone());
                        } else {
                            if fragment.pending_deltas.is_empty() {
                                fragment.pending_since = Some(now);
                            }
                            fragment.pending_deltas.push(delta.text.clone());
                            fragment.pending_bytes =
                                fragment.pending_bytes.saturating_add(delta_utf8.len());
                            self.live_draft
                                .push_delta(&delta.text, true, current_phase.clone());
                            let window = delta_batch_window_ms();
                            let elapsed = fragment.pending_since.map_or(window, |since| {
                                if now < since {
                                    window
                                } else {
                                    now.saturating_sub(since)
                                }
                            });
                            if fragment.pending_bytes >= DELTA_BATCH_MAX_BYTES || elapsed >= window
                            {
                                flush_deltas = true;
                            }
                        }
                    } else if current_phase.is_some() {
                        self.live_draft
                            .push_delta(&delta.text, false, current_phase);
                    }

                    if !fragment.draft_disabled && !delta_utf8.is_empty() {
                        if fragment.dirty_draft.is_empty() {
                            fragment.dirty_since = Some(now);
                        }
                        fragment.dirty_draft.push_str(&delta_utf8);
                    }
                    let checkpoint_due =
                        if !fragment.draft_disabled && !fragment.dirty_draft.is_empty() {
                            let interval = draft::CHECKPOINT_INTERVAL_MS;
                            let elapsed = fragment.dirty_since.map_or(interval, |since| {
                                if now < since {
                                    interval
                                } else {
                                    now.saturating_sub(since)
                                }
                            });
                            fragment.dirty_draft.len() >= draft::CHECKPOINT_MAX_BYTES
                                || elapsed >= interval
                        } else {
                            false
                        };
                    (ordinal, immediate_delta, flush_deltas, checkpoint_due)
                };

                if let Some(first_delta) = immediate_delta {
                    emit_text_delta(
                        &self.events,
                        &self.location,
                        &self.session,
                        &self.assistant,
                        ordinal,
                        first_delta,
                    )?;
                } else if flush_deltas {
                    self.flush_pending_text_delta()?;
                }
                if checkpoint_due {
                    self.flush_dirty_draft(now).await?;
                }
            }
            llm::Event::TextEnd(block) => {
                if let Some(fragment) = self
                    .text
                    .as_mut()
                    .filter(|fragment| fragment.id == block.id)
                {
                    merge(
                        &mut fragment.state,
                        state(&self.metadata_key, block.provider_metadata.as_ref()),
                    );
                }
                self.end_text(Some(&block.id), now).await?
            }
            llm::Event::ReasoningStart(block) => {
                if self.reasoning.is_some() {
                    return Err(error(
                        "provider.invalid-output",
                        "Duplicate or overlapping reasoning start",
                    ));
                }
                let ordinal = self.reasoning_ordinal;
                self.reasoning_ordinal += 1;
                let content = self.next_content;
                self.next_content += 1;
                self.reasoning = Some(Fragment {
                    state: self.captured(block.provider_metadata.as_ref(), content, "reasoning"),
                    id: block.id,
                    ordinal,
                    content,
                    text: "".into(),
                });
                self.enqueue(
                    "session.reasoning.started",
                    ObjectEncoder::new()
                        .field("ordinal", &(ordinal as f64))
                        .finish(),
                    now,
                )
                .await?;
            }
            llm::Event::ReasoningDelta(delta) => {
                let Some(content) = self
                    .reasoning
                    .as_ref()
                    .filter(|fragment| fragment.id == delta.id)
                    .map(|fragment| fragment.content)
                else {
                    return Err(error(
                        "provider.invalid-output",
                        "Reasoning delta before matching start",
                    ));
                };
                let next = self.captured(delta.provider_metadata.as_ref(), content, "reasoning");
                if let Some(fragment) = self.reasoning.as_mut() {
                    let ordinal = fragment.ordinal;
                    fragment.text =
                        crate::instructions::join(&[fragment.text.clone(), delta.text.clone()], "");
                    merge(&mut fragment.state, next);
                    self.evidence |= super::messages::meaningful(&fragment.text);
                    self.events
                        .emit(
                            crate::event_feed::Data::SessionReasoningDelta(Box::new(
                                crate::event_feed::ephemeral::Fragment {
                                    session_id: self.session.clone(),
                                    assistant_message_id: self.assistant.clone(),
                                    ordinal: ycoding_schema::schema::NonNegativeInt::new(
                                        ordinal as i64,
                                    )
                                    .map_err(|_| error("stream", "Invalid reasoning ordinal"))?,
                                    delta: delta.text,
                                },
                            )),
                            Some(self.location.clone()),
                        )
                        .map_err(|message| error("stream", &message))?;
                }
            }
            llm::Event::ReasoningEnd(block) => {
                let content = self
                    .reasoning
                    .as_ref()
                    .filter(|fragment| fragment.id == block.id)
                    .map(|fragment| fragment.content);
                if let Some(content) = content {
                    let next =
                        self.captured(block.provider_metadata.as_ref(), content, "reasoning");
                    if let Some(fragment) = self.reasoning.as_mut() {
                        merge(&mut fragment.state, next);
                    }
                }
                self.end_reasoning(Some(&block.id), now).await?
            }
            llm::Event::ToolInputStart(input) => {
                self.start_tool(
                    &input.id,
                    &input.name,
                    input.provider_executed == Some(true),
                    now,
                )
                .await?
            }
            llm::Event::ToolInputDelta { id, name, text } => {
                let Some(tool) = self
                    .tools
                    .get_mut(&id)
                    .filter(|tool| tool.name == name && tool.input_open)
                else {
                    return Err(error(
                        "provider.invalid-output",
                        "Tool input delta before matching start",
                    ));
                };
                tool.raw = crate::instructions::join(&[tool.raw.clone(), text.clone()], "");
                self.events
                    .emit(
                        crate::event_feed::Data::SessionToolInputDelta(Box::new(
                            crate::event_feed::ephemeral::ToolFragment {
                                session_id: self.session.clone(),
                                assistant_message_id: self.assistant.clone(),
                                call_id: id,
                                delta: text,
                            },
                        )),
                        Some(self.location.clone()),
                    )
                    .map_err(|message| error("stream", &message))?;
            }
            llm::Event::ToolInputEnd(input) => {
                self.end_tool(&input.id, &input.name, None, now).await?
            }
            llm::Event::ToolInputError { id, name, raw } => {
                if !self.tools.contains_key(&id) {
                    self.start_tool(&id, &name, false, now).await?;
                }
                if self.tools.get(&id).is_some_and(|tool| tool.input_open) {
                    self.end_tool(&id, &name, Some(raw), now).await?;
                }
                self.tools
                    .get_mut(&id)
                    .expect("started tool exists")
                    .settled = true;
                self.tool_input_error = true;
                self.continuation |= !self.reject_local_tools;
                self.enqueue("session.tool.failed", ObjectEncoder::new().field("callID", &id).field("executed", &false).field("error", &ycoding_schema::session_error::Error { r#type: "tool.input-json".into(), message: "Tool call arguments were malformed JSON and were not executed. Retry with valid JSON.".into() }).finish(), now).await?;
            }
            llm::Event::ToolCall(call) => {
                if !self.tools.contains_key(&call.id) {
                    self.start_tool(
                        &call.id,
                        &call.name,
                        call.provider_executed == Some(true),
                        now,
                    )
                    .await?;
                }
                if self.tools.get(&call.id).is_some_and(|tool| tool.input_open) {
                    self.end_tool(
                        &call.id,
                        &call.name,
                        Some(ycoding_schema::stringify_json(&call.input).into()),
                        now,
                    )
                    .await?;
                }
                let tool = self.tools.get_mut(&call.id).expect("started tool exists");
                if tool.called || tool.settled || tool.name != call.name {
                    return Err(error(
                        "provider.invalid-output",
                        "Duplicate or mismatched tool call",
                    ));
                }
                tool.called = true;
                tool.provider |= call.provider_executed == Some(true);
                let provider = tool.provider;
                let ordinal = tool.ordinal;
                self.evidence = true;
                let call_state =
                    self.captured(call.provider_metadata.as_ref(), ordinal, "tool-call");
                self.enqueue(
                    "session.tool.called",
                    ObjectEncoder::new()
                        .field("callID", &call.id)
                        .field("input", &call.input)
                        .field("executed", &provider)
                        .optional("state", &call_state)
                        .finish(),
                    now,
                )
                .await?;
                if !provider && self.reject_local_tools {
                    self.tools
                        .get_mut(&call.id)
                        .expect("started tool exists")
                        .settled = true;
                    self.enqueue(
                        "session.tool.failed",
                        ObjectEncoder::new()
                            .field("callID", &call.id)
                            .field("executed", &false)
                            .field(
                                "error",
                                &ycoding_schema::session_error::Error {
                                    r#type: "tool.execution".into(),
                                    message: RECOVERY_TOOLS_DISABLED_MESSAGE.into(),
                                },
                            )
                            .finish(),
                        now,
                    )
                    .await?;
                } else if !provider {
                    self.continuation = true;
                    return Ok(Some(call));
                }
            }
            llm::Event::ToolResult(result) => {
                let Some(tool) = self
                    .tools
                    .get_mut(&result.id)
                    .filter(|tool| tool.called && !tool.settled && tool.provider)
                else {
                    return Err(error(
                        "provider.invalid-output",
                        "Provider tool result without an unsettled call",
                    ));
                };
                tool.settled = true;
                let ordinal = tool.ordinal;
                let result_state =
                    self.captured(result.provider_metadata.as_ref(), ordinal, "tool-result");
                if matches!(result.result, llm::ToolResultValue::Error(_)) {
                    self.enqueue(
                        "session.tool.failed",
                        ObjectEncoder::new()
                            .field("callID", &result.id)
                            .field("executed", &true)
                            .field(
                                "error",
                                &ycoding_schema::session_error::Error {
                                    r#type: "tool.execution".into(),
                                    message: result.result.to_text(),
                                },
                            )
                            .field("result", &result.result.to_json())
                            .optional("resultState", &result_state)
                            .finish(),
                        now,
                    )
                    .await?;
                    return Ok(None);
                }
                let output = result
                    .output
                    .or_else(|| llm::ToolOutput::from_result(&result.result))
                    .ok_or_else(|| {
                        error(
                            "provider.invalid-output",
                            "Provider tool result has no output",
                        )
                    })?;
                let JsonValue::Object(structured) = output.structured else {
                    return Err(error(
                        "provider.invalid-output",
                        "Provider structured tool output is not an object",
                    ));
                };
                self.enqueue(
                    "session.tool.success",
                    ObjectEncoder::new()
                        .field("callID", &result.id)
                        .field("executed", &true)
                        .field("structured", &structured)
                        .field("content", &output.content)
                        .field("result", &result.result.to_json())
                        .optional("resultState", &result_state)
                        .finish(),
                    now,
                )
                .await?;
            }
            llm::Event::ToolError {
                id,
                message,
                error: payload,
                ..
            } => {
                let Some(tool) = self
                    .tools
                    .get_mut(&id)
                    .filter(|tool| tool.called && !tool.settled)
                else {
                    return Err(error(
                        "provider.invalid-output",
                        "Provider tool error without an unsettled call",
                    ));
                };
                tool.settled = true;
                self.enqueue(
                    "session.tool.failed",
                    ObjectEncoder::new()
                        .field("callID", &id)
                        .field("executed", &true)
                        .field(
                            "error",
                            &ycoding_schema::session_error::Error {
                                r#type: "tool.execution".into(),
                                message,
                            },
                        )
                        .optional("result", &payload)
                        .finish(),
                    now,
                )
                .await?;
            }
            llm::Event::StepFinish { index, finish } => {
                if index != 0.0 || self.settlement.is_some() {
                    return Err(error(
                        "provider.invalid-output",
                        "Duplicate or malformed provider step settlement",
                    ));
                }
                self.flush(now).await?;
                self.settlement = Some(finish);
            }
            llm::Event::Finish(_) => {}
            llm::Event::ProviderError {
                message,
                context_overflow,
                ..
            } => {
                return Err(error(
                    if context_overflow {
                        "context.limit"
                    } else {
                        "provider.unknown"
                    },
                    &message
                        .to_utf8()
                        .unwrap_or_else(|_| "Provider failed".into()),
                ));
            }
        }
        Ok(None)
    }
    async fn start_tool(
        &mut self,
        id: &LosslessString,
        name: &LosslessString,
        provider: bool,
        now: i64,
    ) -> Outcome {
        self.evidence = true;
        self.rejected_local_tool |= self.reject_local_tools && !provider;
        if self.tools.contains_key(id) {
            return Err(error(
                "provider.invalid-output",
                "Duplicate tool input start",
            ));
        }
        let ordinal = self.next_content;
        self.next_content += 1;
        if provider || self.reject_local_tools {
            self.assistant_text = false;
            self.last_tool_content = Some(ordinal);
        }
        self.tools.insert(
            id.clone(),
            Tool {
                name: name.clone(),
                raw: "".into(),
                ordinal,
                input_open: true,
                called: false,
                settled: false,
                provider,
            },
        );
        self.enqueue(
            "session.tool.input.started",
            ObjectEncoder::new()
                .field("callID", id)
                .field("name", name)
                .finish(),
            now,
        )
        .await
    }
    async fn end_tool(
        &mut self,
        id: &LosslessString,
        name: &LosslessString,
        text: Option<LosslessString>,
        now: i64,
    ) -> Outcome {
        let Some(tool) = self
            .tools
            .get_mut(id)
            .filter(|tool| tool.input_open && &tool.name == name)
        else {
            return Err(error(
                "provider.invalid-output",
                "Tool input end before matching start",
            ));
        };
        tool.input_open = false;
        let text = text.unwrap_or_else(|| tool.raw.clone());
        self.enqueue(
            "session.tool.input.ended",
            ObjectEncoder::new()
                .field("callID", id)
                .field("text", &text)
                .finish(),
            now,
        )
        .await
    }
    async fn end_text(&mut self, id: Option<&LosslessString>, now: i64) -> Outcome {
        self.flush_pending_text_delta()?;
        let Some(fragment) = self.text.take() else {
            if id.is_none() {
                return Ok(());
            }
            return Err(error("provider.invalid-output", "Text end before start"));
        };
        if id.is_some_and(|id| *id != fragment.id) {
            return Err(error(
                "provider.invalid-output",
                "Text end identity changed",
            ));
        }
        let text = fragment.full_text();
        let phase = phase(fragment.state.as_ref());
        self.assistant_text |= phase.as_ref().and_then(LosslessString::as_str)
            != Some("commentary")
            && self
                .last_tool_content
                .is_none_or(|tool| fragment.content > tool)
            && super::messages::meaningful(&text);
        self.enqueue(
            "session.text.ended",
            ObjectEncoder::new()
                .field("ordinal", &(fragment.ordinal as f64))
                .field("text", &text)
                .optional("phase", &phase)
                .finish(),
            now,
        )
        .await?;
        self.live_draft.clear();
        Ok(())
    }
    async fn end_reasoning(&mut self, id: Option<&LosslessString>, now: i64) -> Outcome {
        let Some(fragment) = self.reasoning.take() else {
            if id.is_none() {
                return Ok(());
            }
            return Err(error(
                "provider.invalid-output",
                "Reasoning end before start",
            ));
        };
        if id.is_some_and(|id| *id != fragment.id) {
            return Err(error(
                "provider.invalid-output",
                "Reasoning end identity changed",
            ));
        }
        self.enqueue(
            "session.reasoning.ended",
            ObjectEncoder::new()
                .field("ordinal", &(fragment.ordinal as f64))
                .field("text", &fragment.text)
                .optional("state", &fragment.state)
                .finish(),
            now,
        )
        .await
    }
    pub async fn flush(&mut self, now: i64) -> Outcome {
        self.end_text(None, now).await?;
        self.end_reasoning(None, now).await?;
        let open = self
            .tools
            .iter()
            .filter(|(_, tool)| tool.input_open)
            .map(|(id, tool)| (id.clone(), tool.name.clone()))
            .collect::<Vec<_>>();
        for (id, name) in open {
            self.end_tool(&id, &name, None, now).await?;
        }
        Ok(())
    }
    fn captured(
        &mut self,
        metadata: Option<&JsonValue>,
        ordinal: usize,
        kind: &'static str,
    ) -> Option<JsonObject> {
        let raw = raw_state(&self.metadata_key, metadata)?;
        if self.scoped_context && kind == "reasoning" && self.metadata_key == "openai" {
            return None;
        }
        if !self.scoped_context
            && let Some(item) = raw.get(&OPAQUE_COMPACTION_ITEM.into())
        {
            self.captures.push(Capture {
                message: self.assistant.clone(),
                ordinal,
                kind,
                item: item.clone(),
            });
        }
        redacted(raw)
    }
}

fn delta_batch_window_ms() -> i64 {
    delta_batch_window_ms_for(crate::exec::governor::Governor::global().current().pressure)
}

fn delta_batch_window_ms_for(pressure: crate::exec::governor::PressureBand) -> i64 {
    match pressure {
        crate::exec::governor::PressureBand::Normal => DELTA_BATCH_WINDOW_MS,
        crate::exec::governor::PressureBand::Elevated
        | crate::exec::governor::PressureBand::High
        | crate::exec::governor::PressureBand::Critical => DELTA_BATCH_PRESSURE_WINDOW_MS,
    }
}

fn join_lossless(chunks: &[LosslessString]) -> LosslessString {
    if chunks.is_empty() {
        return LosslessString::from("");
    }
    if chunks.len() == 1 {
        return chunks[0].clone();
    }
    crate::instructions::join(chunks, "")
}

fn split_utf8_chunks(text: &str, max_bytes: usize) -> Vec<String> {
    if text.is_empty() || max_bytes == 0 {
        return Vec::new();
    }
    if text.len() <= max_bytes {
        return vec![text.to_owned()];
    }
    let mut out = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + max_bytes).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            end = text[start..]
                .chars()
                .next()
                .map_or(text.len(), |ch| start + ch.len_utf8());
        }
        out.push(text[start..end].to_owned());
        start = end;
    }
    out
}

fn emit_text_delta(
    events: &crate::event_feed::Feed,
    location: &ycoding_schema::location::Ref,
    session: &session::Id,
    assistant: &session_message::Id,
    ordinal: usize,
    delta: LosslessString,
) -> Outcome {
    events
        .emit(
            crate::event_feed::Data::SessionTextDelta(Box::new(
                crate::event_feed::ephemeral::Fragment {
                    session_id: session.clone(),
                    assistant_message_id: assistant.clone(),
                    ordinal: ycoding_schema::schema::NonNegativeInt::new(ordinal as i64)
                        .map_err(|_| error("stream", "Invalid text ordinal"))?,
                    delta,
                },
            )),
            Some(location.clone()),
        )
        .map_err(|message| error("stream", &message))
}

pub(super) async fn flush_live_draft(
    store: &Service,
    events: &crate::event_feed::Feed,
    location: &ycoding_schema::location::Ref,
    session: &session::Id,
    assistant: &session_message::Id,
    live_draft: &draft::LiveDraft,
    now: i64,
) -> Outcome {
    let Some(active) = live_draft.take() else {
        return Ok(());
    };
    if let Some(pending) = active.pending_text() {
        let _ = emit_text_delta(
            events,
            location,
            session,
            assistant,
            active.ordinal,
            pending,
        );
    }
    let text = active.full_text();
    if !text.is_empty() {
        let fields = ObjectEncoder::new()
            .field("ordinal", &(active.ordinal as f64))
            .field("text", &text)
            .optional("phase", &active.phase)
            .finish();
        store
            .publish_closing(super::event(
                session,
                Some(assistant),
                "session.text.ended",
                fields,
                now,
            )?)
            .await?;
    }
    Ok(())
}

fn state(key: &str, metadata: Option<&JsonValue>) -> Option<JsonObject> {
    redacted(raw_state(key, metadata)?)
}
fn raw_state<'a>(key: &str, metadata: Option<&'a JsonValue>) -> Option<&'a JsonObject> {
    let JsonValue::Object(metadata) = metadata? else {
        return None;
    };
    let JsonValue::Object(state) = metadata.get(&key.into())? else {
        return None;
    };
    Some(state)
}
fn redacted(state: &JsonObject) -> Option<JsonObject> {
    let mut public = JsonObject::new();
    for (name, value) in state
        .iter()
        .filter(|(name, _)| name.as_str() != Some(OPAQUE_COMPACTION_ITEM))
    {
        public.insert(name.clone(), value.clone());
    }
    let populated = public.iter().next().is_some();
    populated.then_some(public)
}
fn merge(current: &mut Option<JsonObject>, next: Option<JsonObject>) {
    let Some(next) = next else { return };
    let merged = current.get_or_insert_with(JsonObject::new);
    for (name, value) in next.iter() {
        merged.insert(name.clone(), value.clone());
    }
}
fn phase(state: Option<&JsonObject>) -> Option<LosslessString> {
    match state?.get(&"phase".into())? {
        JsonValue::String(phase)
            if matches!(phase.as_str(), Some("commentary" | "final_answer")) =>
        {
            Some(phase.clone())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Publisher, test_support};
    use crate::session::{run_coordinator::Error, store::Service};
    use ycoding_ai::llm::{Event, ToolCall, ToolOutput, ToolResult, ToolResultValue};
    use ycoding_schema::{
        DomainDecode, DomainEncode, JsonValue, parse_json, session, session_message,
    };

    #[compio::test]
    async fn normalized_provider_errors_preserve_unknown_and_context_limit_categories() {
        for (context_overflow, expected) in [(true, "context.limit"), (false, "provider.unknown")] {
            let store = test_support::store();
            let mut publisher = Publisher::new(
                Service::new(store.client()),
                crate::event_feed::Feed::attach(&store.client()),
                ycoding_schema::location::Ref::decode(
                    &parse_json(r#"{"directory":"/project"}"#).unwrap(),
                )
                .unwrap(),
                session::Id::new("ses_one").unwrap(),
                session_message::Id::new("msg_step").unwrap(),
                "openai".into(),
                Default::default(),
            );
            let result = publisher
                .push(
                    Event::ProviderError {
                        message: "Synthetic worker failure".into(),
                        context_overflow,
                        provider_metadata: None,
                    },
                    1,
                )
                .await;
            let Err(crate::session::run_coordinator::Error::Runner(actual)) = result else {
                panic!("normalized provider error must fail publication");
            };
            assert_eq!(actual.r#type.as_str(), Some(expected));
            assert_eq!(actual.message.as_str(), Some("Synthetic worker failure"));
        }
    }

    #[compio::test]
    async fn provider_tool_results_prioritize_errors_and_validate_non_error_outputs() {
        for (result, output, expected) in [
            (
                ToolResultValue::Error(JsonValue::String("Unavailable".into())),
                Some(ToolOutput {
                    structured: JsonValue::Null,
                    content: vec![],
                }),
                "failed",
            ),
            (
                ToolResultValue::Json(parse_json(r#"{"value":1}"#).unwrap()),
                None,
                "success",
            ),
            (ToolResultValue::Json(JsonValue::Null), None, "invalid"),
        ] {
            let store = test_support::store();
            let service = Service::new(store.client());
            service.publish(ycoding_store::session::NewEvent {
                id: "evt_started".into(), aggregate_id: "ses_one".into(), created: 2,
                type_: "session.step.started.1".into(),
                data: parse_json(r#"{"sessionID":"ses_one","assistantMessageID":"msg_step","agent":"build","model":{"providerID":"openai","id":"gpt-5.6"}}"#).unwrap(),
            }).await.unwrap();
            let mut publisher = Publisher::new(
                service.clone(),
                crate::event_feed::Feed::attach(&store.client()),
                ycoding_schema::location::Ref::decode(
                    &parse_json(r#"{"directory":"/project"}"#).unwrap(),
                )
                .unwrap(),
                session::Id::new("ses_one").unwrap(),
                session_message::Id::new("msg_step").unwrap(),
                "openai".into(),
                Default::default(),
            );
            publisher
                .push(
                    Event::ToolCall(ToolCall {
                        id: "server_1".into(),
                        name: "web_search".into(),
                        input: parse_json("{}").unwrap(),
                        provider_executed: Some(true),
                        provider_metadata: None,
                    }),
                    3,
                )
                .await
                .unwrap();
            let settled = publisher
                .push(
                    Event::ToolResult(ToolResult {
                        id: "server_1".into(),
                        name: "web_search".into(),
                        result,
                        cache: None,
                        provider_executed: Some(true),
                        provider_metadata: None,
                        output,
                    }),
                    4,
                )
                .await;
            if expected == "invalid" {
                let Error::Runner(error) = settled.unwrap_err() else {
                    panic!("expected malformed provider output")
                };
                assert_eq!(error.r#type.as_str(), Some("provider.invalid-output"));
                assert_eq!(
                    error.message.as_str(),
                    Some("Provider structured tool output is not an object")
                );
                continue;
            }
            assert!(settled.unwrap().is_none());
            publisher.settle().await.unwrap();
            let (_, session_message::Info::Assistant(assistant)) = service
                .message(&session_message::Id::new("msg_step").unwrap())
                .unwrap()
                .unwrap()
            else {
                panic!()
            };
            let session_message::AssistantContent::Tool(tool) = &assistant.content[0] else {
                panic!()
            };
            assert_eq!(tool.executed, Some(true));
            assert!(tool.time.completed.is_some());
            match &tool.state {
                session_message::ToolState::Error(error) => {
                    assert_eq!(expected, "failed");
                    assert_eq!(error.error.message.as_str(), Some("Unavailable"));
                    assert_eq!(error.result, Some(JsonValue::String("Unavailable".into())));
                }
                session_message::ToolState::Completed(output) => {
                    assert_eq!(expected, "success");
                    assert_eq!(
                        output.structured.encode(),
                        parse_json(r#"{"value":1}"#).unwrap()
                    );
                }
                _ => panic!("provider result did not settle"),
            }
        }
    }

    fn drain_text_deltas(subscriber: &crate::event_feed::Subscriber) -> Vec<String> {
        let mut out = Vec::new();
        while let Some(item) = subscriber.next().unwrap() {
            if let crate::event_feed::Payload::Ephemeral(ephemeral) = &item.payload
                && let crate::event_feed::Data::SessionTextDelta(fragment) = &ephemeral.data
            {
                out.push(fragment.delta.to_utf8().unwrap());
            }
        }
        out
    }

    fn draft_kv_rows(store: &ycoding_store::Store) -> Vec<(String, String)> {
        let snapshot = store.client().snapshot().unwrap();
        snapshot
            .scan::<ycoding_store::resources::KvTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                512,
            )
            .unwrap()
            .into_iter()
            .filter_map(|row| {
                let key = row.key.to_utf8().ok()?;
                key.starts_with("session-draft:")
                    .then(|| (key, ycoding_schema::stringify_json(row.value.value())))
            })
            .collect()
    }

    #[compio::test]
    async fn first_token_is_immediate_and_subsequent_deltas_batch_until_window_size_or_transition()
    {
        use ycoding_ai::llm::{BlockEvent, DeltaEvent, ToolInputEvent};

        let store = test_support::store();
        let service = Service::new(store.client());
        let events = crate::event_feed::Feed::attach(&store.client());
        let session = session::Id::new("ses_one").unwrap();
        let subscriber = events
            .subscribe(
                crate::event_feed::Scope::Session(session.clone()),
                None,
                || {},
            )
            .unwrap();
        let mut publisher = Publisher::new(
            service,
            events,
            ycoding_schema::location::Ref::decode(
                &parse_json(r#"{"directory":"/project"}"#).unwrap(),
            )
            .unwrap(),
            session,
            session_message::Id::new("msg_batch").unwrap(),
            "openai".into(),
            Default::default(),
        );

        publisher
            .push(
                Event::TextStart(BlockEvent {
                    id: "t1".into(),
                    provider_metadata: None,
                }),
                1_000,
            )
            .await
            .unwrap();
        publisher
            .push(
                Event::TextDelta(DeltaEvent {
                    id: "t1".into(),
                    text: "first".into(),
                    provider_metadata: None,
                }),
                1_000,
            )
            .await
            .unwrap();
        assert_eq!(drain_text_deltas(&subscriber), vec!["first"]);

        publisher
            .push(
                Event::TextDelta(DeltaEvent {
                    id: "t1".into(),
                    text: " second".into(),
                    provider_metadata: None,
                }),
                1_002,
            )
            .await
            .unwrap();
        publisher
            .push(
                Event::TextDelta(DeltaEvent {
                    id: "t1".into(),
                    text: " third".into(),
                    provider_metadata: None,
                }),
                1_005,
            )
            .await
            .unwrap();
        assert!(
            drain_text_deltas(&subscriber).is_empty(),
            "subsequent small deltas within the batch window must coalesce instead of emitting immediately"
        );

        publisher
            .push(
                Event::TextDelta(DeltaEvent {
                    id: "t1".into(),
                    text: " fourth".into(),
                    provider_metadata: None,
                }),
                1_015,
            )
            .await
            .unwrap();
        assert_eq!(drain_text_deltas(&subscriber), vec![" second third fourth"]);

        publisher
            .push(
                Event::TextDelta(DeltaEvent {
                    id: "t1".into(),
                    text: "x".into(),
                    provider_metadata: None,
                }),
                1_020,
            )
            .await
            .unwrap();
        let large = "y".repeat(4_096);
        publisher
            .push(
                Event::TextDelta(DeltaEvent {
                    id: "t1".into(),
                    text: large.as_str().into(),
                    provider_metadata: None,
                }),
                1_021,
            )
            .await
            .unwrap();
        assert_eq!(drain_text_deltas(&subscriber), vec![format!("x{large}")]);

        publisher
            .push(
                Event::TextDelta(DeltaEvent {
                    id: "t1".into(),
                    text: " tail".into(),
                    provider_metadata: None,
                }),
                1_999,
            )
            .await
            .unwrap();
        assert!(drain_text_deltas(&subscriber).is_empty());
        assert_eq!(
            publisher.pending_flush_delay_ms(1_999),
            Some(1),
            "the first dirty second expires before the tail batch"
        );
        publisher
            .push(
                Event::ToolInputStart(ToolInputEvent {
                    id: "call_1".into(),
                    name: "shell".into(),
                    provider_executed: None,
                    provider_metadata: None,
                }),
                1_999,
            )
            .await
            .unwrap();
        assert_eq!(
            drain_text_deltas(&subscriber),
            vec![" tail"],
            "tool transition must flush buffered text immediately without waiting for batch window"
        );
    }

    #[compio::test]
    async fn visible_text_checkpoints_incrementally_and_recovers_contiguously_after_crash_without_replay()
     {
        use ycoding_ai::llm::{BlockEvent, DeltaEvent, ToolInputEvent};

        let store = test_support::store();
        let service = Service::new(store.client());
        let events = crate::event_feed::Feed::attach(&store.client());
        let session = session::Id::new("ses_one").unwrap();
        service
            .publish(ycoding_store::session::NewEvent {
                id: "evt_exec_start".into(),
                aggregate_id: "ses_one".into(),
                created: 1,
                type_: "session.execution.started.1".into(),
                data: parse_json(r#"{"sessionID":"ses_one"}"#).unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(ycoding_store::session::NewEvent {
                id: "evt_step_start".into(),
                aggregate_id: "ses_one".into(),
                created: 2,
                type_: "session.step.started.1".into(),
                data: parse_json(r#"{"sessionID":"ses_one","assistantMessageID":"msg_crash","agent":"build","model":{"providerID":"openai","id":"gpt-5.6"}}"#).unwrap(),
            })
            .await
            .unwrap();

        let chunk_a = "A".repeat(32 * 1024);
        let chunk_b = "B".repeat(1_024);
        let chunk_c = "C".repeat(1_024);
        let tail_d = "D".repeat(512);
        {
            let mut publisher = Publisher::new(
                service.clone(),
                events,
                ycoding_schema::location::Ref::decode(
                    &parse_json(r#"{"directory":"/project"}"#).unwrap(),
                )
                .unwrap(),
                session.clone(),
                session_message::Id::new("msg_crash").unwrap(),
                "openai".into(),
                Default::default(),
            );
            publisher
                .push(
                    Event::ReasoningStart(BlockEvent {
                        id: "r1".into(),
                        provider_metadata: None,
                    }),
                    1_000,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::ReasoningDelta(DeltaEvent {
                        id: "r1".into(),
                        text: "PRIVATE_REASONING_SECRET".repeat(2_000).into(),
                        provider_metadata: None,
                    }),
                    2_500,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::ToolInputStart(ToolInputEvent {
                        id: "call_secret".into(),
                        name: "shell".into(),
                        provider_executed: None,
                        provider_metadata: None,
                    }),
                    2_600,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::ToolInputDelta {
                        id: "call_secret".into(),
                        name: "shell".into(),
                        text: "PRIVATE_TOOL_SECRET".repeat(2_000).into(),
                    },
                    4_000,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::TextStart(BlockEvent {
                        id: "t1".into(),
                        provider_metadata: None,
                    }),
                    5_000,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::TextDelta(DeltaEvent {
                        id: "t1".into(),
                        text: chunk_a.as_str().into(),
                        provider_metadata: None,
                    }),
                    5_000,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::TextDelta(DeltaEvent {
                        id: "t1".into(),
                        text: chunk_b.as_str().into(),
                        provider_metadata: None,
                    }),
                    5_100,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::TextDelta(DeltaEvent {
                        id: "t1".into(),
                        text: chunk_c.as_str().into(),
                        provider_metadata: None,
                    }),
                    6_200,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::TextDelta(DeltaEvent {
                        id: "t1".into(),
                        text: tail_d.as_str().into(),
                        provider_metadata: None,
                    }),
                    6_300,
                )
                .await
                .unwrap();
            publisher.settle().await.unwrap();
        }

        let compaction_checkpoints = store
            .client()
            .snapshot()
            .unwrap()
            .scan::<ycoding_store::session::TranscriptCheckpointTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                32,
            )
            .unwrap();
        assert!(
            compaction_checkpoints.is_empty(),
            "draft checkpointing must stay separate from session_transcript_checkpoint"
        );

        let all_kv: Vec<(String, String)> = store
            .client()
            .snapshot()
            .unwrap()
            .scan::<ycoding_store::resources::KvTable>(
                std::ops::Bound::Unbounded,
                std::ops::Bound::Unbounded,
                512,
            )
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row.key.to_utf8().unwrap_or_default(),
                    ycoding_schema::stringify_json(row.value.value()),
                )
            })
            .collect();
        assert!(
            all_kv
                .iter()
                .any(|(key, _)| key.starts_with("session-draft:")),
            "expected durable visible-text draft checkpoint rows in KvTable"
        );
        for (key, value) in &all_kv {
            assert!(
                !key.contains("PRIVATE_REASONING_SECRET")
                    && !value.contains("PRIVATE_REASONING_SECRET"),
                "private reasoning must never persist into draft storage"
            );
            assert!(
                !key.contains("PRIVATE_TOOL_SECRET") && !value.contains("PRIVATE_TOOL_SECRET"),
                "transient tool arguments must never persist into draft storage"
            );
        }

        assert_eq!(service.reconcile_interrupted(10_000).await.unwrap(), 1);
        let (_, session_message::Info::Assistant(assistant)) = service
            .message(&session_message::Id::new("msg_crash").unwrap())
            .unwrap()
            .unwrap()
        else {
            panic!("expected assistant message")
        };
        let expected = format!("{chunk_a}{chunk_b}{chunk_c}");
        let recovered = assistant
            .content
            .iter()
            .find_map(|part| match part {
                session_message::AssistantContent::Text(text) => Some(text.text.to_utf8().unwrap()),
                _ => None,
            })
            .unwrap_or_default();
        assert_eq!(recovered, expected);
        let error = assistant.error.expect("interrupted step error");
        assert_eq!(error.r#type.as_str(), Some("interrupted"));
        assert!(
            error
                .message
                .as_str()
                .is_some_and(|message| message.contains("partial")),
            "recovered partial text must be accurately marked: {:?}",
            error.message
        );
        assert!(
            draft_kv_rows(&store).is_empty(),
            "crash recovery must atomically retire draft rows"
        );
        assert_eq!(service.reconcile_interrupted(10_001).await.unwrap(), 0);
    }

    #[compio::test]
    async fn finalization_and_deletion_atomically_retire_active_drafts() {
        use ycoding_ai::llm::{BlockEvent, DeltaEvent};

        let store = test_support::store();
        let service = Service::new(store.client());
        let events = crate::event_feed::Feed::attach(&store.client());
        for (sess, msg) in [("ses_one", "msg_fin"), ("ses_two", "msg_del")] {
            service
                .publish(ycoding_store::session::NewEvent {
                    id: format!("evt_exec_{sess}").into(),
                    aggregate_id: sess.into(),
                    created: 1,
                    type_: "session.execution.started.1".into(),
                    data: parse_json(&format!(r#"{{"sessionID":"{sess}"}}"#)).unwrap(),
                })
                .await
                .unwrap();
            service
                .publish(ycoding_store::session::NewEvent {
                    id: format!("evt_step_{sess}").into(),
                    aggregate_id: sess.into(),
                    created: 2,
                    type_: "session.step.started.1".into(),
                    data: parse_json(&format!(
                        r#"{{"sessionID":"{sess}","assistantMessageID":"{msg}","agent":"build","model":{{"providerID":"openai","id":"gpt-5.6"}}}}"#
                    ))
                    .unwrap(),
                })
                .await
                .unwrap();
        }

        let big = "Z".repeat(33 * 1024);
        let mut pub_fin = Publisher::new(
            service.clone(),
            events.clone(),
            ycoding_schema::location::Ref::decode(
                &parse_json(r#"{"directory":"/project"}"#).unwrap(),
            )
            .unwrap(),
            session::Id::new("ses_one").unwrap(),
            session_message::Id::new("msg_fin").unwrap(),
            "openai".into(),
            Default::default(),
        );
        pub_fin
            .push(
                Event::TextStart(BlockEvent {
                    id: "t1".into(),
                    provider_metadata: None,
                }),
                100,
            )
            .await
            .unwrap();
        pub_fin
            .push(
                Event::TextDelta(DeltaEvent {
                    id: "t1".into(),
                    text: big.as_str().into(),
                    provider_metadata: None,
                }),
                100,
            )
            .await
            .unwrap();
        assert!(
            !draft_kv_rows(&store).is_empty(),
            "expected active draft before finalization"
        );
        pub_fin
            .push(
                Event::TextEnd(BlockEvent {
                    id: "t1".into(),
                    provider_metadata: None,
                }),
                110,
            )
            .await
            .unwrap();
        pub_fin.settle().await.unwrap();
        assert!(
            draft_kv_rows(&store).is_empty(),
            "finalizing text must atomically retire its draft rows"
        );

        let mut pub_del = Publisher::new(
            service.clone(),
            events,
            ycoding_schema::location::Ref::decode(
                &parse_json(r#"{"directory":"/project"}"#).unwrap(),
            )
            .unwrap(),
            session::Id::new("ses_two").unwrap(),
            session_message::Id::new("msg_del").unwrap(),
            "openai".into(),
            Default::default(),
        );
        pub_del
            .push(
                Event::TextStart(BlockEvent {
                    id: "t1".into(),
                    provider_metadata: None,
                }),
                200,
            )
            .await
            .unwrap();
        pub_del
            .push(
                Event::TextDelta(DeltaEvent {
                    id: "t1".into(),
                    text: big.as_str().into(),
                    provider_metadata: None,
                }),
                200,
            )
            .await
            .unwrap();
        assert!(
            !draft_kv_rows(&store).is_empty(),
            "expected active draft before deletion"
        );
        service
            .remove(&session::Id::new("ses_two").unwrap())
            .await
            .unwrap();
        assert!(
            draft_kv_rows(&store).is_empty(),
            "deleting a session must atomically retire all its draft rows"
        );
    }

    #[compio::test]
    async fn orderly_shutdown_flushes_live_draft_and_pressure_caps_batch_window() {
        use crate::exec::governor::PressureBand;
        use ycoding_ai::llm::{BlockEvent, DeltaEvent};

        assert_eq!(super::delta_batch_window_ms_for(PressureBand::Normal), 12);
        assert_eq!(super::delta_batch_window_ms_for(PressureBand::Elevated), 32);
        assert_eq!(super::delta_batch_window_ms_for(PressureBand::High), 32);
        assert_eq!(super::delta_batch_window_ms_for(PressureBand::Critical), 32);

        let store = test_support::store();
        let service = Service::new(store.client());
        let events = crate::event_feed::Feed::attach(&store.client());
        let location = ycoding_schema::location::Ref::decode(
            &parse_json(r#"{"directory":"/project"}"#).unwrap(),
        )
        .unwrap();
        let session = session::Id::new("ses_one").unwrap();
        let assistant = session_message::Id::new("msg_shutdown").unwrap();
        service
            .publish(ycoding_store::session::NewEvent {
                id: "evt_exec_sd".into(),
                aggregate_id: "ses_one".into(),
                created: 1,
                type_: "session.execution.started.1".into(),
                data: parse_json(r#"{"sessionID":"ses_one"}"#).unwrap(),
            })
            .await
            .unwrap();
        service
            .publish(ycoding_store::session::NewEvent {
                id: "evt_step_sd".into(),
                aggregate_id: "ses_one".into(),
                created: 2,
                type_: "session.step.started.1".into(),
                data: parse_json(r#"{"sessionID":"ses_one","assistantMessageID":"msg_shutdown","agent":"build","model":{"providerID":"openai","id":"gpt-5.6"}}"#).unwrap(),
            })
            .await
            .unwrap();

        let subscriber = events
            .subscribe(
                crate::event_feed::Scope::Session(session.clone()),
                None,
                || {},
            )
            .unwrap();
        let live_draft = crate::session::draft::LiveDraft::default();
        let big = "S".repeat(33 * 1024);
        {
            let mut publisher = Publisher::new(
                service.clone(),
                events.clone(),
                location.clone(),
                session.clone(),
                assistant.clone(),
                "openai".into(),
                Default::default(),
            )
            .with_live_draft(live_draft.clone());
            publisher
                .push(
                    Event::TextStart(BlockEvent {
                        id: "t1".into(),
                        provider_metadata: None,
                    }),
                    100,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::TextDelta(DeltaEvent {
                        id: "t1".into(),
                        text: big.as_str().into(),
                        provider_metadata: None,
                    }),
                    100,
                )
                .await
                .unwrap();
            publisher
                .push(
                    Event::TextDelta(DeltaEvent {
                        id: "t1".into(),
                        text: " trailing".into(),
                        provider_metadata: None,
                    }),
                    102,
                )
                .await
                .unwrap();
            publisher.settle().await.unwrap();
            assert_eq!(drain_text_deltas(&subscriber), vec![big.clone()]);
            assert!(!draft_kv_rows(&store).is_empty());
        }

        super::flush_live_draft(
            &service,
            &events,
            &location,
            &session,
            &assistant,
            &live_draft,
            105,
        )
        .await
        .unwrap();
        assert_eq!(drain_text_deltas(&subscriber), vec![" trailing"]);
        assert!(draft_kv_rows(&store).is_empty());
        let (_, session_message::Info::Assistant(info)) =
            service.message(&assistant).unwrap().unwrap()
        else {
            panic!("expected assistant message");
        };
        let saved = info
            .content
            .iter()
            .find_map(|part| match part {
                session_message::AssistantContent::Text(text) => Some(text.text.to_utf8().unwrap()),
                _ => None,
            })
            .unwrap_or_default();
        assert_eq!(saved, format!("{big} trailing"));
    }

    #[test]
    fn a_delta_far_above_the_record_limit_is_checkpointed_in_small_chunks() {
        let delta = "\u{e9}a".repeat(24 * 1024 * 1024);
        let chunks = super::split_utf8_chunks(&delta, crate::session::draft::CHECKPOINT_MAX_BYTES);
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk.len() <= crate::session::draft::CHECKPOINT_MAX_BYTES)
        );
        assert_eq!(chunks.concat(), delta);
    }
}
