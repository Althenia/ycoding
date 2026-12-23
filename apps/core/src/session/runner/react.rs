use crate::session::{projector, store::Service};
use crate::{event_feed, session::autonomy::verification::field};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    time::{Duration, Instant},
};
use ycoding_ai::{
    anthropic,
    llm::{self, FinishReason},
};
use ycoding_schema::{
    JsonObject, JsonValue, LosslessString, ObjectEncoder, lifecycle, schema::NonNegativeInt,
    session, session_message,
};
use ycoding_store::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot,
    session::{NewEvent, Pending, TaskTable},
    tuple_key,
};

pub(super) fn is_notice(input: &Pending) -> bool {
    if input.type_.as_str() != Some("synthetic") {
        return false;
    }
    let metadata = field(&input.data, "metadata");
    match metadata.and_then(|value| field(value, "source")) {
        Some(JsonValue::String(source)) if source.as_str() == Some("subagent_notification") => {
            matches!(
                metadata.and_then(|value| field(value, "type")),
                Some(JsonValue::String(kind))
                    if matches!(kind.as_str(), Some("handback" | "progress" | "completed"))
            )
        }
        None => matches!(
            field(&input.data, "description"),
            Some(JsonValue::String(description)) if description.as_str() == Some("TeamView update")
        ),
        _ => false,
    }
}

pub(super) fn is_wake_notice(input: &Pending) -> bool {
    fn text<'a>(metadata: Option<&'a JsonValue>, name: &str) -> Option<&'a str> {
        match metadata.and_then(|value| field(value, name)) {
            Some(JsonValue::String(value)) => value.as_str(),
            _ => None,
        }
    }
    if is_notice(input) {
        return true;
    }
    if input.type_.as_str() != Some("synthetic") {
        return false;
    }
    let metadata = field(&input.data, "metadata");
    match text(metadata, "source") {
        Some("shell") => true,
        Some("subagent_notification") => matches!(
            text(metadata, "type"),
            Some("failed" | "cancelled" | "lost" | "resumed")
        ),
        _ => false,
    }
}

pub(super) fn work_running(
    snapshot: &Snapshot,
    jobs: Option<&crate::job::Jobs>,
    session: &session::Id,
) -> Result<bool, Error> {
    for state in ["starting", "running", "supervising", "cancelling"] {
        let prefix = tuple_key(&[
            KeyPart::String(session.as_lossless()),
            KeyPart::String(&state.into()),
        ]);
        let children = snapshot.index_range::<TaskTable>(
            "session_task_parent_state_updated_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: None,
                limit: 1,
            },
        )?;
        if !children.is_empty() {
            return Ok(true);
        }
    }
    let Some(jobs) = jobs else {
        return Ok(false);
    };
    let running = jobs
        .list()
        .into_iter()
        .filter(|job| job.status == crate::job::Status::Running)
        .filter_map(|job| {
            job.metadata
                .as_ref()
                .and_then(|metadata| metadata.get("sessionID")?.as_str())
                .map(LosslessString::from)
        })
        .collect::<Vec<_>>();
    if running.is_empty() {
        return Ok(false);
    }
    let family = crate::session::family::members(
        &mut crate::session::family::Reader::Snapshot(snapshot),
        session.as_lossless(),
    )?;
    Ok(running
        .iter()
        .any(|owner| owner == session.as_lossless() || family.contains(owner)))
}

pub const MAX_RECOVERY_ATTEMPTS: u8 = super::unfinished_ending::MAX_RECOVERY_ATTEMPTS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observation {
    pub finish: Option<FinishReason>,
    pub assistant_text: bool,
    pub turn_open: bool,
    pub quiet: bool,
    pub continuation: bool,
    pub recovery_attempts: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Continue,
    Recover,
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    ToolResults,
    Answered,
    Truncated,
    Silent,
    Unsettled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub decision: Decision,
    pub basis: Basis,
}

impl Verdict {
    pub fn decision(self) -> lifecycle::Decision {
        match self.decision {
            Decision::Continue => lifecycle::Decision::Continue,
            Decision::Recover => lifecycle::Decision::Recover,
            Decision::Complete => lifecycle::Decision::Complete,
        }
    }

    pub fn basis(self) -> lifecycle::Basis {
        match self.basis {
            Basis::ToolResults => lifecycle::Basis::ToolResults,
            Basis::Answered => lifecycle::Basis::Answered,
            Basis::Truncated => lifecycle::Basis::Truncated,
            Basis::Silent => lifecycle::Basis::Silent,
            Basis::Unsettled => lifecycle::Basis::Unsettled,
        }
    }
}

pub fn evaluate(observation: &Observation) -> Verdict {
    if observation.continuation {
        return Verdict {
            decision: Decision::Continue,
            basis: Basis::ToolResults,
        };
    }
    let can_recover = observation.recovery_attempts < MAX_RECOVERY_ATTEMPTS;
    let (basis, recoverable) = match observation.finish {
        _ if observation.quiet => (Basis::Silent, false),
        None | Some(FinishReason::Incomplete) => (Basis::Unsettled, can_recover),
        Some(FinishReason::Length) => (Basis::Truncated, can_recover),
        Some(FinishReason::Unknown) if observation.assistant_text => {
            (Basis::Unsettled, can_recover)
        }
        Some(FinishReason::Stop) if observation.turn_open && can_recover => {
            (Basis::Unsettled, true)
        }
        Some(_) if observation.assistant_text => (Basis::Answered, false),
        Some(_) => (Basis::Silent, can_recover),
    };
    Verdict {
        decision: if recoverable {
            Decision::Recover
        } else {
            Decision::Complete
        },
        basis,
    }
}

pub struct Step<'a> {
    pub session: &'a session::Id,
    pub number: i64,
    pub verdict: Verdict,
    pub recovery: bool,
    pub recalled: bool,
}

pub async fn record(store: &Service, step: Step<'_>, now: i64) -> Result<(), Error> {
    let data: JsonValue = ObjectEncoder::new()
        .field("sessionID", step.session)
        .field(
            "step",
            &NonNegativeInt::new(step.number.max(0))
                .map_err(|_| Error::Rejected("Invalid lifecycle step"))?,
        )
        .field("decision", &step.verdict.decision())
        .field("basis", &step.verdict.basis())
        .field("recovery", &step.recovery)
        .field("recalled", &step.recalled)
        .finish();
    let event = NewEvent {
        id: projector::random_event_id()?.as_lossless().clone(),
        aggregate_id: step.session.as_lossless().clone(),
        created: now,
        type_: "session.lifecycle.recorded.1".into(),
        data,
    };
    store
        .client
        .submit(move |tx| {
            projector::append(tx, &event)?;
            Ok(())
        })?
        .await
}

#[derive(Clone, Default)]
pub(super) struct AsyncShells {
    pub running: BTreeMap<LosslessString, LosslessString>,
    lost: Vec<(LosslessString, LosslessString)>,
    commands: BTreeSet<(LosslessString, LosslessString)>,
    ids: BTreeSet<LosslessString>,
}

fn wait_seconds(input: &JsonValue) -> u64 {
    match field(input, "timeout_seconds") {
        None => anthropic::MAX_WAIT_SECONDS,
        Some(JsonValue::Number(value)) if value.fract() == 0.0 => {
            (*value as u64).min(anthropic::MAX_WAIT_SECONDS)
        }
        _ => 0,
    }
}

impl AsyncShells {
    pub(super) fn restore(
        messages: &mut Vec<llm::Message>,
        history: &[session_message::Info],
        jobs: &crate::job::Jobs,
        owner: &session::Id,
    ) -> Self {
        let notices = history
            .iter()
            .filter_map(|item| {
                let session_message::Info::Synthetic(notice) = item else {
                    return None;
                };
                let metadata = notice.metadata.as_ref()?;
                let (shell, call) = notice_identity(metadata)?;
                Some((notice.id.as_lossless(), (shell, call, metadata)))
            })
            .collect::<BTreeMap<_, _>>();
        let mut state = Self::default();
        let mut open = BTreeMap::new();
        let mut tail = Vec::new();
        let mut turn = 0;
        let mut commands = BTreeMap::new();
        for mut message in std::mem::take(messages) {
            match message.role {
                llm::Role::Assistant => {
                    messages.append(&mut tail);
                    turn = messages.len();
                    for part in &message.content {
                        if let llm::Part::ToolCall(call) = part
                            && background_shell(call)
                            && let Some(key) = command_key(call)
                        {
                            state.ids.insert(call.id.clone());
                            commands.insert(call.id.clone(), key);
                        }
                    }
                }
                llm::Role::Tool => {
                    if let [llm::Part::ToolResult(result)] = message.content.as_mut_slice()
                        && let Some(shell) = async_shell_id(result)
                        && commands.contains_key(&result.id)
                    {
                        open.insert(shell.clone(), (result.id.clone(), messages.len()));
                        *result = shell_result(
                            &result.id,
                            "running",
                            format!("Job {} is running.", shell.as_str().unwrap_or_default())
                                .into(),
                        );
                    }
                }
                _ => {
                    if let Some(&(shell, call, metadata)) =
                        message.id.as_ref().and_then(|id| notices.get(id))
                        && let Some((expected, start)) = open.get(shell)
                        && expected == call
                        && let [llm::Part::Text(text)] = message.content.as_slice()
                    {
                        let exit = metadata.get(&"exit".into());
                        let success = exit == Some(&JsonValue::Number(0.0))
                            && metadata.get(&"state".into())
                                == Some(&JsonValue::String("completed".into()))
                            && !["timeout", "memoryLimit"].iter().any(|key| {
                                metadata.get(&(*key).into()) == Some(&JsonValue::Bool(true))
                            });
                        let content = match exit {
                            Some(JsonValue::Number(code)) => crate::instructions::join(
                                &[
                                    text.text.clone(),
                                    format!("\nCommand exited with code {code}.").into(),
                                ],
                                "",
                            ),
                            _ => text.text.clone(),
                        };
                        finish_shell(
                            messages,
                            turn,
                            *start,
                            shell_result(
                                call,
                                if success { "completed" } else { "failed" },
                                content,
                            ),
                        );
                        open.remove(shell);
                        continue;
                    }
                    tail.push(message);
                    continue;
                }
            }
            messages.push(message);
        }
        for (shell, (call, start)) in open {
            if owns_shell(jobs, owner, &call, &shell) {
                if let Some(key) = commands.remove(&call) {
                    state.commands.insert(key);
                }
                state.running.insert(shell, call);
            } else {
                finish_shell(
                    messages,
                    turn,
                    start,
                    shell_result(&call, "failed", lost_message(&shell)),
                );
                state.lost.push((shell, call));
            }
        }
        messages.append(&mut tail);
        state
    }

    pub(super) async fn record_lost(
        &self,
        store: &Service,
        session: &session::Id,
        now: i64,
    ) -> Result<(), super::Error> {
        for (shell, call) in &self.lost {
            let metadata = ObjectEncoder::new()
                .field("source", "shell")
                .field("state", "lost")
                .field("shellID", shell)
                .field("invocationID", call)
                .finish();
            super::publish(
                store,
                session,
                None,
                "session.synthetic",
                ObjectEncoder::new()
                    .field("text", &lost_message(shell))
                    .field("metadata", &metadata)
                    .finish(),
                now,
            )
            .await?;
        }
        Ok(())
    }

    pub(super) fn duplicate(&mut self, call: &llm::ToolCall) -> bool {
        if self.ids.contains(&call.id) {
            return true;
        }
        let Some(key) = command_key(call) else {
            return false;
        };
        if background_shell(call) {
            self.ids.insert(call.id.clone());
            !self.commands.insert(key)
        } else {
            self.commands.contains(&key)
        }
    }

    pub(super) async fn wait_answer(
        &self,
        store: &Service,
        events: &event_feed::Feed,
        id: &session::Id,
        input: &JsonValue,
        sole: bool,
    ) -> Result<String, super::Error> {
        if self.running.is_empty() {
            return Ok("No call is running.".into());
        }
        let start = Instant::now();
        let seconds = wait_seconds(input);
        if sole
            && seconds > 0
            && crate::exec::timeout(
                Duration::from_secs(seconds),
                self.wait_for_input(store, events, id),
            )
            .await
            .unwrap_or(Ok(false))?
        {
            return Ok("A result arrived.".into());
        }
        Ok(format!(
            "No news. The wait ended after {} seconds.",
            start.elapsed().as_secs()
        ))
    }

    async fn wait_for_input(
        &self,
        store: &Service,
        events: &event_feed::Feed,
        id: &session::Id,
    ) -> Result<bool, super::Error> {
        let (wake, signal) = async_channel::bounded(1);
        let subscriber = events
            .subscribe_types(
                event_feed::Scope::Session(id.clone()),
                &["session.input.admitted.1", "session.input.steered.1"],
                move || {
                    let _ = wake.try_send(());
                },
            )
            .map_err(|_| super::error("event.wait", "Unable to observe incoming shell results"))?;
        loop {
            while subscriber
                .next()
                .map_err(|_| super::error("event.wait", "Input event queue overflowed"))?
                .is_some()
            {}
            let store = store.clone();
            let id = id.clone();
            let pending = crate::exec::spawn_read_blocking(move || store.pending_list(&id))
                .await
                .map_err(|_| Error::Closed)??;
            let mut steered = false;
            for item in pending.iter().filter(|item| {
                item.delivery.as_ref().and_then(LosslessString::as_str) == Some("steer")
            }) {
                steered = true;
                if item.type_.as_str() == Some("synthetic")
                    && let Some(JsonValue::Object(metadata)) = field(&item.data, "metadata")
                    && let Some((shell, call)) = notice_identity(metadata)
                    && self.running.get(shell) == Some(call)
                {
                    return Ok(true);
                }
            }
            if steered {
                return Ok(false);
            }
            signal.recv().await.map_err(|_| super::Error::Closed)?;
        }
    }
}

fn lost_message(shell: &LosslessString) -> LosslessString {
    format!(
        "Job {}: This tool call was stopped before it finished. Its outcome is unknown.",
        shell.as_str().unwrap_or_default()
    )
    .into()
}

fn async_shell_id(result: &llm::ToolResult) -> Option<LosslessString> {
    let state = field(result.provider_metadata.as_ref()?, "anthropic")?;
    let JsonValue::String(shell) = field(state, "asyncShellID")? else {
        return None;
    };
    (result.name.as_str() == Some("shell")
        && result.provider_executed != Some(true)
        && field(&result.output.as_ref()?.structured, "shellID")
            == Some(&JsonValue::String(shell.clone())))
    .then(|| shell.clone())
}

fn shell_result(call: &LosslessString, status: &str, text: LosslessString) -> llm::ToolResult {
    let value = JsonValue::String(text);
    llm::ToolResult {
        id: call.clone(),
        name: "shell".into(),
        result: if status == "failed" {
            llm::ToolResultValue::Error(value)
        } else {
            llm::ToolResultValue::Text(value)
        },
        cache: None,
        provider_executed: Some(false),
        output: None,
        provider_metadata: Some(
            ObjectEncoder::new()
                .field(
                    "anthropic",
                    &ObjectEncoder::new()
                        .field("asyncShellStatus", status)
                        .finish(),
                )
                .finish(),
        ),
    }
}

fn finish_shell(
    messages: &mut Vec<llm::Message>,
    turn: usize,
    start: usize,
    result: llm::ToolResult,
) {
    let message = llm::Message::new(llm::Role::Tool, vec![llm::Part::ToolResult(result)]);
    if start >= turn {
        messages[start] = message;
    } else {
        messages.push(message);
    }
}

pub(super) fn background_shell(call: &llm::ToolCall) -> bool {
    call.name.as_str() == Some("shell")
        && field(&call.input, "background") == Some(&JsonValue::Bool(true))
}

fn command_key(call: &llm::ToolCall) -> Option<(LosslessString, LosslessString)> {
    if call.name.as_str() != Some("shell") {
        return None;
    }
    let JsonValue::String(command) = field(&call.input, "command")? else {
        return None;
    };
    let directory = match field(&call.input, "workdir") {
        Some(JsonValue::String(directory)) => directory.clone(),
        _ => ".".into(),
    };
    Some((command.clone(), directory))
}

pub(super) fn shell_state(
    jobs: &crate::job::Jobs,
    session: &session::Id,
    call: &LosslessString,
    structured: &JsonObject,
) -> Option<JsonValue> {
    let JsonValue::String(id) = structured.get(&"shellID".into())? else {
        return None;
    };
    owns_shell(jobs, session, call, id)
        .then(|| ObjectEncoder::new().field("asyncShellID", id).finish())
}

fn owns_shell(
    jobs: &crate::job::Jobs,
    session: &session::Id,
    call: &LosslessString,
    shell: &LosslessString,
) -> bool {
    let Some(job) = shell.as_str().and_then(|id| jobs.get(id)) else {
        return false;
    };
    job.kind == "shell"
        && job.metadata.is_some_and(|metadata| {
            metadata
                .get("sessionID")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|owner| Some(owner) == session.as_lossless().as_str())
                && metadata
                    .get("invocationID")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|invocation| Some(invocation) == call.as_str())
        })
}

fn notice_identity(metadata: &JsonObject) -> Option<(&LosslessString, &LosslessString)> {
    let (
        Some(JsonValue::String(source)),
        Some(JsonValue::String(shell)),
        Some(JsonValue::String(call)),
        Some(JsonValue::String(state)),
    ) = (
        metadata.get(&"source".into()),
        metadata.get(&"shellID".into()),
        metadata.get(&"invocationID".into()),
        metadata.get(&"state".into()),
    )
    else {
        return None;
    };
    (source.as_str() == Some("shell")
        && matches!(
            state.as_str(),
            Some("completed" | "cancelled" | "error" | "lost")
        ))
    .then_some((shell, call))
}

#[cfg(test)]
mod async_shell_tests {
    use super::*;
    use crate::session::{pending, runner::messages};
    use ycoding_schema::{DomainDecode, event, parse_json, session_pending};

    #[compio::test]
    async fn wait_subscribes_before_checking_pending_and_ignores_queue() {
        let store = crate::test_support::store();
        let service = Service::new(store.client());
        let feed = crate::event_feed::Feed::attach(&store.client());
        let id = session::Id::new("ses_one").unwrap();
        let admit = |delivery: &str| pending::Request {
            id: session_message::Id::new(format!("msg_{delivery}")).unwrap(),
            session_id: id.clone(),
            input: session_pending::Message::decode(
                &parse_json(&format!(
                    r#"{{"type":"user","data":{{"text":"Reply now"}},"delivery":"{delivery}"}}"#
                ))
                .unwrap(),
            )
            .unwrap(),
            event_id: event::Id::new(format!("evt_{delivery}")).unwrap(),
            created: 1,
        };
        service.admit(admit("queue")).await.unwrap();
        let shells = AsyncShells {
            running: [("shl_1".into(), "toolu_1".into())].into(),
            ..Default::default()
        };
        let count = feed.subscribers();
        let input = parse_json("{}").unwrap();
        assert_eq!(
            shells
                .wait_answer(&service, &feed, &id, &input, false)
                .await
                .unwrap(),
            "No news. The wait ended after 0 seconds."
        );
        assert_eq!(
            AsyncShells::default()
                .wait_answer(&service, &feed, &id, &input, true)
                .await
                .unwrap(),
            "No call is running."
        );
        {
            let mut cancelled = Box::pin(shells.wait_answer(&service, &feed, &id, &input, true));
            assert!(futures_util::poll!(&mut cancelled).is_pending());
            assert_eq!(feed.subscribers(), count + 1);
        }
        assert_eq!(feed.subscribers(), count);
        let wait = shells.wait_for_input(&service, &feed, &id);
        futures_util::pin_mut!(wait);
        assert!(futures_util::poll!(&mut wait).is_pending());
        assert_eq!(feed.subscribers(), count + 1);
        service.admit(admit("steer")).await.unwrap();
        assert!(
            !crate::exec::timeout(std::time::Duration::from_secs(3), wait)
                .await
                .unwrap()
                .unwrap()
        );
        assert_eq!(feed.subscribers(), count);
        assert!(!shells.wait_for_input(&service, &feed, &id).await.unwrap());
    }

    #[test]
    fn repeat_background_calls_cannot_restart_the_same_work() {
        let mut shells = AsyncShells::default();
        let call = |id: &str, input: &str| llm::ToolCall {
            id: id.into(),
            name: "shell".into(),
            input: parse_json(input).unwrap(),
            provider_executed: None,
            provider_metadata: None,
        };
        let job = call("first", r#"{"command":"make","background":true}"#);
        assert!(!shells.duplicate(&job));
        assert!(shells.duplicate(&job));
        assert!(shells.duplicate(&call("second", r#"{"command":"make"}"#)));
        assert!(!shells.duplicate(&call(
            "third",
            r#"{"command":"make","workdir":"other","background":true}"#
        )));
    }

    #[test]
    fn wait_timeout_is_bounded_and_rejects_invalid_input() {
        for (input, limit) in [
            ("{}", 600),
            (r#"{"timeout_seconds":1}"#, 1),
            (r#"{"timeout_seconds":900}"#, 600),
            (r#"{"timeout_seconds":-1}"#, 0),
            (r#"{"timeout_seconds":"later"}"#, 0),
        ] {
            assert_eq!(wait_seconds(&parse_json(input).unwrap()), limit);
        }
    }

    #[compio::test]
    async fn shell_notice_coalesces_before_reply_and_late_failure_follows_wait() {
        let storage =
            crate::resources::downstream::IsolatedWorkspace::new("ycoding-async-shell-").unwrap();
        let attachments =
            crate::resources::attachment_store::Store::new(storage.path().to_owned()).unwrap();
        let replay = messages::Replay {
            model: ycoding_schema::model::Ref::decode(
                &parse_json(r#"{"providerID":"anthropic","id":"claude-opus-5-5"}"#).unwrap(),
            )
            .unwrap(),
            metadata_key: "anthropic".into(),
            accounts: ["msg_start".into(), "msg_wait".into()].into(),
            states: Default::default(),
            cache_shared_context: false,
        };
        let decode =
            |text: &str| session_message::Info::decode(&parse_json(text).unwrap()).unwrap();
        let started = decode(
            r#"{"type":"assistant","id":"msg_start","agent":"build","model":{"providerID":"anthropic","id":"claude-opus-5-5"},"time":{"created":1,"completed":2},"content":[{"type":"tool","id":"toolu_1","name":"shell","providerResultState":{"asyncShellID":"shl_1"},"state":{"status":"completed","input":{"command":"make","background":true},"content":[{"type":"text","text":"Detached"}],"structured":{"shellID":"shl_1"}},"time":{"created":1}}]}"#,
        );
        let wait = decode(
            r#"{"type":"assistant","id":"msg_wait","agent":"build","model":{"providerID":"anthropic","id":"claude-opus-5-5"},"time":{"created":2,"completed":3},"content":[{"type":"tool","id":"toolu_w","name":"wait","state":{"status":"completed","input":{},"content":[{"type":"text","text":"A result arrived."}],"structured":{}},"time":{"created":2}}]}"#,
        );
        let user =
            decode(r#"{"type":"user","id":"msg_new","text":"summary","time":{"created":3}}"#);
        let notice = decode(
            r#"{"type":"synthetic","id":"msg_done","metadata":{"source":"shell","shellID":"shl_1","invocationID":"toolu_1","state":"completed","exit":7},"text":"build failed","time":{"created":4}}"#,
        );
        let jobs = crate::job::Jobs::new();
        jobs.start(crate::job::StartInput {
            id: Some("shl_1".into()),
            kind: "shell".into(),
            title: Some("make".into()),
            metadata: Some(serde_json::Map::from_iter([
                ("sessionID".into(), "ses_one".into()),
                ("invocationID".into(), "toolu_1".into()),
            ])),
            run: Box::pin(std::future::pending()),
        })
        .unwrap();
        let history = [started.clone()];
        let mut input = messages::convert(&history, &attachments, &replay, None);
        let owner = session::Id::new("ses_one").unwrap();
        let mut fork = input.clone();
        let forked = AsyncShells::restore(
            &mut fork,
            &history,
            &jobs,
            &session::Id::new("ses_two").unwrap(),
        );
        assert!(forked.running.is_empty());
        assert_eq!(forked.lost.len(), 1);
        let mut active = AsyncShells::restore(&mut input, &history, &jobs, &owner);
        assert_eq!(active.running.len(), 1);
        let [llm::Part::ToolResult(running)] = input[1].content.as_slice() else {
            panic!()
        };
        assert_eq!(
            running.result.to_text().as_str(),
            Some("Job shl_1 is running.")
        );
        let again = llm::ToolCall {
            id: "another".into(),
            name: "shell".into(),
            input: parse_json(r#"{"command":"make","background":true}"#).unwrap(),
            provider_executed: None,
            provider_metadata: None,
        };
        assert!(active.duplicate(&again));
        jobs.shutdown().await.unwrap();
        let run = |history: &[session_message::Info]| {
            let mut input = messages::convert(history, &attachments, &replay, None);
            let mut shells =
                AsyncShells::restore(&mut input, history, &crate::job::Jobs::new(), &owner);
            assert!(shells.running.is_empty());
            assert!(!shells.duplicate(&again));
            input
        };
        let lost = run(std::slice::from_ref(&started));
        let lost_late = run(&[started.clone(), wait.clone(), user.clone()]);
        assert_eq!(lost_late.len(), 6);
        let [llm::Part::ToolResult(unknown)] = &lost_late[4].content[..] else {
            panic!()
        };
        assert!(matches!(&unknown.result, llm::ToolResultValue::Error(_)));
        let mut spoofed = notice.clone();
        let session_message::Info::Synthetic(item) = &mut spoofed else {
            panic!()
        };
        item.metadata
            .as_mut()
            .unwrap()
            .insert("invocationID".into(), JsonValue::String("other".into()));
        let unmatched = run(&[started.clone(), spoofed]);
        assert_eq!(unmatched[2].role, llm::Role::User);
        let [llm::Part::ToolResult(unknown)] = &unmatched[1].content[..] else {
            panic!()
        };
        assert!(
            unknown
                .result
                .to_text()
                .as_str()
                .unwrap()
                .contains("unknown")
        );
        let fast = run(&[started.clone(), notice.clone()]);
        let late = run(&[started, wait, user, notice]);
        let [llm::Part::ToolResult(result)] = &lost[1].content[..] else {
            panic!()
        };
        assert!(
            result
                .result
                .to_text()
                .as_str()
                .unwrap()
                .contains("unknown")
        );
        assert_eq!(fast.len(), 2);
        assert_eq!(late.len(), 6);
        assert_eq!(late[5].role, llm::Role::User);
        for message in [&fast[1], &late[4]] {
            let [llm::Part::ToolResult(result)] = &message.content[..] else {
                panic!()
            };
            assert_eq!(result.id.as_str(), Some("toolu_1"));
            assert!(matches!(result.result, llm::ToolResultValue::Error(_)));
            assert!(
                result
                    .result
                    .to_text()
                    .as_str()
                    .unwrap()
                    .contains("build failed")
            );
        }
    }
}
