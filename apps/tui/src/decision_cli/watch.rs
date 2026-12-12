use super::{
    Result, command::Options, error, family, native, select_decisions, shell_command, text,
};
use compio::time::timeout;
use futures_util::{FutureExt, future::try_join_all, select};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};
use ycoding_client::Client;

async fn timeout_at<F: std::future::Future>(
    deadline: Instant,
    future: F,
) -> std::result::Result<F::Output, compio::time::Elapsed> {
    timeout(deadline.saturating_duration_since(Instant::now()), future).await
}

const ACTIVE_TASKS: &[&str] = &[
    "starting",
    "running",
    "waiting",
    "cancelling",
    "supervising",
];

#[derive(Clone)]
struct Start {
    seq: u64,
    id: String,
    created: i64,
}
#[derive(Default, Clone)]
struct Execution {
    start: Option<Start>,
    inputs: Vec<String>,
    calls: usize,
    latest: Option<String>,
}

struct Watch<'a> {
    options: &'a Options,
    title: Option<String>,
    cursor: Option<u64>,
    future_cursor: Option<Option<u64>>,
    family: Option<family::Watch>,
    execution: Option<Execution>,
    promoted: Option<u64>,
    admission: &'static str,
    checked_input: bool,
    receipt: Option<Value>,
    superseded: bool,
    work_seq: Option<u64>,
    ended: bool,
    settled: Option<Value>,
}

struct Assessment {
    work: Value,
    executing: bool,
    active: BTreeSet<String>,
}

pub(super) async fn run(
    target: &mut crate::launch::Target,
    client: &mut Client,
    options: Options,
) -> Result<u8> {
    let deadline = Instant::now() + options.timeout;
    let reserve = Duration::from_secs(5).min(options.timeout / 5);
    let checkpoint = options
        .checkpoint
        .as_deref()
        .map(|value| family::Checkpoint::decode(value, &options.id, options.after))
        .transpose()?;
    let cursor = options.after.or_else(|| {
        checkpoint
            .as_ref()?
            .cursors
            .get(&options.id)
            .copied()
            .flatten()
    });
    let mut state = Watch {
        options: &options,
        title: None,
        cursor,
        future_cursor: None,
        family: options
            .family
            .then(|| family::Watch::new(&options.id, checkpoint)),
        execution: None,
        promoted: None,
        admission: "not-seen",
        checked_input: false,
        receipt: None,
        superseded: false,
        work_seq: None,
        ended: false,
        settled: None,
    };
    let result = match timeout_at(deadline, state.observe(target, client, deadline - reserve)).await
    {
        Ok(Ok(value)) => value,
        Err(_) if state.title.is_some() => state.expired(),
        Err(_) => {
            return Err(error(format!(
                "Session lookup did not complete within {}s",
                options.timeout.as_secs()
            )));
        }
        Ok(Err(failure)) => return Err(failure),
    };
    let code = match result["outcome"].as_str() {
        Some("decision") => 2,
        Some("timeout") => 3,
        _ => 0,
    };
    if options.json {
        super::write_line(&result.to_string())?;
    } else {
        super::write_line(&text::watch(
            &options,
            state.title.as_deref().unwrap_or(&options.id),
            &result,
        ))?;
    }
    Ok(code)
}

impl Watch<'_> {
    fn id(&self) -> &str {
        &self.options.id
    }

    async fn observe(
        &mut self,
        target: &mut crate::launch::Target,
        client: &mut Client,
        wait_until: Instant,
    ) -> Result<Value> {
        let session = native::session(client, "session.get", self.id())
            .await
            .map_err(|failure| error(native::message(&failure)))?;
        if session["id"] != self.id() {
            return Err(error("The server returned a different Session"));
        }
        if self.options.family && session.get("parentID").is_some() {
            return Err(error("--family requires a root Session"));
        }
        self.title = Some(native::string(&session, "title")?.to_owned());
        if self.cursor.is_none()
            && self.options.input.is_none()
            && self.options.checkpoint.is_none()
        {
            self.cursor =
                native::snapshot(client, self.id(), 1).await?["watermark"]["seq"].as_u64();
        }
        if self.options.after.is_some() && self.options.checkpoint.is_none() {
            let watermark =
                native::snapshot(client, self.id(), 1).await?["watermark"]["seq"].as_u64();
            if self.cursor > watermark {
                self.future_cursor = Some(watermark);
            }
        }
        match self.watch(target, client, wait_until).await {
            Ok(outcome) => Ok(outcome),
            Err(failure)
                if failure.to_string() == family::AHEAD
                    || failure.to_string().starts_with("Input ") =>
            {
                Err(failure)
            }
            Err(failure) => {
                let after = self.anchor();
                let checkpoint = self
                    .checkpoint(after, &[])
                    .or_else(|| self.options.checkpoint.clone());
                Err(error(format!(
                    "{}; resume with: {}",
                    native::message(&failure),
                    shell_command(&self.options.resume(after, checkpoint.as_deref(), true))
                )))
            }
        }
    }

    async fn watch(
        &mut self,
        target: &mut crate::launch::Target,
        client: &mut Client,
        wait_until: Instant,
    ) -> Result<Value> {
        let mut initial = true;
        for attempt in 0..=10 {
            let mut events = match timeout_at(wait_until, native::events(client)).await {
                Ok(Ok(events)) => events,
                Err(_) => return self.timed_out(client).await,
                Ok(Err(failure)) if !initial && native::retryable(&failure) => {
                    *client = target.connect_operator().await?;
                    continue;
                }
                Ok(Err(failure)) => return Err(failure),
            };
            if let Some(family) = &mut self.family {
                family
                    .sync(client, &self.options.id, self.options.after, !initial)
                    .await?;
                if initial {
                    self.read_work(client).await?;
                }
            }
            initial = false;
            let mut dirty = true;
            loop {
                if dirty && let Some(value) = self.evaluate(client).await? {
                    return Ok(value);
                }
                dirty = false;
                enum Wake {
                    Stream(Result<Option<Value>>),
                    Family(Box<native::Read>),
                }
                let wake = timeout_at(wait_until, async {
                    if let Some(family) = &mut self.family {
                        select! {
                            event = native::next(&mut events).fuse() => Wake::Stream(event),
                            event = family.readers.next().fuse() => Wake::Family(Box::new(event)),
                        }
                    } else {
                        Wake::Stream(native::next(&mut events).await)
                    }
                })
                .await;
                match wake {
                    Err(_) => return self.timed_out(client).await,
                    Ok(Wake::Stream(Ok(Some(event)))) => {
                        let ty = native::kind(&event);
                        if ty.ends_with(".delta") || ty == "session.tool.progress" {
                            continue;
                        }
                        if event["sourceEpoch"]
                            .as_str()
                            .is_some_and(|epoch| epoch != client.source_epoch())
                        {
                            continue;
                        }
                        if !(self.family.is_some() && ty == "session.created"
                            || native::owner(&event).is_some_and(|id| self.in_scope(id)))
                        {
                            continue;
                        }
                        if let Some(family) = &mut self.family {
                            family.notice(&event);
                            family
                                .sync(client, &self.options.id, self.options.after, false)
                                .await?;
                        }
                        dirty = true;
                    }
                    Ok(Wake::Stream(Ok(None))) => break,
                    Ok(Wake::Stream(Err(failure))) if native::retryable(&failure) => {
                        if !matches!(
                            native::source(&failure),
                            Some(ycoding_client::Error::ResyncRequired(_))
                        ) {
                            *client = target.connect_operator().await?;
                        }
                        break;
                    }
                    Ok(Wake::Stream(Err(failure))) => return Err(failure),
                    Ok(Wake::Family(event)) => {
                        if let Some(family) = &mut self.family
                            && family.log(&self.options.id, *event)?
                        {
                            family
                                .sync(client, &self.options.id, self.options.after, false)
                                .await?;
                            dirty = true;
                        }
                    }
                }
            }
            if attempt == 10 {
                break;
            }
        }
        Err(error("The server event stream keeps closing"))
    }

    fn in_scope(&self, id: &str) -> bool {
        id == self.id()
            || self
                .family
                .as_ref()
                .is_some_and(|family| family.scope.iter().any(|other| other == id))
    }

    async fn evaluate(&mut self, client: &Client) -> Result<Option<Value>> {
        self.correlate(client).await?;
        if self.settled.is_none()
            && !self.checked_input
            && self.options.input.is_some()
            && self.options.after.is_some()
            && self.promoted.is_none()
        {
            self.checked_input = true;
            let snapshot = native::snapshot(client, self.id(), 200).await?;
            if native::array(&snapshot, "messages")?.iter().any(|item| {
                item["type"] == "user" && item["id"].as_str() == self.options.input.as_deref()
            }) {
                self.correlate(client).await?;
                if self.settled.is_none() && self.promoted.is_none() {
                    return Err(error(format!(
                        "Input {} ran at or before --after {}; rerun without --after",
                        self.options.input.as_deref().unwrap_or_default(),
                        self.options.after.unwrap_or_default()
                    )));
                }
            }
        }
        if self.settled.is_some() {
            return self.report(client).await.map(Some);
        }
        let decisions = self.decisions(client).await?;
        if decisions.actionable() {
            let mut value = self.result("decision", &[]);
            decisions.write(&mut value);
            return Ok(Some(value));
        }
        self.drain_family(client).await?;
        while self
            .family
            .as_ref()
            .is_some_and(|family| !family.changes(&BTreeSet::new()).is_empty())
        {
            self.correlate(client).await?;
            if self.settled.is_some() {
                return self.report(client).await.map(Some);
            }
            let revision = self.family.as_ref().map(|family| family.revision);
            let assessed = self.assess(client, false, false, true).await?;
            self.drain_family(client).await?;
            if let Some(family) = &self.family
                && Some(family.revision) == revision
            {
                let changes = family.changes(&assessed.active);
                if !changes.is_empty() {
                    let mut value = self.result("family", &changes);
                    value["changes"] = json!(changes);
                    value["work"] = assessed.work;
                    if self.options.input.is_some() {
                        value["inputID"] = json!(self.options.input);
                        value["input"] = json!(self.admission);
                    }
                    return Ok(Some(value));
                }
                break;
            }
        }
        Ok(None)
    }

    async fn drain_family(&mut self, client: &Client) -> Result<()> {
        if let Some(family) = &mut self.family {
            while let Some(event) = family.readers.next().now_or_never() {
                family.log(&self.options.id, event)?;
            }
            if family.needs_readers() {
                family
                    .sync(client, &self.options.id, self.options.after, false)
                    .await?;
            }
        }
        Ok(())
    }

    async fn decisions(&self, client: &Client) -> Result<super::Selection> {
        let list = native::machine(client, "decision.list", json!({})).await?;
        select_decisions(
            native::array(&list, "data")?.iter().filter(|item| {
                item["sessionID"]
                    .as_str()
                    .is_some_and(|id| self.in_scope(id))
            }),
            self.options.json,
        )
    }

    async fn correlate(&mut self, client: &Client) -> Result<()> {
        let mut log = native::log(
            client,
            self.id(),
            self.future_cursor.unwrap_or(self.cursor),
            false,
        )
        .await?;
        while let Some(event) = native::next(&mut log).await? {
            let kind = native::kind(&event);
            if kind == "log.synced" {
                let watermark = event["seq"].as_u64();
                if self.future_cursor.is_some() {
                    self.future_cursor = (watermark < self.cursor).then_some(watermark);
                }
                self.cursor = self.cursor.max(watermark);
                continue;
            }
            let seq = native::sequence(&event);
            if seq <= self.cursor {
                continue;
            }
            self.track(&event);
            self.cursor = seq;
            self.future_cursor = None;
            let data = &event["data"];
            match kind {
                "session.deleted" => {
                    return Err(error(format!("Session was deleted: {}", self.id())));
                }
                "session.input.admitted"
                    if data["inputID"]
                        .as_str()
                        .is_some_and(|id| Some(id) == self.options.input.as_deref())
                        && self.admission == "not-seen" =>
                {
                    self.admission = "admitted"
                }
                "session.execution.started" => {
                    if self.promoted.is_some() {
                        self.settled = Some(self.unknown());
                        return Ok(());
                    }
                    self.execution = Some(Execution {
                        start: Some(start(&event)?),
                        ..Execution::default()
                    });
                }
                "session.input.promoted" | "session.input.consumed" => {
                    let ids = inputs(&event)?;
                    let execution = self.execution.get_or_insert_with(Execution::default);
                    for id in ids {
                        if !execution.inputs.contains(&id) {
                            execution.inputs.push(id);
                        }
                    }
                    if self.promoted.is_none()
                        && self
                            .options
                            .input
                            .as_ref()
                            .is_some_and(|id| execution.inputs.contains(id))
                    {
                        self.promoted = seq;
                        self.admission = "promoted";
                        if execution.start.is_none() {
                            drop(log);
                            let current = execution.clone();
                            self.execution = Some(
                                self.locate(client, seq.unwrap_or_default(), current)
                                    .await?,
                            );
                            log = native::log(client, self.id(), self.cursor, false).await?;
                        }
                    }
                }
                "session.tool.called" => {
                    if let Some(execution) = &mut self.execution {
                        execution.calls += 1;
                    }
                }
                "session.text.ended" => {
                    if let Some(execution) = &mut self.execution {
                        execution.latest = data["text"].as_str().map(str::to_owned);
                    }
                }
                "session.dots.instruction.rejected"
                    if self.promoted.is_none()
                        && data["inputID"]
                            .as_str()
                            .is_some_and(|id| Some(id) == self.options.input.as_deref()) =>
                {
                    self.settled = Some(
                        json!({"status":"rejected","inputIDs":[data["inputID"]],"settledAt":timestamp(&event)?,"endEvent":reference(&event),"reason":data["reason"]}),
                    );
                    return Ok(());
                }
                kind if native::terminal(kind) => {
                    if self.options.input.is_some() && self.promoted.is_none() {
                        self.execution = None;
                        continue;
                    }
                    drop(log);
                    let proof = if let Some(start) = self
                        .execution
                        .as_ref()
                        .and_then(|execution| execution.start.as_ref())
                    {
                        let mut proof =
                            native::log(client, self.id(), start.seq.checked_sub(1), false).await?;
                        match native::next(&mut proof).await {
                            Ok(item) => item.is_some_and(|item| {
                                native::sequence(&item) == Some(start.seq) && item["id"] == start.id
                            }),
                            Err(failure)
                                if matches!(
                                    native::source(&failure),
                                    Some(ycoding_client::Error::ResyncRequired(
                                        "log watermark changed"
                                    ))
                                ) =>
                            {
                                false
                            }
                            Err(failure) => return Err(failure),
                        }
                    } else {
                        false
                    };
                    self.settled = Some(if self.options.input.is_some() && !proof {
                        self.unknown()
                    } else {
                        settlement(&event, self.execution.as_ref().filter(|_| proof))?
                    });
                    self.execution = None;
                    return Ok(());
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn locate(
        &self,
        client: &Client,
        stop: u64,
        mut current: Execution,
    ) -> Result<Execution> {
        let mut scan = native::log(client, self.id(), None, false).await?;
        let mut previous: Option<Execution> = None;
        while let Some(event) = native::next(&mut scan).await? {
            if native::sequence(&event).is_none_or(|seq| seq >= stop) {
                break;
            }
            match native::kind(&event) {
                "session.execution.started" => {
                    previous = Some(Execution {
                        start: Some(start(&event)?),
                        ..Execution::default()
                    })
                }
                kind if native::terminal(kind) => previous = None,
                "session.input.promoted" | "session.input.consumed" => {
                    if let Some(previous) = &mut previous {
                        for id in inputs(&event)? {
                            if !previous.inputs.contains(&id) {
                                previous.inputs.push(id);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(mut previous) = previous {
            current.start = previous.start;
            previous.inputs.retain(|id| !current.inputs.contains(id));
            previous.inputs.append(&mut current.inputs);
            current.inputs = previous.inputs;
        }
        Ok(current)
    }

    fn unknown(&self) -> Value {
        json!({"status":"unknown","inputIDs":[self.options.input]})
    }

    fn track(&mut self, event: &Value) {
        let seq = native::sequence(event);
        if seq <= self.work_seq {
            return;
        }
        self.work_seq = seq;
        match native::kind(event) {
            "session.work.completed" => {
                self.receipt = Some(
                    json!({"id":event["id"],"seq":seq,"inputID":event["data"]["inputID"],"assistantMessageID":event["data"]["assistantMessageID"]}),
                );
                self.superseded = false;
            }
            "session.input.admitted" | "session.execution.started" => {
                self.superseded |= self.receipt.is_some()
            }
            kind if native::terminal(kind) => self.ended = true,
            _ => {}
        }
    }

    async fn read_work(&mut self, client: &Client) -> Result<()> {
        let mut log = native::log(client, self.id(), None, false).await?;
        while let Some(event) = native::next(&mut log).await? {
            self.track(&event);
        }
        Ok(())
    }

    async fn tail(&mut self, client: &Client) -> Result<bool> {
        let mut log = native::log(client, self.id(), self.cursor, false).await?;
        let mut reopened = false;
        while let Some(event) = native::next(&mut log).await? {
            if native::sequence(&event).is_none() {
                continue;
            }
            self.track(&event);
            let kind = native::kind(&event);
            if kind == "session.execution.started" {
                reopened = true;
            }
            if native::terminal(kind) {
                reopened = false;
            }
        }
        Ok(reopened)
    }

    async fn report(&mut self, client: &Client) -> Result<Value> {
        let execution = self
            .settled
            .as_ref()
            .ok_or_else(|| error("Missing execution settlement"))?;
        if !matches!(execution["status"].as_str(), Some("unknown" | "rejected"))
            && let Some(from) = self
                .options
                .input
                .as_deref()
                .or_else(|| execution["inputIDs"][0].as_str())
        {
            let snapshot = native::snapshot(client, self.id(), 200).await?;
            let messages = native::array(&snapshot, "messages")?;
            if let Some(start) = messages
                .iter()
                .position(|item| item["type"] == "user" && item["id"] == from)
            {
                let result = messages[start + 1..]
                    .iter()
                    .take_while(|item| {
                        item["type"] != "user"
                            || execution["inputIDs"]
                                .as_array()
                                .is_some_and(|ids| ids.contains(&item["id"]))
                    })
                    .filter(|item| item["type"] == "assistant")
                    .filter_map(|item| item["content"].as_array())
                    .map(|parts| {
                        parts
                            .iter()
                            .filter(|part| part["type"] == "text")
                            .filter_map(|part| part["text"].as_str())
                            .collect::<String>()
                    })
                    .filter(|text| !text.trim().is_empty())
                    .last();
                if let Some(response) = result
                    && let Some(execution) = &mut self.settled
                {
                    let response = response.trim();
                    execution["response"] = json!(super::bounded(response, 4000));
                    if response.encode_utf16().count() > 4000 {
                        execution["truncated"] = json!(true);
                    }
                }
            }
        }
        let reopened = self.tail(client).await?;
        let assessed = self.assess(client, true, reopened, false).await?;
        let mut output = self.result("settled", &[]);
        output["execution"] = self.settled.clone().unwrap_or_default();
        output["work"] = assessed.work;
        Ok(output)
    }

    async fn timed_out(&self, client: &Client) -> Result<Value> {
        let assessed = self.assess(client, false, false, false).await?;
        let mut value = self.result("timeout", &[]);
        value["progress"] = self.progress(if assessed.executing {
            "running"
        } else if self.execution.is_some() {
            "unconfirmed"
        } else {
            "idle"
        })?;
        value["work"] = assessed.work;
        Ok(value)
    }

    fn expired(&self) -> Value {
        let mut result = if let Some(settled) = &self.settled {
            let mut result = self.result("settled", &[]);
            result["execution"] = settled.clone();
            result
        } else {
            let mut result = self.result("timeout", &[]);
            result["progress"] = self
                .progress("unconfirmed")
                .unwrap_or_else(|_| json!({"state":"unconfirmed"}));
            result
        };
        result["assessment"] = json!("unavailable");
        result
    }

    fn progress(&self, state: &str) -> Result<Value> {
        let mut progress = json!({"state":state});
        if let Some(execution) = &self.execution {
            if let Some(start) = &execution.start {
                progress["startedAt"] = json!(iso(start.created)?);
            }
            progress["toolCalls"] = json!(execution.calls);
            if let Some(latest) = &execution.latest {
                progress["latest"] = json!(super::bounded(latest, 500));
            }
        }
        if self.options.input.is_some() {
            progress["input"] = json!(self.admission);
        }
        Ok(progress)
    }

    fn anchor(&self) -> Option<u64> {
        if self.settled.is_some() {
            return self.cursor;
        }
        if let Some(promoted) = self.promoted {
            let seq = self
                .execution
                .as_ref()
                .and_then(|execution| execution.start.as_ref())
                .map_or(promoted, |start| start.seq)
                .checked_sub(1)?;
            return Some(self.cursor.map_or(seq, |after| after.min(seq)));
        }
        self.cursor
    }

    fn checkpoint(&self, after: Option<u64>, delivered: &[Value]) -> Option<String> {
        self.family
            .as_ref()?
            .checkpoint(self.id(), after, delivered)
    }

    fn result(&self, outcome: &str, delivered: &[Value]) -> Value {
        let after = self.anchor();
        let checkpoint = self.checkpoint(after, delivered);
        let resume = self
            .options
            .resume(after, checkpoint.as_deref(), outcome != "settled");
        let mut result = json!({"outcome":outcome,"sessionID":self.id(),"resume":resume});
        if let Some(after) = after {
            result["after"] = json!(after);
        }
        if let Some(checkpoint) = checkpoint {
            result["checkpoint"] = json!(checkpoint);
        }
        result
    }

    async fn assess(
        &self,
        client: &Client,
        settled: bool,
        reopened: bool,
        family_ended: bool,
    ) -> Result<Assessment> {
        let id = self.id();
        let (active, outstanding, todos, pending, decisions, scope) = futures_util::try_join!(
            native::machine(client, "session.active", json!({})),
            native::machine(client, "session.outstanding", json!({"query":{}})),
            native::session(client, "session.todo.list", id),
            native::session(client, "session.pending.list", id),
            native::machine(client, "decision.list", json!({})),
            async {
                if self.family.is_some() {
                    Ok(family::discover(client, id, None).await?.ids)
                } else {
                    Ok(vec![id.to_owned()])
                }
            }
        )?;
        let active = active["data"]
            .as_object()
            .ok_or_else(|| error("invalid native activity"))?
            .keys()
            .filter(|other| scope.contains(other))
            .cloned()
            .collect::<BTreeSet<_>>();
        let scoped = |field| -> Result<BTreeSet<String>> {
            Ok(native::array(&outstanding, field)?
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| scope.iter().any(|other| other == id))
                .map(str::to_owned)
                .collect())
        };
        let running = scoped("running")?;
        let lost = scoped("lost")?;
        let queued = scoped("data")?;
        let parents: Vec<_> = std::iter::once(id)
            .chain(
                queued
                    .union(&lost)
                    .filter(|parent| *parent != id)
                    .map(String::as_str),
            )
            .collect();
        let pages = try_join_all(
            parents
                .iter()
                .take(20)
                .map(|parent| native::tasks(client, parent, None)),
        )
        .await?;
        let mut tasks = Vec::new();
        let mut children = json!({"total":0,"active":0,"running":0,"waiting":0});
        for page in pages {
            for field in ["total", "active", "running", "waiting"] {
                let count = page["summary"][field]
                    .as_u64()
                    .ok_or_else(|| error("invalid native task summary"))?;
                children[field] = json!(children[field].as_u64().unwrap_or_default() + count);
            }
            for task in native::array(&page, "data")? {
                let state = native::string(task, "state")?;
                let parent = native::string(task, "parentID")?;
                if !ACTIVE_TASKS.contains(&state)
                    && task.get("question").is_none()
                    && task.get("stoppedRecovery").is_none()
                    && !(state == "lost" && lost.contains(parent))
                {
                    continue;
                }
                let mut record = json!({"sessionID":task["sessionID"],"parentID":parent,"state":state,"revision":task["revision"],"description":super::bounded(native::string(task,"description")?,500)});
                if let Some(question) = task["question"].get("id") {
                    record["questionID"] = question.clone();
                }
                if let Some(recovery) = task["stoppedRecovery"].get("itemID") {
                    record["recoveryItemID"] = recovery.clone();
                }
                tasks.push(record);
            }
        }
        let open: Vec<_> = native::items(&todos)?
            .iter()
            .filter(|item| matches!(item["status"].as_str(), Some("pending" | "in_progress")))
            .collect();
        let mut listed = Vec::new();
        for item in open.iter().take(10) {
            let mut item = (*item).clone();
            item["content"] = json!(super::bounded(native::string(&item, "content")?, 500));
            listed.push(item);
        }
        let decisions = select_decisions(
            native::array(&decisions, "data")?.iter().filter(|item| {
                item["sessionID"]
                    .as_str()
                    .is_some_and(|id| scope.iter().any(|other| other == id))
            }),
            self.options.json,
        )?;
        let pending = native::items(&pending)?.len();
        let executing = !active.is_empty()
            || reopened
            || !running.is_empty()
            || children["running"].as_u64().unwrap_or_default() > 0
            || tasks.iter().any(|task| {
                matches!(
                    task["state"].as_str(),
                    Some("starting" | "running" | "cancelling")
                )
            });
        let blocked = decisions.actionable()
            || children["waiting"].as_u64().unwrap_or_default() > 0
            || tasks.iter().any(|task| {
                task["state"] == "waiting"
                    || task.get("questionID").is_some()
                    || task.get("recoveryItemID").is_some()
            });
        let current = self.receipt.is_some() && !self.superseded;
        let state = if blocked {
            "needs-decision"
        } else if executing {
            "running"
        } else if tasks.iter().any(|task| task["state"] == "supervising") {
            "supervising"
        } else if !lost.is_empty() {
            "lost"
        } else if pending > 0
            || queued.iter().any(|other| other != id)
            || children["active"].as_u64().unwrap_or_default() > 0
        {
            "background"
        } else if !settled && self.execution.is_some() {
            "unconfirmed"
        } else if current {
            "completed"
        } else if settled
            || family_ended
            || self.receipt.is_some()
            || self.ended
            || !open.is_empty()
        {
            "incomplete"
        } else {
            "idle"
        };
        let omitted_tasks = children["active"]
            .as_u64()
            .unwrap_or_default()
            .saturating_sub(
                tasks
                    .iter()
                    .filter(|task| {
                        task["state"]
                            .as_str()
                            .is_some_and(|state| ACTIVE_TASKS.contains(&state))
                    })
                    .count() as u64,
            );
        let mut work = json!({"state":state,"todos":{"sessionID":id,"open":open.len(),"items":listed},"tasks":tasks,"children":children,"running":running,"lost":lost,"pending":pending});
        if let Some(receipt) = &self.receipt {
            work["receipt"] = receipt.clone();
            work["receipt"]["current"] = json!(current);
        }
        decisions.write(&mut work);
        if omitted_tasks > 0 {
            work["omittedTasks"] = json!(omitted_tasks);
        }
        if parents.len() > 20 {
            work["omittedParents"] = json!(parents.len() - 20);
        }
        Ok(Assessment {
            work,
            executing,
            active,
        })
    }
}

fn inputs(event: &Value) -> Result<Vec<String>> {
    if native::kind(event) == "session.input.promoted" {
        return Ok(vec![native::string(&event["data"], "inputID")?.into()]);
    }
    native::array(&event["data"], "inputIDs")?
        .iter()
        .map(|id| {
            id.as_str()
                .map(str::to_owned)
                .ok_or_else(|| error("invalid native input ID"))
        })
        .collect()
}
fn reference(event: &Value) -> Value {
    json!({"id":event["id"],"seq":event["durable"]["seq"]})
}
fn start(event: &Value) -> Result<Start> {
    Ok(Start {
        id: native::string(event, "id")?.into(),
        seq: native::sequence(event).ok_or_else(|| error("missing native sequence"))?,
        created: created(event)?,
    })
}
fn created(event: &Value) -> Result<i64> {
    event["created"]
        .as_i64()
        .ok_or_else(|| error("invalid native event time"))
}
fn timestamp(event: &Value) -> Result<String> {
    iso(created(event)?)
}
fn iso(ms: i64) -> Result<String> {
    let seconds = libc::time_t::try_from(i128::from(ms.div_euclid(1000)))
        .map_err(|_| error("invalid native event time"))?;
    let mut parts = std::mem::MaybeUninit::<libc::tm>::uninit();
    let parts = unsafe { libc::gmtime_r(&seconds, parts.as_mut_ptr()).as_ref() }
        .ok_or_else(|| error("invalid native event time"))?;
    let year = parts.tm_year + 1900;
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+07}")
    };
    Ok(format!(
        "{year}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        parts.tm_mon + 1,
        parts.tm_mday,
        parts.tm_hour,
        parts.tm_min,
        parts.tm_sec,
        ms.rem_euclid(1000)
    ))
}
fn settlement(event: &Value, execution: Option<&Execution>) -> Result<Value> {
    let status = match native::kind(event) {
        "session.execution.succeeded" => "succeeded",
        "session.execution.interrupted" => "interrupted",
        _ if event["data"]["error"]["type"] == "interrupted" => "interrupted",
        _ => "failed",
    };
    let inputs = execution
        .map(|item| item.inputs.as_slice())
        .unwrap_or_default();
    let mut value = json!({"status":status,"inputIDs":inputs,"settledAt":timestamp(event)?,"endEvent":reference(event)});
    if let Some(start) = execution.and_then(|execution| execution.start.as_ref()) {
        value["startedAt"] = json!(iso(start.created)?);
        value["startEvent"] = json!({"id":start.id,"seq":start.seq});
    }
    if let Some(failure) = event["data"].get("error") {
        value["error"] = failure.clone();
    }
    if let Some(reason) = event["data"].get("reason") {
        value["reason"] = reason.clone();
    }
    Ok(value)
}
