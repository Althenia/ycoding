use super::{
    Result,
    command::{Follow, Options, identifier, session_id},
    delivery, family,
    follow_state::{self as saved, LEDGER, State, Store},
    native, text,
};
use futures_util::{FutureExt as _, future::LocalBoxFuture, select, select_biased};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    time::{Duration, Instant},
};
use ycoding_client::{Client, Error, Location};

const TASKS: &[&str] = &[
    "starting",
    "running",
    "waiting",
    "cancelling",
    "supervising",
];

#[derive(Default)]
struct Details {
    tasks: BTreeMap<String, String>,
    needed: BTreeSet<String>,
    running: bool,
    outstanding: bool,
    lost: BTreeSet<String>,
    failed: BTreeSet<String>,
}

struct Observer {
    location: Location,
    config: Follow,
    store: Store,
    state: State,
    members: family::Members,
    entries: BTreeMap<String, bool>,
    readers: native::Readers,
    failures: BTreeMap<String, usize>,
    work: Details,
    started: bool,
    ready: bool,
    progressing: bool,
    activity: &'static str,
    hydrate_root: bool,
    completion: Option<u64>,
    superseded: Option<u64>,
    lifecycle: Option<u64>,
    interruption: Option<Value>,
    settling: BTreeSet<String>,
}

pub(super) async fn run(
    target: &mut crate::launch::Target,
    client: &mut Client,
    location: Location,
    options: Options,
    config: Follow,
    stop: impl Future<Output = ()>,
) -> Result<u8> {
    let origin = options
        .server
        .as_deref()
        .unwrap_or_else(|| client.origin().as_str().trim_end_matches('/'));
    let server = saved::digest(origin);
    let filename = config
        .state
        .clone()
        .map(Ok)
        .unwrap_or_else(|| saved::default_path(&server, &options.id))?;
    let (store, mut state) = Store::open(&filename, &options.id, &server)?;
    delivery::configure(&mut state.delivery, &config.targets)?;
    let mut observer = Observer {
        location,
        config,
        store,
        state,
        members: family::Members {
            ids: vec![options.id.clone()],
            compactions: BTreeSet::new(),
        },
        entries: BTreeMap::new(),
        readers: native::Readers::default(),
        failures: BTreeMap::new(),
        work: Details::default(),
        started: false,
        ready: false,
        progressing: false,
        activity: "unknown",
        hydrate_root: true,
        completion: None,
        superseded: None,
        lifecycle: None,
        interruption: None,
        settling: BTreeSet::new(),
    };
    select_biased! {
        _=stop.fuse() => {
            if observer.ready { observer.emit(observer.status("closed"))?; }
            Ok(0)
        }
        result=observer.run(target,client,options.timeout).fuse() => result.map(|()|0).map_err(saved::safe_error),
    }
}

impl Observer {
    fn status(&self, kind: &str) -> Value {
        json!({"kind":kind,"sessionID":self.state.root,"rootActive":self.work.running,"activity":self.activity})
    }
    fn classify(&mut self) {
        self.activity = if self.work.running {
            "running"
        } else if !self.state.pending.is_empty()
            || self.work.tasks.values().any(|state| state == "waiting")
        {
            "needs-decision"
        } else if self.work.tasks.values().any(|state| state == "supervising") {
            "supervising"
        } else if self.work.outstanding {
            "outstanding"
        } else {
            "idle"
        };
    }
    fn emit(&mut self, receipt: Value) -> Result<()> {
        super::write_line(&receipt.to_string()).map_err(|_| saved::failure("output-failed"))?;
        if let Some(delivery) = &mut self.state.delivery {
            delivery::enqueue(delivery, &self.state.root, &receipt)?;
        }
        self.save()
    }
    fn save(&mut self) -> Result<()> {
        self.store.save(&self.state)
    }
    fn belongs(&self, id: &str) -> bool {
        self.members.ids.iter().any(|value| value == id)
            || self
                .state
                .ownership
                .as_ref()
                .is_some_and(|members| members.values().any(|member| member["sessionID"] == id))
    }
    fn active_family(&self) -> BTreeSet<String> {
        self.members
            .ids
            .iter()
            .cloned()
            .chain(
                self.state
                    .ownership
                    .iter()
                    .flat_map(|members| members.values())
                    .filter_map(|item| item["sessionID"].as_str().map(str::to_owned)),
            )
            .collect()
    }
    fn check_epoch(&self, client: &Client) -> Result<()> {
        if !identifier(client.source_epoch()) {
            return Err(saved::failure("invalid-native-data"));
        }
        if self
            .state
            .epoch
            .as_deref()
            .is_some_and(|epoch| epoch != client.source_epoch())
        {
            return Err(saved::failure("epoch-mismatch"));
        }
        Ok(())
    }

    async fn run(
        &mut self,
        target: &mut crate::launch::Target,
        client: &mut Client,
        heartbeat: Duration,
    ) -> Result<()> {
        self.check_epoch(client)?;
        let root = native::session(client, "session.get", &self.state.root).await?;
        if root["id"] != self.state.root || root.get("parentID").is_some() {
            return Err(saved::failure("root-required"));
        }
        if let Some(delivery) = &self.state.delivery {
            delivery::validate(client, &self.location, delivery).await?;
        }
        let mut global_failures = 0;
        let mut global_backoff = 0_usize;
        let mut delivery_failures = 0;
        let mut resume_dot = true;
        let mut due = Instant::now();
        let mut sends = VecDeque::new();
        let mut sending: Option<LocalBoxFuture<'static, Result<delivery::Sent>>> = None;
        loop {
            self.check_epoch(client)?;
            let result: Result<()> = async {
                let mut events=native::events(client).await?;
                self.reconcile(client,true).await?;
                self.ready=true;
                self.emit(self.status("ready"))?;
                self.summarize(client).await?;
                let mut next_heartbeat=Instant::now()+heartbeat;
                loop {
                    let available=self.state.delivery.as_ref().is_some_and(delivery::has_work);
                    if sending.is_none() && let Some(work)=sends.pop_front() {
                        sending=Some(Box::pin(delivery::send(client.clone(),self.location.clone(),self.state.root.clone(),work,resume_dot)));
                    }
                    enum Wake { Global(Result<Option<Value>>), Log(native::Read), Heartbeat, Deliver, Sent(Result<delivery::Sent>) }
                    let can_deliver=available && sending.is_none();
                    let wake=select! {
                        event=native::next(&mut events).fuse()=>Wake::Global(event),
                        event=self.readers.next().fuse()=>Wake::Log(event),
                        _=compio::time::sleep_until(next_heartbeat).fuse()=>Wake::Heartbeat,
                        _=async { if can_deliver { compio::time::sleep_until(due).await } else { std::future::pending().await } }.fuse()=>Wake::Deliver,
                        sent=async { match &mut sending { Some(sending)=>sending.await, None=>std::future::pending().await } }.fuse()=>Wake::Sent(sent),
                    };
                    let before=self.status("activity");
                    let changed=match wake {
                        Wake::Global(Ok(Some(event)))=>self.global(client,&event).await?,
                        Wake::Global(Ok(None))=>return Err(native::disconnected()),
                        Wake::Global(Err(failure))=>return Err(failure),
                        Wake::Log((id, event, stream))=> {
                            match event {
                                Ok(Some(event))=> {
                                    self.readers.add(id.clone(),stream);
                                    self.live_event(client,&id,&event).await?
                                }
                                other=> {
                                    if let Err(error)=other && !native::retryable(&error) { return Err(error); }
                                    let failures=self.failures.entry(id.clone()).or_default();
                                    *failures+=1;
                                    if *failures>=10 { return Err(saved::failure("budget-exhausted")); }
                                    compio::time::sleep(delivery::backoff(*failures-1)).await;
                                    self.entries.remove(&id);
                                    self.sync_logs(client).await?;
                                    true
                                }
                            }
                        }
                        Wake::Heartbeat => {
                            next_heartbeat=Instant::now()+heartbeat;
                            self.emit(self.status("heartbeat"))?;
                            self.refresh(client).await?;
                            self.sync_logs(client).await?;
                            true
                        }
                        Wake::Deliver => {
                            let store=self.state.delivery.as_mut().ok_or_else(||saved::failure("state-invalid"))?;
                            match delivery::prepare(client,&self.location,&self.state.root,store,&self.state.pending).await {
                                Ok(work)=> { sends=work; self.save()?; }
                                Err(failure) if native::retryable(&failure)=> { delivery_failures+=1; due=Instant::now()+delivery::backoff(delivery_failures-1); }
                                Err(failure)=>return Err(if failure.to_string().starts_with('[') {failure} else {saved::failure("delivery-failed")}),
                            }
                            if delivery_failures>=10 { return Err(saved::failure("delivery-failed")); }
                            false
                        }
                        Wake::Sent(result) => {
                            sending=None;
                            let store=self.state.delivery.as_mut().ok_or_else(||saved::failure("state-invalid"))?;
                            match result {
                                Ok(sent)=>match delivery::settle(store,sent)? {
                                    delivery::Settlement::Delivered=>{ self.save()?; delivery_failures=0; resume_dot=true; }
                                    delivery::Settlement::Retry { rotated }=> { if rotated { resume_dot=false; } sends.clear(); delivery_failures+=1; due=Instant::now()+delivery::backoff(delivery_failures-1); }
                                },
                                Err(failure) if native::retryable(&failure)=>{ sends.clear(); delivery_failures+=1; due=Instant::now()+delivery::backoff(delivery_failures-1); }
                                Err(_)=>return Err(saved::failure("delivery-failed")),
                            }
                            if delivery_failures>=10 { return Err(saved::failure("delivery-failed")); }
                            false
                        }
                    };
                    if changed {
                        global_failures=0;
                        global_backoff=0;
                        if before!=self.status("activity") { self.emit(self.status("activity"))?; }
                        self.summarize(client).await?;
                    }
                }
            }.await;
            let observed = std::mem::replace(&mut self.ready, false);
            let failure = match result {
                Ok(()) => return Ok(()),
                Err(failure) => failure,
            };
            if !native::retryable(&failure) {
                return Err(failure);
            }
            if !observed || !matches!(native::source(&failure), Some(Error::ResyncRequired(_))) {
                global_failures += 1;
            }
            if global_failures >= 10 {
                return Err(saved::failure("budget-exhausted"));
            }
            compio::time::sleep(delivery::backoff(global_backoff.min(4))).await;
            global_backoff += 1;
            self.readers = native::Readers::default();
            self.entries.clear();
            sending = None;
            sends.clear();
            if !matches!(native::source(&failure), Some(Error::ResyncRequired(_)))
                && let Ok(reconnected) = target.connect_operator().await
            {
                *client = reconnected;
            }
        }
    }

    async fn reconcile(&mut self, client: &Client, discover: bool) -> Result<()> {
        if discover {
            self.members =
                family::discover(client, &self.state.root, Some(self.config.pages)).await?;
            native::machine(client, "session.active", json!({})).await?;
        }
        self.prepare_cursors(client).await?;
        self.ownership(client, None).await?;
        if self.refresh(client).await? {
            self.members =
                family::discover(client, &self.state.root, Some(self.config.pages)).await?;
            self.prepare_cursors(client).await?;
            if self.refresh(client).await? {
                return Err(saved::failure("invalid-native-data"));
            }
        }
        self.sync_logs(client).await?;
        self.started = true;
        Ok(())
    }

    async fn prepare_cursors(&mut self, client: &Client) -> Result<()> {
        let mut candidates = self.state.cursors.clone();
        let baseline = self.state.epoch.is_some() || self.started;
        for id in &self.members.ids {
            if self.entries.contains_key(id) {
                continue;
            }
            let snapshot = native::snapshot(client, id, 1).await?;
            if snapshot["sourceEpoch"] != client.source_epoch() {
                return Err(saved::failure("epoch-mismatch"));
            }
            if snapshot["session"]["agent"] == "compaction" {
                self.members.compactions.insert(id.clone());
            }
            let seq = snapshot["watermark"]["seq"].as_u64();
            if let Some(previous) = candidates.get(id) {
                if previous.is_some() && *previous > seq {
                    return Err(saved::failure("cursor-ahead"));
                }
            } else {
                candidates.insert(id.clone(), if baseline { None } else { seq });
            }
        }
        if candidates.len() > LEDGER {
            return Err(saved::failure("budget-exhausted"));
        }
        self.state.epoch = Some(client.source_epoch().into());
        self.state.cursors = candidates;
        Ok(())
    }

    async fn refresh(&mut self, client: &Client) -> Result<bool> {
        let family = self.active_family();
        let work = native::machine(
            client,
            "session.outstanding",
            json!({"query":{"failures":true}}),
        )
        .await?;
        let ids = |key| -> Result<BTreeSet<String>> {
            Ok(native::array(&work, key)?
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| family.contains(*id))
                .map(str::to_owned)
                .collect())
        };
        let running = ids("running")?;
        let queued = ids("data")?;
        let lost = ids("lost")?;
        let mut failed = ids("failed")?;
        failed.retain(|id| !self.members.compactions.contains(id));
        let needed = queued
            .union(&lost)
            .cloned()
            .chain(running.iter().cloned())
            .collect();
        let mut tasks = BTreeMap::<String, String>::new();
        let mut child_questions = BTreeMap::new();
        let mut pages = 0;
        let mut changed = false;
        for parent in &family {
            let mut cursor = None;
            let mut seen = BTreeSet::new();
            loop {
                pages += 1;
                if pages > self.config.pages {
                    return Err(saved::page_budget("task reconciliation", self.config.pages));
                }
                let page = match native::tasks(client, parent, cursor.as_deref()).await {
                    Ok(page) => page,
                    Err(failure)
                        if !self.members.ids.contains(parent)
                            && matches!(native::source(&failure),Some(Error::Server {type_name,payload}) if type_name.ends_with("SessionNotFoundError") && crate::wire::decode(payload.clone()).is_ok_and(|data|data["sessionID"]==*parent)) =>
                    {
                        break;
                    }
                    Err(failure) => return Err(failure),
                };
                for task in native::array(&page, "data")? {
                    let id = native::string(task, "sessionID")?;
                    if !identifier(id) || task["parentID"] != *parent {
                        return Err(saved::failure("invalid-native-data"));
                    }
                    if self.members.ids.contains(parent) && !family.contains(id) {
                        changed = true;
                        continue;
                    }
                    let state = native::string(task, "state")?;
                    tasks.insert(id.into(), state.into());
                    if state == "waiting"
                        && task["question"].is_object()
                        && task["question"]["deferred"] != true
                    {
                        let question = native::string(&task["question"], "id")?;
                        if !identifier(question) {
                            return Err(saved::failure("invalid-native-data"));
                        }
                        child_questions.insert(id.to_owned(),json!({"kind":"child-question","id":question,"sessionID":id,"parentID":parent,"revision":task["revision"]}));
                    }
                }
                let Some(next) = page["cursor"]["next"].as_str() else {
                    break;
                };
                if !seen.insert(next.to_owned()) {
                    return Err(saved::failure("invalid-native-data"));
                }
                cursor = Some(next.to_owned());
            }
        }
        if changed {
            return Ok(true);
        }
        let running = !running.is_empty()
            || tasks
                .values()
                .any(|state| matches!(state.as_str(), "starting" | "running" | "cancelling"));
        self.work = Details {
            tasks,
            needed,
            running,
            outstanding: !queued.is_empty(),
            lost,
            failed,
        };
        if running && !self.progressing {
            self.advance_activity();
        }
        self.progressing = running;
        let decisions = client
            .call(
                "decision.list",
                ycoding_client::Scope::Machine,
                crate::wire::encode(json!({})),
            )
            .await
            .map_err(std::io::Error::other)?;
        let json = ycoding_client::to_json(decisions).map_err(std::io::Error::other)?;
        let ycoding_schema::JsonValue::Object(object) = json else {
            return Err(saved::failure("invalid-native-data"));
        };
        let Some(ycoding_schema::JsonValue::Array(items)) = object.get(&"data".into()) else {
            return Err(saved::failure("invalid-native-data"));
        };
        let mut next = BTreeMap::new();
        for item in items {
            let data: Value = serde_json::from_str(&ycoding_schema::stringify_json(item))
                .map_err(|_| saved::failure("invalid-native-data"))?;
            let id = native::string(&data, "sessionID")?;
            if !family.contains(id) {
                continue;
            }
            let ycoding_schema::JsonValue::Object(object) = item else {
                return Err(saved::failure("invalid-native-data"));
            };
            let part = |key| {
                object
                    .get(&key)
                    .map(ycoding_schema::stringify_json)
                    .unwrap_or_else(|| "null".into())
            };
            let fingerprint = saved::digest(&format!(
                "[{},{}]",
                part("options".into()),
                part("decide".into())
            ));
            let request = request(&data, Some(&fingerprint))?;
            if request["kind"] == "review" && data["options"]["type"] == "subagent_question" {
                child_questions.remove(id);
            }
            next.insert(saved::request_key(&request), request);
        }
        for request in child_questions.into_values() {
            next.insert(saved::request_key(&request), request);
        }
        if next.len() > LEDGER {
            return Err(saved::failure("budget-exhausted"));
        }
        let prior = self.state.pending.clone();
        for (key, request) in &prior {
            if next.contains_key(key) || self.state.terminals.contains(key) {
                continue;
            }
            self.state.pending.remove(key);
            let mut value = receipt(request, "no-longer-pending");
            value["resolution"] = json!("unknown");
            self.emit(value)?;
        }
        for (key, request) in next {
            if self.state.terminals.contains(&key) {
                continue;
            }
            self.state.pending.insert(key.clone(), request.clone());
            if prior.contains_key(&key) || !saved::remember(&mut self.state.requests, key)? {
                continue;
            }
            let mut value = receipt(&request, "pending");
            if request["kind"] == "child-question" {
                value["operation"] = json!("session.subagent.answer");
            }
            self.emit(value)?;
        }
        self.classify();
        Ok(false)
    }

    async fn sync_logs(&mut self, client: &Client) -> Result<()> {
        let root = self.state.root.clone();
        let pending: BTreeSet<_> = self
            .state
            .pending
            .values()
            .filter_map(|request| request["sessionID"].as_str())
            .collect();
        let live: BTreeSet<_> = self
            .members
            .ids
            .iter()
            .filter(|id| {
                **id == root
                    || self.work.needed.contains(*id)
                    || pending.contains(id.as_str())
                    || self
                        .work
                        .tasks
                        .get(*id)
                        .is_some_and(|state| TASKS.contains(&state.as_str()))
            })
            .take(
                self.config
                    .readers
                    .min(ycoding_protocol::limits::SUBSCRIPTIONS as usize - 2),
            )
            .cloned()
            .collect();
        let removed: Vec<_> = self
            .entries
            .keys()
            .filter(|id| !self.members.ids.contains(*id))
            .cloned()
            .collect();
        for id in removed {
            self.entries.remove(&id);
            self.readers.remove(&id);
        }
        for id in self.members.ids.clone() {
            let follow = live.contains(&id);
            if self.entries.get(&id) == Some(&follow) {
                continue;
            }
            self.readers.remove(&id);
            self.entries.insert(id.clone(), follow);
            self.replay(client, &id, follow, None).await?;
        }
        Ok(())
    }

    async fn replay(
        &mut self,
        client: &Client,
        id: &str,
        follow: bool,
        stop: Option<u64>,
    ) -> Result<()> {
        let hydrate = id == self.state.root && self.hydrate_root;
        let after = if hydrate { None } else { self.after(id) };
        let mut stream = native::log(client, id, after, follow).await?;
        while let Some(event) = native::next(&mut stream).await? {
            if native::kind(&event) == "log.synced" {
                if hydrate {
                    self.hydrate_root = false;
                }
                if let Some(seq) = event["seq"]
                    .as_u64()
                    .filter(|seq| stop.is_none_or(|stop| *seq <= stop))
                {
                    self.advance(id, seq);
                }
                if follow {
                    self.readers.add(id.into(), stream);
                }
                return Ok(());
            }
            if hydrate {
                self.root_event(&event);
            }
            if native::sequence(&event).is_some_and(|seq| stop.is_some_and(|stop| seq > stop)) {
                return Ok(());
            }
            self.material(id, &event)?;
        }
        Err(native::disconnected())
    }

    fn after(&self, id: &str) -> Option<u64> {
        self.state.cursors.get(id).copied().flatten()
    }
    fn advance(&mut self, id: &str, seq: u64) {
        let after = self.state.cursors.entry(id.into()).or_default();
        *after = (*after).max(Some(seq));
        self.state.seen.retain(|value| {
            let mut parts = value.split('\0');
            parts.next() != Some(id)
                || parts
                    .nth(1)
                    .and_then(|value| value.parse::<u64>().ok())
                    .is_none_or(|value| value > seq)
        });
    }
    fn advance_activity(&mut self) {
        let revision = self.state.reconciliation["activity"]
            .as_u64()
            .unwrap_or_default()
            + 1;
        self.state.reconciliation["activity"] = json!(revision);
    }
    fn root_event(&mut self, event: &Value) {
        if event["durable"]["aggregateID"] != self.state.root {
            return;
        }
        let seq = native::sequence(event);
        let ty = native::kind(event);
        if ty == "session.work.completed" {
            self.completion = self.completion.max(seq);
        }
        if matches!(
            ty,
            "session.execution.started"
                | "session.input.admitted"
                | "session.input.promoted"
                | "session.input.consumed"
        ) {
            self.superseded = self.superseded.max(seq);
        }
        if ty.starts_with("session.execution.") && seq > self.lifecycle {
            self.lifecycle = seq;
            self.interruption = (ty == "session.execution.interrupted")
                .then(|| json!({"id":event["id"],"seq":seq}));
        }
    }
    fn material(&mut self, id: &str, event: &Value) -> Result<bool> {
        let Some(seq) = native::sequence(event) else {
            return Ok(false);
        };
        if event["durable"]["aggregateID"] != id || Some(seq) <= self.after(id) {
            return Ok(false);
        }
        let event_id = native::string(event, "id")?;
        if !identifier(event_id) {
            return Err(saved::failure("invalid-native-data"));
        }
        let ty = native::kind(event);
        let announced = self
            .state
            .seen
            .contains(&format!("{id}\0{event_id}\0{seq}"));
        self.advance(id, seq);
        if !matches!(
            ty,
            "session.execution.started"
                | "session.execution.succeeded"
                | "session.execution.failed"
                | "session.execution.interrupted"
                | "session.step.started"
                | "session.step.ended"
                | "session.step.failed"
                | "session.input.admitted"
                | "session.input.promoted"
                | "session.input.consumed"
                | "session.input.rejected"
                | "session.work.completed"
                | "session.task.updated"
                | "session.shell.started"
                | "session.shell.ended"
                | "session.review.deferred"
                | "session.review.decided"
                | "session.review.withdrawn"
                | "session.review.consumed"
        ) {
            return Ok(false);
        }
        self.root_event(event);
        if ty == "session.execution.started" {
            self.advance_activity();
            self.progressing = true;
            self.work.running = true;
            self.settling.remove(id);
            self.classify();
        }
        let terminal = native::terminal(ty);
        if terminal {
            self.settling.insert(id.into());
        }
        if ty == "session.task.updated" && event["data"]["change"]["type"] == "question_answered" {
            let question = &event["data"]["change"]["answer"]["questionID"];
            let matching: Vec<_> = self
                .state
                .pending
                .iter()
                .filter(|(_, value)| {
                    value["kind"] == "child-question"
                        && value["sessionID"] == id
                        && value["id"] == *question
                })
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            for (key, request) in matching {
                self.end_request(key, &request, "replied")?;
            }
        }
        if !announced {
            let mut value = json!({"kind":"durable","sessionID":id,"id":event_id,"seq":seq,"type":ty,"rootActive":self.work.running,"activity":self.activity});
            if self.members.compactions.contains(id) {
                value["compaction"] = json!(true);
            }
            self.emit(value)?;
        }
        self.failures.remove(id);
        Ok(terminal
            || ty == "session.work.completed"
            || ty == "session.task.updated"
            || ty.starts_with("session.review.")
            || ty.starts_with("session.shell."))
    }

    async fn live_event(&mut self, client: &Client, id: &str, event: &Value) -> Result<bool> {
        let Some(seq) = native::sequence(event) else {
            return Ok(false);
        };
        if seq > self.after(id).unwrap_or(0) + 1 {
            self.emit(
                json!({"kind":"gap","sessionID":id,"resolution":"unknown","activity":"unknown"}),
            )?;
            self.replay(client, id, false, Some(seq)).await?;
        }
        let refresh = self.material(id, event)?;
        if refresh || self.settling.contains(id) {
            if self.refresh(client).await? {
                self.reconcile(client, true).await?;
            } else {
                self.sync_logs(client).await?;
            }
        }
        Ok(refresh
            || self.settling.contains(id)
            || native::kind(event) == "session.execution.started")
    }

    async fn global(&mut self, client: &Client, event: &Value) -> Result<bool> {
        if event["sourceEpoch"]
            .as_str()
            .is_some_and(|epoch| self.state.epoch.as_deref() != Some(epoch))
        {
            return Ok(false);
        }
        let ty = native::kind(event);
        let data = &event["data"];
        if matches!(ty, "shell.created" | "shell.exited" | "shell.deleted") {
            if self.refresh(client).await? {
                self.reconcile(client, true).await?;
            }
            self.sync_logs(client).await?;
            return Ok(true);
        }
        if ty == "coordination.updated" {
            self.ownership(client, data["groupID"].as_str()).await?;
            self.refresh(client).await?;
            return Ok(true);
        }
        if ty == "coordination.request.escalated"
            && ["rootSessionID", "sessionID"]
                .iter()
                .any(|field| data[field].as_str().is_some_and(|id| self.belongs(id)))
        {
            let fingerprint = saved::digest(&data["coordinationEscalation"].to_string());
            let item = request(
                &json!({"kind":data["kind"],"sessionID":data["sessionID"],"id":data["requestID"]}),
                Some(&fingerprint),
            )?;
            if saved::remember(
                &mut self.state.requests,
                format!("project-escalation:{}", saved::request_key(&item)),
            )? {
                let mut value = receipt(&item, "project-escalation");
                value["type"] = json!(ty);
                value["resolution"] = json!("unknown");
                self.emit(value)?;
            }
            self.reconcile(client, false).await?;
            return Ok(true);
        }
        let id = native::owner(event);
        if ty == "session.created"
            && !id.is_some_and(|id| self.belongs(id))
            && data["parentID"]
                .as_str()
                .is_some_and(|parent| self.belongs(parent))
        {
            self.reconcile(client, true).await?;
            return Ok(true);
        }
        let Some(id) = id.filter(|id| self.belongs(id)) else {
            return Ok(false);
        };
        if ty == "session.deleted" {
            if id == self.state.root {
                return Err(saved::failure("observer-failed"));
            }
            self.entries.remove(id);
            self.members.ids.retain(|member| member != id);
            self.readers.remove(id);
            self.reconcile(client, false).await?;
            return Ok(true);
        }
        let mut changed = false;
        if self.entries.get(id) == Some(&false)
            && event["durable"]["aggregateID"] == id
            && native::sequence(event) > self.after(id)
        {
            self.replay(client, id, false, None).await?;
            changed = true;
        }
        let (kind, phase) = ty.split_once('.').unwrap_or((ty, ""));
        let asked = phase == "asked" || ty == "form.created";
        if matches!(kind, "form" | "permission" | "guardrail" | "question")
            && (asked || matches!(phase, "replied" | "cancelled" | "timed_out" | "rejected"))
        {
            let request_id = if ty == "form.created" {
                &data["form"]["id"]
            } else if asked || kind == "form" {
                &data["id"]
            } else {
                &data["requestID"]
            };
            if request_id.as_str().is_some_and(identifier) {
                let mut observed = json!({"kind":kind,"sessionID":id,"id":request_id});
                for key in ["revision", "fingerprint"] {
                    if let Some(value) = data.get(key) {
                        observed[key] = value.clone();
                    }
                }
                let mut request = request(&observed, None)?;
                if request.get("fingerprint").is_none() && request.get("revision").is_none() {
                    let base = saved::base_key(&request);
                    if let Some(previous) = self
                        .state
                        .pending
                        .values()
                        .find(|item| saved::base_key(item) == base)
                    {
                        request = previous.clone();
                    }
                }
                let key = saved::request_key(&request);
                if asked {
                    if !self.state.terminals.contains(&key)
                        && saved::remember(&mut self.state.requests, key.clone())?
                    {
                        self.state.pending.insert(key, request.clone());
                        self.classify();
                        let mut value = receipt(&request, "request-observed");
                        value["resolution"] = json!("unknown");
                        self.emit(value)?;
                    }
                } else {
                    self.end_request(key, &request, phase)?;
                }
                changed = true;
            }
        }
        if ty == "session.status" {
            let status = data["status"]["type"].as_str();
            if matches!(status, Some("busy" | "retry" | "idle")) {
                let settled = self.settling.remove(id);
                self.reconcile(client, false).await?;
                if matches!(status, Some("busy" | "retry")) && !settled {
                    if !self.progressing {
                        self.advance_activity();
                    }
                    self.progressing = true;
                    self.work.running = true;
                    self.classify();
                }
                changed = true;
            }
        } else if ty.starts_with("session.review.")
            || changed && self.entries.get(id) == Some(&false)
        {
            self.reconcile(client, false).await?;
        }
        Ok(changed)
    }

    fn end_request(&mut self, key: String, request: &Value, phase: &str) -> Result<()> {
        if !saved::remember(&mut self.state.terminals, key.clone())? {
            return Ok(());
        }
        self.state.pending.remove(&key);
        self.classify();
        let mut value = receipt(
            request,
            if phase == "replied" {
                "reply-observed"
            } else {
                "request-ended-observed"
            },
        );
        value["resolution"] = json!(if phase == "replied" {
            "reply-observed"
        } else {
            phase
        });
        self.emit(value)
    }

    async fn ownership(&mut self, client: &Client, group: Option<&str>) -> Result<()> {
        let prior = self.state.ownership.clone().unwrap_or_default();
        let snapshot = self.state.ownership.is_none() && group.is_none();
        let groups = native::machine(client, "coordination.list", json!({})).await?;
        let groups = native::array(&groups, "data")?;
        if groups.len() > 128 {
            return Err(saved::failure("budget-exhausted"));
        }
        let mut next = prior.clone();
        next.retain(|_, member| {
            groups.iter().any(|group| {
                group["id"] == member["groupID"]
                    && group["masterSessionID"]
                        .as_str()
                        .is_some_and(|id| self.members.ids.iter().any(|candidate| candidate == id))
            })
        });
        let mut revisions = BTreeMap::new();
        for summary in groups {
            let id = native::string(summary, "id")?;
            if group.is_some_and(|group| id != group)
                || !summary["masterSessionID"]
                    .as_str()
                    .is_some_and(|id| self.members.ids.iter().any(|candidate| candidate == id))
            {
                continue;
            }
            let detail =
                native::machine(client, "coordination.get", json!({"params":{"groupID":id}}))
                    .await?;
            let detail = &detail["data"];
            if !identifier(id) || detail["revision"].as_u64().is_none() {
                return Err(saved::failure("invalid-native-data"));
            }
            revisions.insert(id, detail["revision"].clone());
            next.retain(|_, member| member["groupID"] != id);
            for member in native::array(detail, "members")? {
                let session = native::string(member, "sessionID")?;
                if !identifier(session) {
                    return Err(saved::failure("invalid-native-data"));
                }
                let mut value =
                    json!({"groupID":id,"sessionID":session,"revision":detail["revision"]});
                if let Some(owner) = member["owner"]["sessionID"].as_str() {
                    if !identifier(owner) {
                        return Err(saved::failure("invalid-native-data"));
                    }
                    value["ownerSessionID"] = json!(owner);
                }
                next.insert(saved::owner_key(&value), value);
            }
        }
        if next.len() > LEDGER {
            return Err(saved::failure("budget-exhausted"));
        }
        self.state.ownership = Some(next.clone());
        for (key, member) in &prior {
            if next.contains_key(key) || member.get("ownerSessionID").is_none() {
                continue;
            }
            let mut value = member.clone();
            if let Some(revision) = member["groupID"]
                .as_str()
                .and_then(|group| revisions.get(group))
            {
                value["revision"] = revision.clone();
            }
            if let Some(value) = value.as_object_mut() {
                value.remove("ownerSessionID");
            }
            value["kind"] = json!("ownership");
            value["type"] = json!("owner-released");
            value["removed"] = json!(true);
            value["resolution"] = json!("unknown");
            self.emit(value)?;
        }
        for (key, member) in next {
            if prior
                .get(&key)
                .is_some_and(|prior| prior["ownerSessionID"] == member["ownerSessionID"])
            {
                continue;
            }
            let ty = if member.get("ownerSessionID").is_some() {
                "owner-changed"
            } else {
                "owner-released"
            };
            let mut value = member;
            value["kind"] = json!("ownership");
            value["type"] = json!(ty);
            value["resolution"] = json!("unknown");
            if snapshot {
                value["snapshot"] = json!(true);
            }
            self.emit(value)?;
        }
        Ok(())
    }

    async fn summarize(&mut self, client: &Client) -> Result<()> {
        if let Some(interruption) = self
            .interruption
            .clone()
            .filter(|_| !self.progressing && !self.work.outstanding)
        {
            let key = saved::digest(&format!(
                "{{\"id\":{},\"seq\":{}}}",
                interruption["id"], interruption["seq"]
            ));
            if self.state.reconciliation["interruption"] != key {
                self.state.reconciliation["interruption"] = json!(key);
                let mut value = self.status("interruption");
                value["id"] = interruption["id"].clone();
                value["seq"] = interruption["seq"].clone();
                value["type"] = json!("session.execution.interrupted");
                value["unrecovered"] = json!(true);
                self.emit(value)?;
            }
        }
        let lost = &self.work.lost;
        let failed = &self.work.failed;
        let recovery = saved::digest(&json!([lost, failed]).to_string());
        let has_recovery = !lost.is_empty() || !failed.is_empty();
        let announce = has_recovery && self.state.reconciliation["recovery"] != recovery;
        if !has_recovery && let Some(obj) = self.state.reconciliation.as_object_mut() {
            obj.remove("recovery");
        }
        if self.progressing && !announce {
            return Ok(());
        }
        let todos = if self.progressing {
            json!([])
        } else {
            native::session(client, "session.todo.list", &self.state.root).await?
        };
        let open: Vec<_> = native::items(&todos)?
            .iter()
            .filter(|todo| !matches!(todo["status"].as_str(), Some("completed" | "cancelled")))
            .collect();
        let next = open
            .iter()
            .find(|todo| todo["status"] == "in_progress")
            .or_else(|| open.first());
        let settled = self
            .work
            .tasks
            .iter()
            .filter(|(id, state)| {
                matches!(state.as_str(), "failed" | "lost")
                    && !lost.contains(*id)
                    && !failed.contains(*id)
            })
            .count();
        let current = self.completion > self.superseded;
        let reason = if has_recovery || settled > 0 {
            "recovery-needed"
        } else if !self.state.pending.is_empty() {
            "open-questions"
        } else if current {
            "completed"
        } else {
            "unfinished-idle"
        };
        let owners = self.state.ownership.as_ref();
        let members = owners
            .into_iter()
            .flat_map(|items| items.values())
            .filter_map(|item| item["sessionID"].as_str())
            .collect::<BTreeSet<_>>();
        let groups = owners
            .into_iter()
            .flat_map(|items| items.values())
            .filter_map(|item| item["groupID"].as_str())
            .collect::<BTreeSet<_>>();
        let actionable: Vec<_> = lost
            .iter()
            .map(|id| format!("lost {id}"))
            .chain(failed.difference(lost).map(|id| format!("failed {id}")))
            .collect();
        let mut bounded = Vec::new();
        for item in actionable.iter().take(3) {
            bounded.push(item.as_str());
            if bounded.join(", ").len() > 320 {
                bounded.pop();
                break;
            }
        }
        let state = if has_recovery {
            if self.progressing {
                "current Session recovery required; other work is progressing; do not interrupt it"
            } else {
                "current Session recovery required"
            }
        } else if settled > 0 {
            "idle; no current lost/failed Sessions; settled child failures need review"
        } else if !self.state.pending.is_empty() {
            "idle; pending decisions need attention"
        } else if current {
            "task complete"
        } else {
            "idle; no current work.completed receipt"
        };
        let task = if self.progressing {
            "inspect affected Sessions; leave progressing work alone; root todos not read while work is active".into()
        } else {
            format!(
                "open root todos: {}{}",
                open.len(),
                next.map(|todo| {
                    let content =
                        text::line(todo["content"].as_str().unwrap_or_default()).replace(';', " ");
                    format!(
                        "; {}: {}{}",
                        todo["status"].as_str().unwrap_or_default(),
                        super::bounded(&content, 180),
                        if content.encode_utf16().count() > 180 {
                            "…"
                        } else {
                            ""
                        }
                    )
                })
                .unwrap_or_else(|| "; no open root todo".into())
            )
        };
        let mut lines = vec![
            format!(
                "State: {state}{}",
                if current {
                    format!(
                        "; work.completed seq={}",
                        self.completion.unwrap_or_default()
                    )
                } else {
                    String::new()
                }
            ),
            format!("Work: {task}"),
            format!(
                "Counts: pending requests: {}; lost sessions: {}; failed sessions: {}; settled failed/lost child tasks: {settled}; {}: {}",
                self.state.pending.len(),
                lost.len(),
                failed.len(),
                if self.progressing {
                    "Project members"
                } else {
                    "idle Project members"
                },
                members.len()
            ),
        ];
        if !actionable.is_empty() {
            lines.push(format!(
                "Action: {}{}",
                bounded.join(", "),
                if actionable.len() > bounded.len() {
                    format!(
                        " (+{} more; inspect family)",
                        actionable.len() - bounded.len()
                    )
                } else {
                    String::new()
                }
            ));
        }
        if !current && self.work.outstanding && !self.progressing {
            lines.push("Action: outstanding work with zero active workers".into());
        }
        if !self.work.tasks.is_empty() || !actionable.is_empty() {
            lines.push(format!(
                "Read tasks: ycoding api session.subagent.list --param parentID={}",
                self.state.root
            ));
        }
        if !groups.is_empty() {
            lines.push(format!(
                "Read members: ycoding api coordination.{}",
                if groups.len() == 1 {
                    format!("get --param groupID={}", groups.first().unwrap_or(&""))
                } else {
                    "list".into()
                }
            ));
        }
        let evidence = super::bounded(&text::line(&lines.join("; ")), 2000);
        if announce {
            self.state.reconciliation["recovery"] = json!(recovery);
            self.emit(json!({"kind":"reconciliation","sessionID":self.state.root,"id":format!("watch_{recovery}"),"reason":"recovery-needed","evidence":evidence}))?;
        }
        if self.progressing {
            return Ok(());
        }
        let watermark: Vec<_> = self
            .state
            .cursors
            .iter()
            .filter(|(id, _)| self.members.ids.contains(id))
            .collect();
        let idle = saved::digest(
            &json!([
                watermark,
                reason,
                evidence,
                self.state.reconciliation["activity"]
                    .as_u64()
                    .unwrap_or_default()
            ])
            .to_string(),
        );
        if self.state.reconciliation["idle"] != idle {
            self.state.reconciliation["idle"] = json!(idle);
            if !has_recovery {
                self.emit(json!({"kind":"reconciliation","sessionID":self.state.root,"id":format!("watch_{idle}"),"reason":reason,"evidence":evidence}))?;
            }
        }
        Ok(())
    }
}

fn request(value: &Value, fingerprint: Option<&str>) -> Result<Value> {
    let kind = native::string(value, "kind")?;
    let session = native::string(value, "sessionID")?;
    let id = native::string(value, "id")?;
    if !saved::REQUESTS.contains(&kind) || !session_id(session) || !identifier(id) {
        return Err(saved::failure("invalid-native-data"));
    }
    let mut request = json!({"kind":kind,"sessionID":session,"id":id});
    if let Some(parent) = value["parentID"].as_str().filter(|id| identifier(id)) {
        request["parentID"] = json!(parent);
    }
    if let Some(revision) = value["revision"].as_u64() {
        request["revision"] = json!(revision);
    }
    if let Some(fingerprint) = value["fingerprint"]
        .as_str()
        .filter(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        .or(fingerprint)
    {
        request["fingerprint"] = json!(fingerprint);
    }
    Ok(request)
}
fn receipt(request: &Value, kind: &str) -> Value {
    let mut value = request.clone();
    value["requestKind"] = request["kind"].clone();
    value["kind"] = json!(kind);
    value
}
