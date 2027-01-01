use crate::wire::field;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    time::Instant,
};
use ycoding_client::{
    live_deltas::{
        DeltaKey, DeltaPart, LIVE_METADATA, LiveOverlay, Offer, REREAD_EVERY, delta_offset,
    },
    transcript::Place,
};
use ycoding_schema::{event, schema::DateTimeUtcFromMillis, session_message};

mod window;
pub(crate) use window::Placed;

pub(crate) const PAGE: usize = 100;
pub(crate) const HISTORY_STATUS: &str = "history-status";
pub(crate) const PENDING_EDIT_OPERATION: &str = "session.pending.edit";
pub(crate) const MAX_SAFE_EDIT_REVISION: u64 = 9_007_199_254_740_991;

pub(crate) fn decode_pending_edit_revision(value: Option<&Value>) -> Option<u64> {
    let revision = value?.as_u64()?;
    (revision <= MAX_SAFE_EDIT_REVISION).then_some(revision)
}

pub(crate) fn pending_edit_revision(pending: &Value) -> Option<u64> {
    if field(pending, "type") != Some("user") || field(pending, "delivery") != Some("queue") {
        return None;
    }
    decode_pending_edit_revision(pending.get("editRevision"))
}

pub(crate) fn decode_pending_list(response: &Value) -> io::Result<Vec<Value>> {
    let items = response["data"]
        .as_array()
        .ok_or_else(|| io::Error::other("invalid pending input list"))?;
    Ok(items
        .iter()
        .map(|item| {
            let mut decoded = item.clone();
            if let Some(object) = decoded.as_object_mut()
                && object.contains_key("editRevision")
                && decode_pending_edit_revision(object.get("editRevision")).is_none()
            {
                object.remove("editRevision");
            }
            decoded
        })
        .collect())
}

pub(crate) fn pending_editable(pending: &Value) -> bool {
    pending_edit_revision(pending).is_some()
}

pub(crate) fn pending_edit_request(session_id: &str, pending: &Value, text: &str) -> Option<Value> {
    let message_id = field(pending, "id")?;
    let expected_revision = pending_edit_revision(pending)?;
    if text.trim().is_empty() {
        return None;
    }
    Some(json!({
        "params": {
            "sessionID": session_id,
            "messageID": message_id,
        },
        "payload": {
            "expectedRevision": expected_revision,
            "text": text,
        }
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Anchor {
    pub id: String,
    pub line: usize,
}

/// A context record kept beside the chat for Context, with the chat row it follows.
#[derive(Clone)]
pub(crate) struct Compaction {
    pub after: Option<String>,
    pub message: Value,
}

#[derive(Default)]
pub(crate) struct Transcript {
    pub info: Value,
    pub messages: Vec<Value>,
    pub pending: Vec<Value>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub bounded: bool,
    pub compactions: Vec<Compaction>,
    pub running: bool,
    pub(crate) last_progress: Option<Instant>,
    pub(crate) execution_started: Option<u64>,
    pub anchor: Option<Anchor>,
    pub clock: Option<u64>,
    pub zone: Option<i64>,
    pub still: bool,
    session: String,
    epoch: String,
    through: Option<u64>,
    source: Option<url::Url>,
    head_token: Option<String>,
    execution: ExecutionObservation,
    older: BTreeSet<String>,
    promoted: BTreeSet<String>,
    overlay: LiveOverlay,
    overlay_messages: BTreeSet<String>,
    marks: BTreeMap<String, String>,
    loaded: BTreeMap<String, u64>,
    tail: Option<Box<window::Rows>>,
    wanted: Option<Place>,
    toward: Option<window::Side>,
    held: Option<String>,
    changes: window::Changes,
    rereads: u8,
    stalled: bool,
    lost: bool,
    missed: bool,
    grown: usize,
    reread: Option<Instant>,
    revision: u64,
}

#[derive(Default)]
enum ExecutionObservation {
    #[default]
    Sample,
    Idle,
    Durable(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Event {
    Ignored,
    Applied,
    RecheckDecisions,
    Resnapshot,
    WrongEpoch,
}

pub(crate) fn belongs_to(session: &str, event: &Value) -> bool {
    if let Some(durable) = event.get("durable") {
        return field(durable, "aggregateID") == Some(session);
    }
    let data = &event["data"];
    if event["type"] == "form.created" {
        return field(&data["form"], "sessionID") == Some(session);
    }
    field(data, "sessionID") == Some(session) || field(data, "rootSessionID") == Some(session)
}

impl Transcript {
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn belongs_to(&self, session: &str, epoch: &str) -> bool {
        self.session == session && self.epoch == epoch && !epoch.is_empty()
    }

    pub fn known_head(&mut self, source: &url::Url, session: &str, epoch: &str) -> &str {
        if self.source.as_ref() != Some(source) {
            self.source = Some(source.clone());
            self.head_token = None;
            self.epoch.clear();
        }
        if self.session == session && self.epoch == epoch {
            self.head_token.as_deref().unwrap_or_default()
        } else {
            ""
        }
    }

    pub fn observed_execution(&self) -> Option<u64> {
        match self.execution {
            ExecutionObservation::Durable(seq) => Some(seq),
            ExecutionObservation::Sample | ExecutionObservation::Idle => None,
        }
    }

    pub fn waiting_for_space(&self) -> bool {
        self.newest()
            .iter()
            .any(|message| message["id"] == WAITING_FOR_SPACE)
    }

    /// Events may have been missed: the running state and rows read earlier need a fresh read.
    pub fn reset_execution_observation(&mut self) {
        self.execution = ExecutionObservation::Sample;
        self.missed = true;
    }

    /// Drops live-only state that cannot stay current while the Session is not selected; the
    /// resident rows stay so a later switch back can show them until the next snapshot.
    pub fn park(&mut self) {
        self.head_token = None;
        if !self.session.is_empty() {
            self.overlay.clear_session(&self.session);
        }
        self.overlay_messages.clear();
        self.wanted = None;
        if self.anchor.is_none() {
            self.drop_away();
        }
        self.fit(window::PARKED, window::PARKED);
        self.running = false;
        self.last_progress = None;
        self.execution_started = None;
        self.reset_execution_observation();
    }

    pub fn sample_execution(&mut self, running: bool) {
        if matches!(self.execution, ExecutionObservation::Sample) {
            self.running = running;
            if !running {
                self.last_progress = None;
                self.execution_started = None;
            }
        }
    }

    pub fn coverage(
        &self,
        session: &str,
        epoch: &str,
    ) -> Option<ycoding_client::transcript::Coverage> {
        if self.session != session
            || self.epoch != epoch
            || (self.older.is_empty() && self.anchor.is_none())
            || self.away()
        {
            return None;
        }
        let ids = || {
            self.messages
                .iter()
                .filter_map(|message| field(message, "id"))
        };
        let oldest = ids()
            .find(|id| self.older.contains(*id))
            .or_else(|| ids().next())?
            .to_owned();
        Some(ycoding_client::transcript::Coverage {
            oldest,
            before: self.before.clone(),
            older_rows: self.older.len(),
        })
    }

    pub fn latest(&mut self, session: &str, epoch: &str, snapshot: Value) -> io::Result<()> {
        self.latest_covered(session, epoch, snapshot, None)
    }

    pub fn latest_covered(
        &mut self,
        session: &str,
        epoch: &str,
        snapshot: Value,
        recovered_older: Option<usize>,
    ) -> io::Result<()> {
        if self.session != session || (self.epoch != epoch && !self.bounded) {
            self.drop_away();
        }
        self.grown = window::GROWTH;
        self.stalled = false;
        let missed = self.missed || self.epoch != epoch;
        self.show_latest(session, epoch, snapshot, recovered_older)?;
        self.missed = false;
        if missed {
            self.changes.missed(self.through.unwrap_or_default());
            if self.away() {
                self.reread();
            }
        }
        Ok(())
    }

    fn show_latest(
        &mut self,
        session: &str,
        epoch: &str,
        snapshot: Value,
        recovered_older: Option<usize>,
    ) -> io::Result<()> {
        if self.away() {
            return self.live(|live| live.replace(session, epoch, &snapshot, recovered_older));
        }
        if self.bounded
            && self.session == session
            && let Some(anchor) = self.anchor.as_ref().map(|anchor| anchor.id.clone())
            && self.find(&anchor).is_some()
        {
            let page = Page::parse(&snapshot, session, epoch)?;
            let first = page
                .messages
                .first()
                .and_then(|message| field(message, "id"));
            let holds = |id: &str| {
                page.messages
                    .iter()
                    .any(|message| field(message, "id") == Some(id))
            };
            if !page.head_unchanged
                && page.before.is_some()
                && !holds(&anchor)
                && (recovered_older.is_some()
                    || self.epoch != epoch
                    || first.is_none_or(|first| self.find(first).is_none()))
            {
                return self
                    .set_aside(|live| live.replace(session, epoch, &snapshot, recovered_older));
            }
        }
        self.replace(session, epoch, &snapshot, recovered_older)
    }

    fn replace(
        &mut self,
        session: &str,
        epoch: &str,
        snapshot: &Value,
        recovered_older: Option<usize>,
    ) -> io::Result<()> {
        let page = Page::parse(snapshot, session, epoch)?;
        let same_source = self.epoch == epoch;
        let same_session = self.session == session;
        if same_source && same_session && page.through < self.through {
            return Err(io::Error::other(
                "the Session snapshot is older than the current view",
            ));
        }
        if page.head_unchanged {
            if !same_source || !same_session || self.head_token.as_deref() != page.head_token {
                return Err(io::Error::other(
                    "The unchanged snapshot has no matching resident head",
                ));
            }
            self.info = snapshot["session"].clone();
            self.through = page.through;
            return Ok(());
        }
        if !same_source || !same_session {
            self.changes = window::Changes::default();
            self.loaded.clear();
        }
        if !same_source {
            self.older.clear();
            self.promoted.clear();
            self.overlay.clear_all();
            self.overlay_messages.clear();
            self.reset_execution_observation();
        } else if !same_session {
            if !self.session.is_empty() {
                self.overlay.clear_session(&self.session);
            }
            self.overlay.clear_session(session);
            self.overlay_messages.clear();
            self.older.clear();
            self.promoted.clear();
            self.reset_execution_observation();
        }
        self.session = session.to_owned();
        let anchored = same_source
            && same_session
            && page.before.is_some()
            && self
                .anchor
                .as_ref()
                .is_some_and(|anchor| self.find(&anchor.id).is_some());
        let resident: Vec<_> = self
            .messages
            .iter()
            .filter_map(|message| {
                let id = field(message, "id")?;
                (!self.promoted.contains(id)).then_some(id)
            })
            .collect();
        let incoming_ids: Vec<_> = page
            .messages
            .iter()
            .filter_map(|message| field(message, "id"))
            .collect();
        let overlap = if recovered_older.is_none()
            && (!self.older.is_empty() || self.anchor.is_some())
            && same_source
            && same_session
            && page.before.is_some()
        {
            incoming_ids
                .first()
                .and_then(|first| resident.iter().position(|id| id == first))
                .filter(|&index| {
                    resident.len() - index <= incoming_ids.len()
                        && resident[index..] == incoming_ids[..resident.len() - index]
                })
        } else {
            None
        };
        let preserve_cursor = overlap.is_some();
        let joined = overlap
            .and_then(|index| index.checked_sub(1))
            .map(|index| resident[index].to_owned());
        if let Some(index) = overlap {
            self.older
                .extend(resident[..index].iter().map(|id| (*id).to_owned()));
        } else {
            self.older.clear();
        }
        let incoming = page
            .messages
            .iter()
            .enumerate()
            .filter_map(|(index, message)| Some((field(message, "id")?, index)))
            .collect::<BTreeMap<_, _>>();
        let mut kept = Vec::new();
        let mut next_canonical = page.messages.len();
        let mut unprojected = vec![Vec::new(); next_canonical + 1];
        for message in self.messages.drain(..).rev() {
            let Some(id) = field(&message, "id") else {
                continue;
            };
            if let Some(&index) = incoming.get(id) {
                next_canonical = index;
                self.promoted.remove(id);
                let canonical = &page.messages[index];
                if message["retry"] != canonical["retry"]
                    || message["reroutes"] != canonical["reroutes"]
                {
                    self.overlay.clear_message(session, id);
                    self.overlay_messages.remove(id);
                }
            } else if self.older.contains(id) {
                kept.push(message);
            } else if self.promoted.contains(id) {
                unprojected[next_canonical].push(message);
            } else {
                self.overlay.clear_message(session, id);
                self.overlay_messages.remove(id);
            }
        }
        kept.reverse();
        for (pending, canonical) in unprojected
            .into_iter()
            .zip(page.messages.iter().map(Some).chain([None]))
        {
            kept.extend(pending.into_iter().rev());
            if let Some(canonical) = canonical {
                let mut message = page.resident(canonical);
                if message["type"] == "assistant"
                    && let Some(id) = field(&message, "id").map(str::to_owned)
                {
                    reconcile_live_overlay(&mut self.overlay, session, &id, &mut message);
                    if self.overlay.message_buffers(session, &id).next().is_none() {
                        self.overlay_messages.remove(&id);
                    }
                }
                kept.push(message);
            }
        }
        self.messages = kept;
        for id in &self.older {
            if !self.loaded.contains_key(id) {
                self.loaded
                    .insert(id.clone(), self.through.unwrap_or_default());
            }
        }
        self.loaded.retain(|id, _| self.older.contains(id));
        if let Some(count) = recovered_older {
            self.older.extend(
                page.rows
                    .iter()
                    .take(count)
                    .filter(|row| !context_record(row))
                    .filter_map(|row| field(row, "id"))
                    .map(str::to_owned),
            );
        }
        if preserve_cursor {
            let incoming: BTreeSet<_> = page
                .compactions
                .iter()
                .filter_map(|record| field(&record.message, "id"))
                .collect();
            self.compactions.retain(|record| {
                field(&record.message, "id").is_none_or(|id| !incoming.contains(id))
                    && record
                        .after
                        .as_ref()
                        .is_none_or(|id| self.older.contains(id))
            });
        } else {
            self.compactions.clear();
        }
        page.mark(&mut self.marks);
        self.compactions
            .extend(page.compactions.into_iter().map(|mut record| {
                record.after = record.after.or_else(|| joined.clone());
                record
            }));
        self.info = snapshot["session"].clone();
        self.epoch = epoch.to_owned();
        self.through = page.through;
        for id in &self.older {
            if !self.loaded.contains_key(id) {
                self.loaded
                    .insert(id.clone(), page.through.unwrap_or_default());
            }
        }
        let resident: BTreeSet<_> = self
            .messages
            .iter()
            .filter_map(|message| field(message, "id"))
            .collect();
        self.marks.retain(|id, _| resident.contains(id.as_str()));
        if !preserve_cursor {
            self.before = page.before.map(str::to_owned);
        }
        self.head_token = (self.promoted.is_empty() && self.overlay_messages.is_empty())
            .then(|| page.head_token.map(str::to_owned))
            .flatten();
        if anchored
            && self.before.is_some()
            && self
                .anchor
                .as_ref()
                .is_some_and(|anchor| self.find(&anchor.id).is_none())
        {
            self.anchor = Some(Anchor {
                id: HISTORY_STATUS.into(),
                line: 0,
            });
        }
        self.bump_revision();
        Ok(())
    }

    pub fn older(
        &mut self,
        session: &str,
        epoch: &str,
        cursor: &str,
        snapshot: Value,
    ) -> io::Result<bool> {
        let place = Place::Before(cursor.to_owned());
        if self.wanted.as_ref() == Some(&place) {
            self.wanted = None;
        }
        if self.before.as_deref() != Some(cursor) || self.epoch != epoch {
            return Ok(false);
        }
        let page = Page::parse(&snapshot, session, epoch)?;
        if page.head_unchanged {
            return Err(io::Error::other(
                "An older snapshot cannot revalidate the head",
            ));
        }
        if page.before == Some(cursor) {
            return Err(io::Error::other("the history cursor did not advance"));
        }
        let Some(deleted) = self.overtaken(&page)? else {
            self.wanted = Some(place);
            return Ok(false);
        };
        page.mark(&mut self.marks);
        let seen: BTreeSet<_> = self
            .messages
            .iter()
            .filter_map(|message| field(message, "id"))
            .collect();
        let mut earlier = Vec::new();
        let mut projected = BTreeSet::new();
        for &message in &page.messages {
            let Some(id) = field(message, "id").filter(|id| !deleted.contains(*id)) else {
                continue;
            };
            self.older.insert(id.to_owned());
            if !seen.contains(id) {
                self.loaded
                    .insert(id.to_owned(), page.through.unwrap_or_default());
            }
            let confirmed = self.tail.is_none() && self.promoted.remove(id);
            if confirmed {
                projected.insert(id);
            }
            if confirmed || !seen.contains(id) {
                earlier.push(page.resident(message));
            }
        }
        self.messages
            .retain(|message| field(message, "id").is_none_or(|id| !projected.contains(id)));
        earlier.append(&mut self.messages);
        self.messages = earlier;
        let known: BTreeSet<_> = self
            .compactions
            .iter()
            .filter_map(|record| field(&record.message, "id").map(str::to_owned))
            .collect();
        let last = page
            .rows
            .iter()
            .rfind(|row| !context_record(row))
            .and_then(|row| field(row, "id"));
        for record in &mut self.compactions {
            record.after = record.after.take().or_else(|| last.map(str::to_owned));
        }
        self.compactions.splice(
            0..0,
            page.compactions
                .into_iter()
                .filter(|record| field(&record.message, "id").is_none_or(|id| !known.contains(id))),
        );
        self.before = page.before.map(str::to_owned);
        self.marks.retain(|id, _| !deleted.contains(id));
        self.toward = Some(window::Side::Older);
        self.grown = window::GROWTH;
        if page.through != self.through {
            self.head_token = None;
        }
        self.bump_revision();
        Ok(true)
    }

    pub fn staged_message(&self) -> Option<&str> {
        field(&self.info["revert"], "messageID")
    }

    pub fn before_staged(&self) -> &[Value] {
        let messages = self.newest();
        let Some(id) = self.staged_message() else {
            return messages;
        };
        let at = messages
            .iter()
            .position(|message| field(message, "id") == Some(id));
        &messages[..at.unwrap_or_default()]
    }

    pub fn recorded(&self) -> Vec<&Value> {
        let mut records = BTreeMap::<Option<&str>, Vec<&Value>>::new();
        for record in self.newest_compactions() {
            records
                .entry(record.after.as_deref())
                .or_default()
                .push(&record.message);
        }
        let mut result = records.remove(&None).unwrap_or_default();
        for message in self.newest() {
            result.push(message);
            if let Some(id) = field(message, "id") {
                result.extend(records.remove(&Some(id)).into_iter().flatten());
            }
        }
        result
    }

    pub fn loaded_older(&self) -> bool {
        !self.older.is_empty()
    }

    pub fn find(&self, id: &str) -> Option<&Value> {
        self.messages
            .iter()
            .chain(self.away().then(|| self.newest()).into_iter().flatten())
            .find(|message| field(message, "id") == Some(id))
    }

    pub fn pending(&self, id: &str) -> Option<&Value> {
        self.pending
            .iter()
            .find(|message| field(message, "id") == Some(id))
    }

    pub fn record_pending(&mut self, pending: Value) {
        if let Some(id) = field(&pending, "id") {
            if self.find(id).is_some() {
                return;
            }
            if let Some(existing) = self
                .pending
                .iter_mut()
                .find(|item| field(item, "id") == Some(id))
            {
                match (
                    pending_edit_revision(existing),
                    pending_edit_revision(&pending),
                ) {
                    (Some(_), None) => return,
                    (Some(current), Some(incoming)) if current > incoming => return,
                    _ => {}
                }
                *existing = pending;
            } else {
                self.pending.push(pending);
            }
        }
    }

    pub fn apply_pending_edit(&mut self, input_id: &str, text: &str, edit_revision: u64) -> bool {
        if edit_revision > MAX_SAFE_EDIT_REVISION {
            return false;
        }
        let Some(item) = self
            .pending
            .iter_mut()
            .find(|item| field(item, "id") == Some(input_id))
        else {
            return false;
        };
        if let Some(current) = pending_edit_revision(item)
            && edit_revision < current
        {
            return false;
        }
        item["editRevision"] = json!(edit_revision);
        if let Some(data) = item.get_mut("data").and_then(Value::as_object_mut) {
            data.insert("text".to_owned(), json!(text));
        }
        true
    }

    pub fn event(&mut self, session: &str, epoch: &str, event: &Value) -> Event {
        if let Some(kind) = field(event, "type")
            && kind.starts_with("session.tool.")
            && (field(&event["data"], "sessionID").is_some_and(|owner| owner != session)
                || matches!(
                    kind,
                    "session.tool.invocation-settled"
                        | "session.tool.success"
                        | "session.tool.failed"
                ) && event.get("durable").is_none())
        {
            return Event::Ignored;
        }
        self.grown = self
            .grown
            .saturating_add(ycoding_client::transcript::weight(&event["data"]));
        if self.session == session
            && self.epoch == epoch
            && field(event, "sourceEpoch") == Some(epoch)
            && belongs_to(session, event)
            && let Some(seq) = event["durable"]["seq"].as_u64()
        {
            self.note(session, seq, event);
        }
        let result = self.live(|live| live.apply(session, epoch, event));
        if result != Event::Ignored {
            self.bump_revision();
        }
        if !self.running {
            self.last_progress = None;
            self.execution_started = None;
        } else if result == Event::Applied
            && field(event, "type").is_some_and(|kind| {
                kind == "session.execution.started"
                    || kind.starts_with("session.step.")
                    || kind.starts_with("session.text.")
                    || kind.starts_with("session.reasoning.")
                    || kind.starts_with("session.tool.")
            })
        {
            self.last_progress = Some(Instant::now());
        }
        result
    }

    /// Records what a durable event changed and brings rows up to date that were read apart from
    /// the live ones, each only when the event is newer than the row.
    fn note(&mut self, session: &str, seq: u64, event: &Value) {
        let (kind, data) = (field(event, "type").unwrap_or_default(), &event["data"]);
        let behind = self.away() || self.through.is_some_and(|through| through >= seq);
        match kind {
            "session.input.deleted" => {
                let Some(id) = field(data, "inputID") else {
                    return;
                };
                self.changes.deleted(id, seq);
                if behind && self.outdated(id, seq) {
                    self.remove(id);
                    if self.away() && self.messages.is_empty() {
                        self.return_to_latest();
                    }
                }
            }
            "session.revert.committed" => {
                self.changes.reverted(seq);
                if self.away() && self.loaded.values().any(|&through| through < seq) {
                    self.return_to_latest();
                }
            }
            "session.input.consumed" => {
                for id in data["inputIDs"].as_array().into_iter().flatten() {
                    let Some(id) = id.as_str() else { continue };
                    self.changes.edited(id, seq);
                    if behind && self.outdated(id, seq) {
                        let mut changed = false;
                        if let Some(message) = self
                            .messages
                            .iter_mut()
                            .find(|message| field(message, "id") == Some(id))
                        {
                            message["time"]["consumed"] = event["created"].clone();
                            changed = true;
                        }
                        if changed {
                            self.bump_revision();
                        }
                        self.loaded.insert(id.to_owned(), seq);
                    }
                }
            }
            _ => {
                let Some(id) = field(data, "assistantMessageID") else {
                    return;
                };
                self.changes.edited(id, seq);
                if !behind || !self.outdated(id, seq) {
                    return;
                }
                match kind {
                    "session.step.ended" | "session.step.failed" => {
                        let mut changed = false;
                        if let Some(message) = self
                            .messages
                            .iter_mut()
                            .find(|message| field(message, "id") == Some(id))
                        {
                            message["time"]["completed"] = event["created"].clone();
                            changed = true;
                        }
                        if changed {
                            self.bump_revision();
                        }
                    }
                    kind if kind.starts_with("session.text.")
                        || kind.starts_with("session.reasoning.")
                        || kind.starts_with("session.tool.") =>
                    {
                        self.part(session, kind, data);
                        self.bump_revision();
                    }
                    _ => {}
                }
                self.loaded.insert(id.to_owned(), seq);
            }
        }
    }

    fn outdated(&self, id: &str, seq: u64) -> bool {
        self.loaded.get(id).is_some_and(|&through| through < seq)
    }

    fn apply(&mut self, session: &str, epoch: &str, event: &Value) -> Event {
        if let Some(source) = field(event, "sourceEpoch")
            && source != epoch
        {
            return Event::WrongEpoch;
        }
        let data = &event["data"];
        let kind = field(event, "type").unwrap_or_default();
        if event.get("durable").is_some() && field(event, "sourceEpoch") != Some(epoch) {
            return Event::WrongEpoch;
        }
        if !belongs_to(session, event) {
            return Event::Ignored;
        }
        if let Some(durable) = event.get("durable") {
            let Some(seq) = durable["seq"].as_u64() else {
                return Event::WrongEpoch;
            };
            let running = match kind {
                "session.execution.started" => Some(true),
                "session.execution.succeeded"
                | "session.execution.failed"
                | "session.execution.interrupted"
                | "session.deleted" => Some(false),
                _ => None,
            };
            if let Some(running) = running {
                if matches!(self.execution, ExecutionObservation::Durable(seen) if seen >= seq) {
                    return Event::Ignored;
                }
                if running && self.through.is_some_and(|seen| seen > seq) {
                    return Event::Ignored;
                }
                self.execution = ExecutionObservation::Durable(seq);
                self.running = running;
                self.execution_started = event["created"].as_u64().filter(|_| running);
            }
            if self.through.is_some_and(|seen| seen >= seq) {
                return Event::Ignored;
            }
            self.through = Some(seq);
        }
        self.head_token = None;
        let input = field(data, "inputID");
        match kind {
            "session.text.delta"
            | "session.reasoning.delta"
            | "session.tool.input.delta"
            | "session.tool.progress"
                if event.get("durable").is_none() =>
            {
                return self.delta(session, kind, data, delta_offset(event));
            }
            "session.input.admitted" => {
                if let Some(id) = input
                    && data["input"]["type"] == "user"
                {
                    self.record_pending(json!({
                        "id": id, "sessionID": session, "type": "user", "data": data["input"]["data"],
                        "delivery": data["input"]["delivery"], "admittedSeq": event["durable"]["seq"]
                    }));
                }
            }
            "session.input.promoted" | "session.input.withdrawn" | "session.input.deleted" => {
                if kind == "session.input.promoted"
                    && let Some(id) = input.filter(|id| self.find(id).is_none())
                    && let Some(pending) =
                        self.pending(id).filter(|pending| pending["type"] == "user")
                {
                    let data = &pending["data"];
                    let mut message = json!({"id":id,"type":"user","text":data["text"],"time":{"created":event["created"]}});
                    for key in ["files", "metadata"] {
                        if let Some(value) = data.get(key) {
                            message[key] = value.clone();
                        }
                    }
                    self.messages.push(message);
                    self.promoted.insert(id.to_owned());
                }
                self.pending.retain(|item| field(item, "id") != input);
                if kind == "session.input.deleted"
                    && let Some(id) = input
                {
                    self.remove(id);
                }
                if kind == "session.input.promoted"
                    && input.is_none_or(|id| self.find(id).is_none())
                {
                    return Event::Resnapshot;
                }
            }
            "session.input.steered" => {
                if let Some(item) = self
                    .pending
                    .iter_mut()
                    .find(|item| field(item, "id") == input)
                {
                    item["delivery"] = json!("steer");
                }
            }
            "session.input.consumed" => {
                if let Some(ids) = data["inputIDs"].as_array() {
                    for message in &mut self.messages {
                        if message["type"] == "user" && ids.contains(&message["id"]) {
                            message["time"]["consumed"] = event["created"].clone();
                        }
                    }
                }
            }
            "session.execution.started" => {}
            "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted" => {
                for message in &self.messages {
                    if message["type"] == "assistant"
                        && let Some(id) = field(message, "id")
                    {
                        self.overlay.settle_message(session, id);
                    }
                }
                for id in std::mem::take(&mut self.overlay_messages) {
                    self.overlay.settle_message(session, &id);
                }
            }
            "session.status" if field(data, "sessionID") == Some(session) => {
                self.messages
                    .retain(|message| message["id"] != WAITING_FOR_SPACE);
                if data["status"]["type"] == "retry" {
                    self.messages.push(json!({
                        "id": WAITING_FOR_SPACE, "sessionID": session, "type": "assistant",
                        "content": [{"type": "text", "text": data["status"]["message"]}],
                        "time": {"created": 0}
                    }));
                } else if data["status"]["type"] == "idle"
                    && matches!(self.execution, ExecutionObservation::Sample)
                {
                    self.execution = ExecutionObservation::Idle;
                    self.running = false;
                }
            }
            "session.step.started" => {
                if let Some(id) = field(data, "assistantMessageID") {
                    if let Some(message) = self.messages.iter_mut().find(|message| {
                        message["type"] == "assistant" && field(message, "id") == Some(id)
                    }) {
                        if let Some(time) = message["time"].as_object_mut() {
                            time.remove("completed");
                        }
                    } else {
                        self.messages
                            .push(json!({"id": id, "type": "assistant", "content": []}));
                    }
                }
            }
            "session.step.ended" | "session.step.failed" => {
                if let Some(id) = field(data, "assistantMessageID") {
                    self.overlay.settle_message(session, id);
                    self.overlay_messages.remove(id);
                    if let Some(message) = self.messages.iter_mut().find(|message| {
                        message["type"] == "assistant" && field(message, "id") == Some(id)
                    }) {
                        message["time"]["completed"] = event["created"].clone();
                    }
                }
                if field(data, "assistantMessageID").is_none_or(|id| self.find(id).is_none()) {
                    return Event::Resnapshot;
                }
            }
            "session.retry.scheduled" | "session.step.rerouted" => {
                if let Some(id) = field(data, "assistantMessageID") {
                    self.overlay.clear_message(session, id);
                    self.overlay_messages.remove(id);
                }
                return Event::Resnapshot;
            }
            "session.text.started"
            | "session.text.delta"
            | "session.text.ended"
            | "session.reasoning.started"
            | "session.reasoning.delta"
            | "session.reasoning.ended"
            | "session.tool.input.started"
            | "session.tool.input.ended"
            | "session.tool.called"
            | "session.tool.invocation-settled"
            | "session.tool.success"
            | "session.tool.failed" => {
                if !self.part(session, kind, data) {
                    return Event::Resnapshot;
                }
            }
            "session.renamed" => self.info["title"] = data["title"].clone(),
            "session.cue.detected" | "session.recall.recorded" | "session.autonomy.updated" => {}
            "session.synthetic" => {
                let Some(message) = dots_write_notice(session, event) else {
                    return Event::Resnapshot;
                };
                if field(&message, "id").is_some_and(|id| self.find(id).is_some()) {
                    return Event::Ignored;
                }
                self.messages.push(message);
            }
            "session.compaction.ended"
            | "session.compaction.started"
            | "session.compaction.failed"
            | "session.context.observed" => {}
            "session.shell.started" => {
                let Some(message) = shell_started(session, event) else {
                    return Event::Resnapshot;
                };
                if field(&message, "id").is_some_and(|id| self.find(id).is_some())
                    || field(&message, "shellID").is_some_and(|shell_id| {
                        self.messages.iter().any(|row| {
                            row["type"] == "shell" && field(row, "shellID") == Some(shell_id)
                        })
                    })
                {
                    return Event::Ignored;
                }
                self.messages.push(message);
            }
            "session.shell.ended" => {
                if !apply_shell_ended(&mut self.messages, session, event) {
                    return Event::Resnapshot;
                }
            }
            "session.moved"
            | "session.deleted"
            | "session.archived"
            | "session.unarchived"
            | "session.skill.activated"
            | "session.model.selected"
            | "session.agent.selected"
            | "session.revert.committed" => return Event::Resnapshot,
            kind if kind.starts_with("permission.")
                || kind.starts_with("guardrail.")
                || kind.starts_with("question.")
                || kind.starts_with("form.")
                || kind.starts_with("session.review.")
                || kind.starts_with("session.task.") =>
            {
                return Event::RecheckDecisions;
            }
            _ => return Event::Ignored,
        }
        Event::Applied
    }

    /// Returns how much of the part was held before the delta grew it.
    fn offer(
        &mut self,
        key: &DeltaKey,
        offset: Option<usize>,
        delta: &str,
    ) -> Result<usize, Event> {
        let before = self.overlay.buffer(key).map_or(0, str::len);
        let offered = self.overlay.offer(
            key.session_id.as_str(),
            key.message_id.as_str(),
            key.part.clone(),
            offset,
            delta,
        );
        if matches!(offered, Offer::Grown | Offer::Gap) {
            self.overlay_messages.insert(key.message_id.clone());
        }
        match offered {
            Offer::Grown => Ok(before),
            Offer::Gap if self.reread.is_none_or(|at| at.elapsed() >= REREAD_EVERY) => {
                self.reread = Some(Instant::now());
                Err(Event::Resnapshot)
            }
            Offer::Gap | Offer::Known | Offer::Settled => Err(Event::Ignored),
        }
    }

    fn delta(&mut self, session: &str, kind: &str, data: &Value, offset: Option<usize>) -> Event {
        let Some(id) = field(data, "assistantMessageID") else {
            return Event::Ignored;
        };
        if field(data, "sessionID") != Some(session) {
            return Event::Ignored;
        }
        let message_index = self.messages.iter().rposition(|message| {
            message["type"] == "assistant" && field(message, "id") == Some(id)
        });
        if message_index.is_some_and(|index| !self.messages[index]["time"]["completed"].is_null()) {
            self.overlay.settle_message(session, id);
            self.overlay_messages.remove(id);
            return Event::Ignored;
        }
        match kind {
            "session.text.delta" | "session.reasoning.delta" => {
                let (Some(ordinal), Some(delta)) = (fragment_ordinal(data), field(data, "delta"))
                else {
                    return Event::Ignored;
                };
                let part_kind = fragment_kind(kind);
                let delta_part = fragment_delta_part(part_kind, ordinal);
                let key = DeltaKey::new(session, id, delta_part);
                if let Some(index) = message_index
                    && let Some(part) =
                        fragment_part(&mut self.messages[index]["content"], part_kind, ordinal)
                    && snapshot_fragment_settled(part)
                    && self.overlay.buffer(&key).is_none()
                {
                    self.overlay.settle_part(session, id, key.part);
                    return Event::Ignored;
                }
                let before = match self.offer(&key, offset, delta) {
                    Ok(before) => before,
                    Err(event) => return event,
                };
                if let Some(index) = message_index
                    && let Some(part) =
                        fragment_part(&mut self.messages[index]["content"], part_kind, ordinal)
                    && let Some(buffered) = self.overlay.buffer(&key)
                {
                    update_buffer(&mut part["text"], buffered, before);
                }
                Event::Applied
            }
            "session.tool.input.delta" => {
                let (Some(call_id), Some(delta)) = (field(data, "callID"), field(data, "delta"))
                else {
                    return Event::Ignored;
                };
                let delta_part = DeltaPart::ToolInput(call_id.to_owned());
                let key = DeltaKey::new(session, id, delta_part);
                if let Some(index) = message_index
                    && let Some(part) = tool_part(&mut self.messages[index]["content"], call_id)
                    && matches!(
                        field(&part["state"], "status"),
                        Some("running" | "completed" | "error")
                    )
                {
                    self.overlay.settle_tool_input(session, id, call_id);
                    return Event::Ignored;
                }
                let before = match self.offer(&key, offset, delta) {
                    Ok(before) => before,
                    Err(event) => return event,
                };
                if let Some(index) = message_index
                    && let Some(part) = tool_part(&mut self.messages[index]["content"], call_id)
                    && part["state"]["status"] == "streaming"
                    && let Some(buffered) = self.overlay.buffer(&key)
                {
                    update_buffer(&mut part["state"]["rawInput"], buffered, before);
                }
                Event::Applied
            }
            "session.tool.progress" => {
                let Some(call_id) = field(data, "callID") else {
                    return Event::Ignored;
                };
                let delta_part = DeltaPart::ToolProgress(call_id.to_owned());
                let key = DeltaKey::new(session, id, delta_part.clone());
                if self.overlay.is_part_settled(&key) {
                    return Event::Ignored;
                }
                if let Some(index) = message_index
                    && let Some(part) = tool_part(&mut self.messages[index]["content"], call_id)
                    && matches!(field(&part["state"], "status"), Some("completed" | "error"))
                {
                    self.overlay.settle_tool(session, id, call_id);
                    return Event::Ignored;
                }
                let encoded = json!({"content": data["content"], "structured": data["structured"]})
                    .to_string();
                let Some(buffered) = self
                    .overlay
                    .apply_delta(session, id, delta_part, &encoded, true)
                else {
                    return Event::Ignored;
                };
                self.overlay_messages.insert(id.to_owned());
                if let Some(index) = message_index
                    && let Some(part) = tool_part(&mut self.messages[index]["content"], call_id)
                    && part["state"]["status"] == "running"
                {
                    apply_tool_progress_json(part, buffered);
                }
                Event::Applied
            }
            _ => Event::Ignored,
        }
    }

    fn part(&mut self, session: &str, kind: &str, data: &Value) -> bool {
        let Some(id) = field(data, "assistantMessageID") else {
            return false;
        };
        match kind {
            "session.text.ended" => {
                if let Some(ordinal) = fragment_ordinal(data) {
                    self.overlay
                        .settle_part(session, id, DeltaPart::Text(ordinal));
                }
            }
            "session.reasoning.ended" => {
                if let Some(ordinal) = fragment_ordinal(data) {
                    self.overlay
                        .settle_part(session, id, DeltaPart::Reasoning(ordinal));
                }
            }
            "session.tool.input.ended" | "session.tool.called" => {
                if let Some(call) = field(data, "callID") {
                    self.overlay.settle_tool_input(session, id, call);
                }
            }
            "session.tool.success" | "session.tool.failed" => {
                if let Some(call) = field(data, "callID") {
                    self.overlay.settle_tool(session, id, call);
                }
            }
            _ => {}
        }
        if self.overlay.message_buffers(session, id).next().is_none() {
            self.overlay_messages.remove(id);
        }
        if kind == "session.tool.input.ended" {
            return true;
        }
        let Some(content) = self
            .messages
            .iter_mut()
            .find(|message| message["type"] == "assistant" && field(message, "id") == Some(id))
            .and_then(|message| message["content"].as_array_mut())
        else {
            return false;
        };
        if kind.starts_with("session.tool.") {
            let Some(call) = field(data, "callID") else {
                return false;
            };
            if kind == "session.tool.invocation-settled" {
                let Some(part) = content
                    .iter_mut()
                    .find(|part| part["type"] == "tool" && part["id"] == call)
                else {
                    return false;
                };
                if part["name"] != "execute" || part["state"]["status"] != "running" {
                    return true;
                }
                let invocation = &data["invocation"];
                if !settled(invocation) {
                    return false;
                }
                let structured = &mut part["state"]["structured"];
                if !structured.is_null() && !structured.is_object() {
                    return false;
                }
                let mut calls = structured
                    .get_mut("toolCalls")
                    .and_then(Value::as_array_mut)
                    .map(std::mem::take)
                    .unwrap_or_default();
                if let Some(existing) = calls.iter_mut().find(|old| old["id"] == invocation["id"]) {
                    if !settled(existing) {
                        *existing = invocation.clone();
                    }
                } else {
                    calls.push(invocation.clone());
                }
                calls.sort_by_key(|call| call["index"].as_u64().unwrap_or(u64::MAX));
                structured["toolCalls"] = Value::Array(calls);
                return true;
            }
            let status = match kind {
                "session.tool.input.started" => "streaming",
                "session.tool.called" => "running",
                "session.tool.success" => "completed",
                _ => "error",
            };
            let part = if let Some(part) = content
                .iter_mut()
                .find(|part| part["type"] == "tool" && field(part, "id") == Some(call))
            {
                if matches!(field(&part["state"], "status"), Some("completed" | "error")) {
                    return true;
                }
                part["state"]["status"] = json!(status);
                part
            } else if let Some(name) = field(data, "name") {
                content.push(
                    json!({"type":"tool", "id":call, "name":name, "state":{"status":status}}),
                );
                content.last_mut().expect("pushed tool part")
            } else {
                return false;
            };
            match kind {
                "session.tool.input.started" => {
                    let key = DeltaKey::new(session, id, DeltaPart::ToolInput(call.to_owned()));
                    if let Some(raw) = self.overlay.buffer(&key) {
                        part["state"]["rawInput"] = json!(raw);
                    }
                }
                "session.tool.called" => {
                    if data["executed"].is_boolean() {
                        part["executed"] = data["executed"].clone();
                    }
                    if let Some(state) = part["state"].as_object_mut() {
                        state.remove("rawInput");
                    }
                    if data["input"].is_object() {
                        part["state"]["input"] = data["input"].clone();
                    }
                    let key = DeltaKey::new(session, id, DeltaPart::ToolProgress(call.to_owned()));
                    if let Some(progress) = self.overlay.buffer(&key) {
                        apply_tool_progress_json(part, progress);
                    }
                }
                "session.tool.success" | "session.tool.failed" => {
                    if data["executed"].is_boolean() && part["executed"] != true {
                        part["executed"] = data["executed"].clone();
                    }
                    if let Some(state) = part["state"].as_object_mut() {
                        state.remove("rawInput");
                    }
                    if data["content"].is_array() {
                        part["state"]["content"] = data["content"].clone();
                    }
                    if data["structured"].is_object() {
                        project_structured(part, data["structured"].clone(), false);
                    } else if matches!(field(part, "name"), Some("image_gen" | "video_gen")) {
                        part["state"]["structured"] = Value::Null;
                    }
                    if data["error"].is_object() {
                        part["state"]["error"] = data["error"].clone();
                    }
                }
                _ => {}
            }
        } else {
            let part_kind = fragment_kind(kind);
            if kind.ends_with(".started") {
                let count = content
                    .iter()
                    .filter(|part| part["type"] == part_kind)
                    .count();
                let ordinal = fragment_ordinal(data).unwrap_or(count);
                if ordinal != count {
                    return ordinal < count;
                }
                let key = DeltaKey::new(session, id, fragment_delta_part(part_kind, ordinal));
                let text = self.overlay.buffer(&key).unwrap_or("");
                content.push(json!({"type": part_kind, "text": text}));
            } else {
                let count = content
                    .iter()
                    .filter(|part| part["type"] == part_kind)
                    .count();
                let target_ordinal = match fragment_ordinal(data) {
                    Some(ordinal) => Some(ordinal),
                    None => count.checked_sub(1),
                };
                let Some(ordinal) = target_ordinal else {
                    return false;
                };
                let Some(part) = content
                    .iter_mut()
                    .filter(|part| part["type"] == part_kind)
                    .nth(ordinal)
                else {
                    return false;
                };
                if kind.ends_with(".delta") {
                    let mut text = part["text"].as_str().unwrap_or_default().to_owned();
                    text.push_str(data["delta"].as_str().unwrap_or_default());
                    part["text"] = Value::String(text);
                } else {
                    self.overlay
                        .settle_part(session, id, fragment_delta_part(part_kind, ordinal));
                    if self.overlay.message_buffers(session, id).next().is_none() {
                        self.overlay_messages.remove(id);
                    }
                    part["text"] = data["text"].clone();
                }
            }
        }
        true
    }
}

fn fragment_kind(kind: &str) -> &'static str {
    if kind.starts_with("session.text.") {
        "text"
    } else {
        "reasoning"
    }
}

fn fragment_delta_part(part_kind: &str, ordinal: usize) -> DeltaPart {
    if part_kind == "text" {
        DeltaPart::Text(ordinal)
    } else {
        DeltaPart::Reasoning(ordinal)
    }
}

fn fragment_ordinal(data: &Value) -> Option<usize> {
    usize::try_from(data["ordinal"].as_u64()?).ok()
}

const WAITING_FOR_SPACE: &str = "waiting_for_space";

fn fragment_part<'a>(content: &'a mut Value, kind: &str, ordinal: usize) -> Option<&'a mut Value> {
    content
        .as_array_mut()?
        .iter_mut()
        .filter(|part| part["type"] == kind)
        .nth(ordinal)
}

fn tool_part<'a>(content: &'a mut Value, call_id: &str) -> Option<&'a mut Value> {
    content
        .as_array_mut()?
        .iter_mut()
        .find(|part| part["type"] == "tool" && field(part, "id") == Some(call_id))
}

fn snapshot_fragment_settled(part: &Value) -> bool {
    field(part, "text").is_some() || !part["time"]["completed"].is_null()
}

fn update_buffer(target: &mut Value, buffered: &str, before: usize) {
    if let Value::String(text) = target
        && text.len() == before
    {
        text.push_str(&buffered[before..]);
    } else {
        *target = Value::String(buffered.to_owned());
    }
}

fn settled(call: &Value) -> bool {
    field(call, "id").is_some()
        && call["index"].as_u64().is_some()
        && field(call, "tool").is_some()
        && field(call, "name").is_some()
        && matches!(field(call, "status"), Some("completed" | "error"))
}

fn project_structured(part: &mut Value, mut next: Value, progress: bool) {
    if part["name"] == "execute" {
        let previous = &mut part["state"]["structured"];
        let mut held = BTreeMap::<String, Value>::new();
        if let Some(calls) = previous.get_mut("toolCalls").and_then(Value::as_array_mut) {
            for call in calls.iter_mut().filter(|call| settled(call)) {
                if let Some(id) = field(call, "id") {
                    held.insert(id.to_owned(), call.take());
                }
            }
        }
        if !held.is_empty() || next["toolCalls"].is_array() {
            let mut calls = next["toolCalls"]
                .as_array_mut()
                .map(std::mem::take)
                .unwrap_or_default();
            for call in &mut calls {
                if let Some(settled) = field(call, "id").and_then(|id| held.remove(id)) {
                    *call = settled;
                } else if progress && (call["name"] == "video_gen" || call["tool"] == "video_gen") {
                    call["status"] = json!("running");
                } else if progress && (call["name"] == "image_gen" || call["tool"] == "image_gen") {
                    call["status"] = json!("running");
                    call["structured"] = Value::Null;
                }
            }
            calls.extend(held.into_values());
            calls.sort_by_key(|call| call["index"].as_u64().unwrap_or(u64::MAX));
            next["toolCalls"] = Value::Array(calls);
        }
    }
    part["state"]["structured"] = next;
}

fn apply_tool_progress_json(target: &mut Value, encoded: &str) {
    let Ok(mut progress) = serde_json::from_str::<Value>(encoded) else {
        return;
    };
    if progress["content"].is_array() {
        target["state"]["content"] = progress["content"].take();
    }
    if progress["structured"].is_object() {
        project_structured(target, progress["structured"].take(), true);
    }
}

fn apply_overlay_buffer(content: &mut Value, part: &DeltaPart, value: &str) {
    match part {
        DeltaPart::Text(ordinal) => {
            if let Some(target) = fragment_part(content, "text", *ordinal) {
                target["text"] = json!(value);
            }
        }
        DeltaPart::Reasoning(ordinal) => {
            if let Some(target) = fragment_part(content, "reasoning", *ordinal) {
                target["text"] = json!(value);
            }
        }
        DeltaPart::ToolInput(call_id) => {
            if let Some(target) = tool_part(content, call_id)
                && target["state"]["status"] == "streaming"
            {
                target["state"]["rawInput"] = json!(value);
            }
        }
        DeltaPart::ToolProgress(call_id) => {
            if let Some(target) = tool_part(content, call_id)
                && target["state"]["status"] == "running"
            {
                apply_tool_progress_json(target, value);
            }
        }
    }
}

fn reconcile_live_overlay(
    overlay: &mut LiveOverlay,
    session: &str,
    message_id: &str,
    message: &mut Value,
) {
    let completed = !message["time"]["completed"].is_null();
    if !completed {
        resume_live(overlay, session, message_id, message);
    }
    let mut settled_parts = Vec::new();
    if let Some(content) = message["content"].as_array() {
        let mut text_ordinal = 0usize;
        let mut reasoning_ordinal = 0usize;
        for part in content {
            match field(part, "type") {
                Some("text") => {
                    if snapshot_fragment_settled(part) {
                        settled_parts.push(DeltaPart::Text(text_ordinal));
                    }
                    text_ordinal += 1;
                }
                Some("reasoning") => {
                    if snapshot_fragment_settled(part) {
                        settled_parts.push(DeltaPart::Reasoning(reasoning_ordinal));
                    }
                    reasoning_ordinal += 1;
                }
                Some("tool") => {
                    if let Some(call_id) = field(part, "id") {
                        match field(&part["state"], "status") {
                            Some("running") => {
                                settled_parts.push(DeltaPart::ToolInput(call_id.to_owned()));
                            }
                            Some("completed" | "error") => {
                                settled_parts.push(DeltaPart::ToolInput(call_id.to_owned()));
                                settled_parts.push(DeltaPart::ToolProgress(call_id.to_owned()));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    overlay.reconcile_snapshot_message(session, message_id, completed, settled_parts);
    let buffers: Vec<(DeltaPart, String)> = overlay
        .message_buffers(session, message_id)
        .map(|(part, value)| (part.clone(), value.to_owned()))
        .collect();
    for (part, value) in buffers {
        apply_overlay_buffer(&mut message["content"], &part, &value);
    }
}

/// Takes what a snapshot reports for a reply still being written.
fn resume_live(overlay: &mut LiveOverlay, session: &str, message_id: &str, message: &Value) {
    overlay.resume_message(session, message_id, message);
    let tools = message["metadata"][LIVE_METADATA]["tool"].as_object();
    for (call, tool) in tools.into_iter().flatten() {
        if tool.get("content").is_some() || tool.get("structured").is_some() {
            overlay.apply_delta(
                session,
                message_id,
                DeltaPart::ToolProgress(call.clone()),
                &json!({"content": tool["content"], "structured": tool["structured"]}).to_string(),
                true,
            );
        }
    }
}

fn context_record(message: &Value) -> bool {
    message["type"] == "compaction"
        || (message["type"] == "synthetic"
            && !message["metadata"]["compactionCheckpoint"].is_null())
}

fn dots_write_notice(session: &str, event: &Value) -> Option<Value> {
    let data = &event["data"];
    let metadata = &data["metadata"];
    let dots = &metadata["dots"];
    if event["durable"]["version"] != 1
        || field(data, "sessionID") != Some(session)
        || metadata.as_object()?.len() != 1
        || dots["operation"] != "write"
        || field(dots, "path").is_none()
    {
        return None;
    }
    let event_id = event::Id::new(field(event, "id")?).ok()?;
    let id = session_message::Id::from_event(&event_id);
    let created = DateTimeUtcFromMillis::new(event["created"].as_f64()?).ok()?;
    Some(json!({
        "id": id.as_lossless().as_str()?,
        "type": "synthetic",
        "text": data["text"].as_str()?,
        "description": field(data, "description")?,
        "time": {"created": created.epoch_millis()},
        "metadata": metadata,
    }))
}

fn shell_started(session: &str, event: &Value) -> Option<Value> {
    let data = &event["data"];
    let shell = &data["shell"];
    if field(data, "sessionID") != Some(session) {
        return None;
    }
    let shell_id = field(shell, "id")?;
    let command = shell["command"].as_str()?;
    let status = field(shell, "status")?;
    let event_id = event::Id::new(field(event, "id")?).ok()?;
    let id = session_message::Id::from_event(&event_id);
    let created = DateTimeUtcFromMillis::new(event["created"].as_f64()?).ok()?;
    let mut row = json!({
        "id": id.as_lossless().as_str()?,
        "type": "shell",
        "shellID": shell_id,
        "command": command,
        "status": status,
        "time": {"created": created.epoch_millis()},
    });
    if let Some(metadata) = event.get("metadata").filter(|value| value.is_object()) {
        row["metadata"] = metadata.clone();
    }
    Some(row)
}

fn apply_shell_ended(messages: &mut [Value], session: &str, event: &Value) -> bool {
    let data = &event["data"];
    let shell = &data["shell"];
    let output = &data["output"];
    let (Some(shell_id), Some(status), Some(completed)) = (
        field(shell, "id"),
        field(shell, "status"),
        event["created"]
            .as_f64()
            .and_then(|ms| DateTimeUtcFromMillis::new(ms).ok()),
    ) else {
        return false;
    };
    if field(data, "sessionID") != Some(session) || !output.is_object() {
        return false;
    }
    let Some(message) = messages
        .iter_mut()
        .rev()
        .find(|row| row["type"] == "shell" && field(row, "shellID") == Some(shell_id))
    else {
        return false;
    };
    message["status"] = json!(status);
    match shell.get("exit").filter(|value| !value.is_null()) {
        Some(exit) => message["exit"] = exit.clone(),
        None => {
            if let Some(object) = message.as_object_mut() {
                object.remove("exit");
            }
        }
    }
    message["output"] = output.clone();
    message["time"]["completed"] = json!(completed.epoch_millis());
    true
}

struct Page<'a> {
    rows: &'a [Value],
    messages: Vec<&'a Value>,
    oversized: BTreeSet<&'a str>,
    compactions: Vec<Compaction>,
    before: Option<&'a str>,
    after: Option<&'a str>,
    through: Option<u64>,
    head_token: Option<&'a str>,
    head_unchanged: bool,
}

impl<'a> Page<'a> {
    fn parse(snapshot: &'a Value, session: &str, epoch: &str) -> io::Result<Self> {
        let invalid =
            || io::Error::other("the Session snapshot does not match the current connection");
        if field(&snapshot["session"], "id") != Some(session)
            || field(snapshot, "sourceEpoch") != Some(epoch)
            || field(&snapshot["watermark"], "aggregateID") != Some(session)
        {
            return Err(invalid());
        }
        let rows = snapshot["messages"].as_array().ok_or_else(invalid)?;
        let head_unchanged = snapshot["headUnchanged"].as_bool() == Some(true);
        let head_token = field(snapshot, "headToken");
        if head_unchanged
            && (!rows.is_empty() || snapshot.get("before").is_some() || head_token.is_none())
        {
            return Err(invalid());
        }
        let mut ids = BTreeSet::new();
        if !rows
            .iter()
            .all(|message| field(message, "id").is_some_and(|id| ids.insert(id)))
        {
            return Err(invalid());
        }
        let through = snapshot["watermark"]
            .get("seq")
            .map(|value| value.as_u64().ok_or_else(invalid))
            .transpose()?;
        let mut messages = Vec::new();
        let mut compactions = Vec::new();
        for row in rows {
            if !context_record(row) {
                messages.push(row);
            } else if row["type"] == "compaction" {
                compactions.push(Compaction {
                    after: messages
                        .last()
                        .and_then(|message| field(message, "id"))
                        .map(str::to_owned),
                    message: row.clone(),
                });
            }
        }
        let oversized = snapshot["oversized"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| ids.contains(*id))
            .collect();
        Ok(Self {
            rows,
            messages,
            oversized,
            compactions,
            before: field(snapshot, "before"),
            after: field(snapshot, "after"),
            through,
            head_token,
            head_unchanged,
        })
    }

    fn resident(&self, row: &Value) -> Value {
        if row["type"] != "assistant"
            || crate::answer::shortened(row)
            || !field(row, "id").is_some_and(|id| self.oversized.contains(id))
        {
            return row.clone();
        }
        json!({
            "id": row["id"],
            "type": "assistant",
            "time": row["time"],
            "finish": row["finish"],
            "error": row["error"],
            "metadata": {"ycoding.shortened": true}
        })
    }

    fn mark(&self, marks: &mut BTreeMap<String, String>) {
        for (message, cursor) in [
            (self.messages.first(), self.before),
            (self.messages.last(), self.after),
        ] {
            if let Some(id) = message.and_then(|message| field(message, "id"))
                && let Some(cursor) = cursor
            {
                marks.insert(id.to_owned(), cursor.to_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(epoch: &str, seq: u64, before: Option<&str>, ids: &[&str]) -> Value {
        let mut result = json!({"sourceEpoch":epoch,"session":{"id":"ses_a"},"watermark":{"aggregateID":"ses_a","seq":seq},
            "messages":ids.iter().map(|id| json!({"id":id,"type":"user","text":id})).collect::<Vec<_>>()});
        if let Some(before) = before {
            result["before"] = json!(before);
        }
        result
    }

    fn stream_app() -> crate::session::App {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_a".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.running = true;
        app
    }

    fn stream_page(seq: u64, parts: Value, completed: bool) -> Value {
        let mut page = snapshot("epoch_a", seq, None, &["msg_question"]);
        let mut assistant =
            json!({"id":"msg_reply","type":"assistant","content":parts,"time":{"created":1}});
        if completed {
            assistant["time"]["completed"] = json!(seq);
        }
        page["messages"].as_array_mut().unwrap().push(assistant);
        page
    }

    fn stream_event(app: &mut crate::session::App, kind: &str, seq: Option<u64>, data: Value) {
        let mut event = json!({"type":kind,"sourceEpoch":"epoch_a","created":seq,"data":data});
        event["data"]["sessionID"] = json!("ses_a");
        event["data"]["assistantMessageID"] = json!("msg_reply");
        if let Some(seq) = seq {
            event["durable"] = json!({"aggregateID":"ses_a","seq":seq});
        }
        app.transcript.event("ses_a", "epoch_a", &event);
    }

    fn stream_screen(app: &mut crate::session::App) -> String {
        *app.transcript.clock.get_or_insert(0) += 80;
        crate::testing::grid(&crate::view::frame(app, (90, 28)))
            .rows()
            .join("\n")
    }

    fn live_page(seq: u64, parts: Value, live: Value) -> Value {
        let mut page = stream_page(seq, parts, false);
        page["messages"][1]["metadata"] = json!({"ycoding.live": live});
        page
    }

    fn fragment(kind: &str, offset: Option<u64>, delta: &str) -> Value {
        let mut event = json!({"type":kind,"sourceEpoch":"epoch_a","data":{
            "sessionID":"ses_a","assistantMessageID":"msg_reply","ordinal":0,"callID":"call_1","delta":delta
        }});
        if let Some(offset) = offset {
            event["metadata"] = json!({"ycoding.offset": offset});
        }
        event
    }

    fn receive(app: &mut crate::session::App, event: Value) -> Event {
        app.transcript.event("ses_a", "epoch_a", &event)
    }

    fn open(app: &mut crate::session::App, page: Value) {
        app.transcript.latest("ses_a", "epoch_a", page).unwrap();
    }

    fn part_text(app: &crate::session::App, index: usize) -> String {
        app.transcript.messages.last().unwrap()["content"][index]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    #[test]
    fn a_shortened_private_step_creates_no_reply_or_preview_row() {
        let mut app = stream_app();
        let mut page = stream_page(3, json!([]), true);
        page["messages"][1]["metadata"] = json!({"ycoding.shortened":true});
        page["oversized"] = json!(["msg_reply"]);
        open(&mut app, page);
        let view = stream_screen(&mut app);
        assert!(!view.contains("Preview · Export"), "{view}");
        assert!(!view.contains("without writing an answer"), "{view}");
        assert!(!view.contains("✦  YCoding"), "{view}");
    }

    #[test]
    fn an_oversized_assistant_cannot_pass_flattened_tool_output_off_as_an_answer() {
        for older in [false, true] {
            let mut app = stream_app();
            app.transcript.running = false;
            let mut page = stream_page(
                3,
                json!([{"type":"text","text":"**Shell output is not the answer**"}]),
                true,
            );
            page["oversized"] = json!(["msg_reply"]);
            if older {
                open(&mut app, snapshot("epoch_a", 3, Some("p1"), &["msg_newer"]));
                assert!(
                    app.transcript
                        .older("ses_a", "epoch_a", "p1", page)
                        .unwrap()
                );
            } else {
                open(&mut app, page);
            }
            let shown = stream_screen(&mut app);
            assert!(!shown.contains("Shell output is not the answer"), "{shown}");
            assert_eq!(
                shown
                    .matches("Preview · Export for the full message")
                    .count(),
                1,
                "{shown}"
            );
            assert!(!shown.contains("without writing an answer"), "{shown}");
            assert!(crate::message_menu::content(&app, "msg_reply").is_none());
            let mut page =
                stream_page(4, json!([{"type":"text","text":"**Actual answer**"}]), true);
            page["oversized"] = json!(["msg_reply"]);
            page["messages"][1]["metadata"] = json!({"ycoding.shortened":true});
            open(&mut app, page);
            let typed = stream_screen(&mut app);
            assert_eq!(typed.matches("Actual answer").count(), 1, "{typed}");
            assert!(
                typed.contains("Preview · Export for the full message"),
                "{typed}"
            );
            open(
                &mut app,
                stream_page(5, json!([{"type":"text","text":"**Full answer**"}]), true),
            );
            let full = stream_screen(&mut app);
            assert!(full.contains("Full answer"), "{full}");
            assert!(!full.contains("Preview · Export"), "{full}");
        }
    }

    #[test]
    fn a_chat_opened_mid_reply_shows_the_words_and_thinking_so_far_and_continues_once() {
        let mut app = stream_app();
        open(
            &mut app,
            live_page(
                10,
                json!([{"type":"reasoning","text":""},{"type":"text","text":""}]),
                json!({"reasoning":{"0":"Weighing "},"text":{"0":"Alpha beta "}}),
            ),
        );
        assert_eq!(part_text(&app, 0), "Weighing ");
        assert_eq!(part_text(&app, 1), "Alpha beta ");
        assert!(stream_screen(&mut app).contains("Alpha beta"));

        assert_eq!(
            receive(&mut app, fragment("session.text.delta", Some(6), "beta ")),
            Event::Ignored
        );
        for (kind, offset, delta) in [
            ("session.text.delta", 6, "beta gamma"),
            ("session.reasoning.delta", 9, "options"),
        ] {
            assert_eq!(
                receive(&mut app, fragment(kind, Some(offset), delta)),
                Event::Applied
            );
        }
        assert_eq!(part_text(&app, 0), "Weighing options");
        assert_eq!(part_text(&app, 1), "Alpha beta gamma");
    }

    #[test]
    fn words_missed_while_disconnected_are_read_again_and_none_is_doubled() {
        let mut app = stream_app();
        let parts = json!([{"type":"text","text":""}]);
        open(&mut app, stream_page(10, parts.clone(), false));
        receive(&mut app, fragment("session.text.delta", Some(0), "Alpha "));
        assert_eq!(
            receive(&mut app, fragment("session.text.delta", Some(11), "gamma ")),
            Event::Resnapshot
        );
        assert_eq!(
            receive(&mut app, fragment("session.text.delta", Some(17), "delta")),
            Event::Ignored
        );
        assert_eq!(part_text(&app, 0), "Alpha ");

        open(
            &mut app,
            live_page(11, parts, json!({"text":{"0":"Alpha beta gamma "}})),
        );
        assert_eq!(part_text(&app, 0), "Alpha beta gamma delta");
    }

    #[test]
    fn running_tool_input_and_output_return_with_the_snapshot() {
        let mut app = stream_app();
        open(
            &mut app,
            live_page(
                10,
                json!([{"type":"tool","id":"call_1","name":"shell","state":{"status":"streaming"}}]),
                json!({"tool":{"call_1":{"input":"{\"command\":"}}}),
            ),
        );
        receive(
            &mut app,
            fragment("session.tool.input.delta", Some(11), "\"ls\"}"),
        );
        assert_eq!(
            app.transcript.messages.last().unwrap()["content"][0]["state"]["rawInput"],
            "{\"command\":\"ls\"}"
        );

        open(
            &mut app,
            live_page(
                11,
                json!([{"type":"tool","id":"call_1","name":"shell","state":{"status":"running"}}]),
                json!({"tool":{"call_1":{"content":[{"type":"text","text":"one\ntwo"}],"structured":{}}}}),
            ),
        );
        assert_eq!(
            app.transcript.messages.last().unwrap()["content"][0]["state"]["content"][0]["text"],
            "one\ntwo"
        );
    }

    #[test]
    fn an_older_service_still_appends_and_is_never_read_again_for_it() {
        let mut app = stream_app();
        open(
            &mut app,
            stream_page(10, json!([{"type":"text","text":""}]), false),
        );
        for delta in ["gamma ", "gamma "] {
            assert_eq!(
                receive(&mut app, fragment("session.text.delta", None, delta)),
                Event::Applied
            );
        }
        assert_eq!(part_text(&app, 0), "gamma gamma ");
    }

    #[test]
    fn a_reply_that_finished_keeps_only_its_stored_words() {
        let mut app = stream_app();
        open(
            &mut app,
            live_page(
                10,
                json!([{"type":"text","text":""}]),
                json!({"text":{"0":"Alpha "}}),
            ),
        );
        open(
            &mut app,
            stream_page(12, json!([{"type":"text","text":"Alpha beta."}]), true),
        );
        assert_eq!(
            receive(&mut app, fragment("session.text.delta", Some(6), "beta.")),
            Event::Ignored
        );
        assert_eq!(part_text(&app, 0), "Alpha beta.");
    }

    #[test]
    fn recovered_coverage_keeps_stable_rows_and_removes_deleted_older_rows_from_the_frame() {
        let mut app = stream_app();
        app.transcript
            .latest(
                "ses_a",
                "epoch_a",
                snapshot("epoch_a", 8, Some("c1"), &["msg_head"]),
            )
            .unwrap();
        let mut older = snapshot("epoch_a", 8, Some("c0"), &["msg_deleted", "msg_retained"]);
        older["messages"][0] = json!({"id":"msg_deleted","type":"system","text":"Older row to remove","time":{"created":1}});
        assert!(
            app.transcript
                .older("ses_a", "epoch_a", "c1", older)
                .unwrap()
        );
        app.transcript.anchor = Some(Anchor {
            id: HISTORY_STATUS.into(),
            line: 0,
        });
        let before = stream_screen(&mut app);
        assert!(before.contains("Older row to remove"), "{before}");
        let mut recovered = snapshot(
            "epoch_a",
            9,
            Some("c0"),
            &["msg_retained", "msg_head", "msg_new"],
        );
        recovered["messages"][0] = json!({"id":"msg_retained","type":"system","text":"retained row revised","time":{"created":2}});
        app.transcript
            .latest_covered("ses_a", "epoch_a", recovered, Some(1))
            .unwrap();
        let screen = stream_screen(&mut app);
        assert!(screen.contains("retained row revised"), "{screen}");
        assert!(!screen.contains("Older row to remove"));
        assert!(app.transcript.find("msg_deleted").is_none());
        assert_eq!(
            app.transcript.find("msg_retained").unwrap()["id"],
            "msg_retained"
        );
        assert_eq!(
            app.transcript.coverage("ses_a", "epoch_a").unwrap().oldest,
            "msg_retained"
        );
    }

    #[test]
    fn review_tui_full_delta_buffer_does_not_request_unchanged_frames() {
        let mut app = stream_app();
        app.transcript
            .latest(
                "ses_a",
                "epoch_a",
                stream_page(10, json!([{"type":"text","text":""}]), false),
            )
            .unwrap();
        let mut event = json!({"type":"session.text.delta","sourceEpoch":"epoch_a","data":{
            "sessionID":"ses_a","assistantMessageID":"msg_reply","ordinal":0,"delta":"x".repeat(1024*1024-1)
        }});
        assert_eq!(
            app.transcript.event("ses_a", "epoch_a", &event),
            Event::Applied
        );
        event["data"]["delta"] = json!("界");
        assert_eq!(
            app.transcript.event("ses_a", "epoch_a", &event),
            Event::Ignored
        );
        event["data"]["delta"] = json!("ab");
        assert_eq!(
            app.transcript.event("ses_a", "epoch_a", &event),
            Event::Applied
        );
        let text = app.transcript.messages.last().unwrap()["content"][0]["text"]
            .as_str()
            .unwrap();
        assert_eq!(text.len(), 1024 * 1024);
        assert!(text.ends_with('a'));
        assert_eq!(
            app.transcript.event("ses_a", "epoch_a", &event),
            Event::Ignored
        );
    }

    #[test]
    fn streamed_reply_stays_visible_across_partial_snapshots_and_final_replay() {
        let mut app = stream_app();
        let partial = |seq| stream_page(seq, json!([{"type":"text","text":""}]), false);
        app.transcript
            .latest("ses_a", "epoch_a", partial(10))
            .unwrap();
        stream_event(
            &mut app,
            "session.text.delta",
            None,
            json!({"ordinal":0,"delta":"Stable assistant reply"}),
        );
        assert!(stream_screen(&mut app).contains("Stable assistant reply"));
        assert!(
            app.transcript
                .latest("ses_a", "epoch_a", partial(9))
                .is_err()
        );
        for seq in [10, 11] {
            app.transcript
                .latest("ses_a", "epoch_a", partial(seq))
                .unwrap();
            assert!(
                stream_screen(&mut app).contains("Stable assistant reply"),
                "after snapshot {seq}"
            );
        }
        stream_event(
            &mut app,
            "session.text.delta",
            None,
            json!({"ordinal":0,"delta":" grows"}),
        );
        let final_text = "Stable assistant reply grows";
        assert!(stream_screen(&mut app).contains(final_text));
        let finished = stream_page(13, json!([{"type":"text","text":final_text}]), false);
        app.transcript.latest("ses_a", "epoch_a", finished).unwrap();
        stream_event(
            &mut app,
            "session.text.delta",
            None,
            json!({"ordinal":0,"delta":" grows"}),
        );
        stream_event(
            &mut app,
            "session.text.ended",
            Some(12),
            json!({"ordinal":0,"text":final_text}),
        );
        for _ in 0..2 {
            let painted = stream_screen(&mut app);
            assert_eq!(painted.matches(final_text).count(), 1);
            assert!(!painted.contains("grows grows"));
        }
    }

    #[test]
    fn a_corrected_answer_and_its_draft_show_once_each_and_copy_takes_the_correction() {
        let answers = [("msg_draft", "Ports are eighty"), ("msg_fixed", "[80]")];
        let mut app = stream_app();
        app.transcript
            .latest(
                "ses_a",
                "epoch_a",
                snapshot("epoch_a", 1, None, &["msg_question"]),
            )
            .unwrap();
        let events = answers
            .iter()
            .enumerate()
            .flat_map(|(index, (id, text))| {
                [
                    ("session.step.started", json!({})),
                    ("session.text.started", json!({"ordinal":0})),
                    ("session.text.ended", json!({"ordinal":0,"text":text})),
                    ("session.step.ended", json!({"finish":"stop"})),
                ]
                .into_iter()
                .enumerate()
                .map(move |(offset, (kind, mut data))| {
                    let seq = 2 + index * 4 + offset;
                    data["sessionID"] = json!("ses_a");
                    data["assistantMessageID"] = json!(id);
                    json!({"type":kind,"sourceEpoch":"epoch_a","created":seq,"data":data,
                        "durable":{"aggregateID":"ses_a","seq":seq}})
                })
            })
            .collect::<Vec<_>>();
        let shown_once = |app: &mut crate::session::App| {
            let painted = stream_screen(app);
            for (_, text) in answers {
                assert_eq!(painted.matches(text).count(), 1, "{text}\n{painted}");
            }
        };
        for event in &events {
            app.transcript.event("ses_a", "epoch_a", event);
        }
        shown_once(&mut app);
        let mut page = snapshot("epoch_a", 9, None, &["msg_question"]);
        page["messages"]
            .as_array_mut()
            .unwrap()
            .extend(answers.iter().map(|(id, text)| {
                json!({"id":id,"type":"assistant","finish":"stop",
                    "content":[{"type":"text","text":text}],"time":{"created":2,"completed":9}})
            }));
        app.transcript.latest("ses_a", "epoch_a", page).unwrap();
        for event in &events {
            assert_eq!(
                app.transcript.event("ses_a", "epoch_a", event),
                Event::Ignored
            );
        }
        shown_once(&mut app);
        let crate::browse::Next::Clip(clip) =
            crate::browse::run(&mut app, crate::palette::Command::CopyLast)
        else {
            panic!("expected the last answer");
        };
        assert_eq!(clip.text, "[80]");
    }

    #[test]
    fn reload_keeps_events_received_after_its_cursor_without_duplicates() {
        let mut app = stream_app();
        app.transcript
            .latest(
                "ses_a",
                "epoch_a",
                stream_page(10, json!([{"type":"text","text":"Before"}]), false),
            )
            .unwrap();
        let reload = json!({"type":"session.model.selected","sourceEpoch":"epoch_a","created":11,
            "durable":{"aggregateID":"ses_a","seq":11},"data":{"sessionID":"ses_a"}});
        assert_eq!(
            app.transcript.event("ses_a", "epoch_a", &reload),
            Event::Resnapshot
        );
        let in_flight = stream_page(11, json!([{"type":"text","text":"Before"}]), false);
        stream_event(
            &mut app,
            "session.text.delta",
            None,
            json!({"ordinal":0,"delta":" during reload"}),
        );
        let ended = json!({"type":"session.text.ended","sourceEpoch":"epoch_a","created":12,
            "durable":{"aggregateID":"ses_a","seq":12},
            "data":{"sessionID":"ses_a","assistantMessageID":"msg_reply","ordinal":0,"text":"Before during reload"}});
        assert_eq!(
            app.transcript.event("ses_a", "epoch_a", &ended),
            Event::Applied
        );
        assert!(
            app.transcript
                .latest("ses_a", "epoch_a", in_flight)
                .is_err()
        );
        assert_eq!(app.transcript.through, Some(12));
        assert_eq!(
            stream_screen(&mut app)
                .matches("Before during reload")
                .count(),
            1
        );
        app.transcript
            .latest(
                "ses_a",
                "epoch_a",
                stream_page(
                    12,
                    json!([{"type":"text","text":"Before during reload"}]),
                    false,
                ),
            )
            .unwrap();
        assert_eq!(
            app.transcript.event("ses_a", "epoch_a", &ended),
            Event::Ignored
        );
        assert_eq!(app.transcript.through, Some(12));
        assert_eq!(
            stream_screen(&mut app)
                .matches("Before during reload")
                .count(),
            1
        );
    }

    #[test]
    fn early_deltas_join_their_started_part_and_discarded_output_stays_removed() {
        let mut app = stream_app();
        app.transcript
            .latest(
                "ses_a",
                "epoch_a",
                stream_page(10, json!([{"type":"text","text":"Previous block"}]), false),
            )
            .unwrap();
        stream_event(
            &mut app,
            "session.text.delta",
            None,
            json!({"ordinal":1,"delta":"Second block in flight"}),
        );
        let painted = stream_screen(&mut app);
        assert!(!painted.contains("Previous blockSecond"));
        stream_event(
            &mut app,
            "session.text.started",
            Some(11),
            json!({"ordinal":1}),
        );
        assert!(stream_screen(&mut app).contains("Second block in flight"));
        stream_event(&mut app, "session.step.failed", Some(12), json!({}));
        stream_event(
            &mut app,
            "session.execution.interrupted",
            Some(13),
            json!({}),
        );
        app.transcript
            .latest(
                "ses_a",
                "epoch_a",
                stream_page(13, json!([{"type":"text","text":"Previous block"}]), true),
            )
            .unwrap();
        let painted = stream_screen(&mut app);
        assert!(!painted.contains("Second block in flight"));
        assert!(painted.contains("Previous block"));
        app.transcript
            .latest(
                "ses_a",
                "epoch_a",
                snapshot("epoch_a", 14, None, &["msg_question"]),
            )
            .unwrap();
        assert!(!stream_screen(&mut app).contains("Previous block"));
    }

    fn dots_write(epoch: &str, seq: u64, id: &str) -> Value {
        json!({"id":id,"type":"session.synthetic","sourceEpoch":epoch,"created":20,
            "durable":{"aggregateID":"ses_a","seq":seq,"version":1},
            "data":{"sessionID":"ses_a","text":"Wrote 3 bytes to changed.rs",
                "description":"Wrote 3 bytes to changed.rs",
                "metadata":{"dots":{"operation":"write","path":"changed.rs","bytes":3}}}})
    }

    #[test]
    fn dots_write_notice_renders_without_snapshot_in_transcript_order() {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_a".into()),
        );
        let mut page = snapshot("epoch_a", 10, None, &["msg_previous", "msg_compacting"]);
        page["messages"][0]["time"] = json!({"created":25});
        page["messages"][1] = json!({"id":"msg_compacting","type":"compaction","status":"running"});
        app.transcript.latest("ses_a", "epoch_a", page).unwrap();
        assert_eq!(
            app.transcript
                .event("ses_a", "epoch_a", &dots_write("epoch_a", 12, "evt_write")),
            Event::Applied
        );
        assert_eq!(
            app.transcript
                .messages
                .iter()
                .filter_map(|row| field(row, "id"))
                .collect::<Vec<_>>(),
            ["msg_previous", "msg_write"]
        );
        assert_eq!(
            app.transcript.find("msg_write"),
            Some(&json!({"id":"msg_write","type":"synthetic",
            "text":"Wrote 3 bytes to changed.rs","description":"Wrote 3 bytes to changed.rs","time":{"created":20},
            "metadata":{"dots":{"operation":"write","path":"changed.rs","bytes":3}}}))
        );
        let frame = crate::view::frame(&app, (110, 40));
        assert!(frame.lines.iter().any(|line| {
            line.text.contains("Wrote 3 bytes to changed.rs")
                || line
                    .spans
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<String>()
                    .contains("Wrote 3 bytes to changed.rs")
        }));
    }

    #[test]
    fn live_shell_started_and_ended_render_without_snapshot() {
        // Captured from an isolated ycoding-runtime serve --stdio session via
        // `ycoding-tui api session.snapshot` and `ycoding-tui api session.log`.
        let session = "ses_d301517b2ffeHrRHbuCFftK2xa";
        let epoch = "9b3cda84-1809-431a-828c-26024bb338bc";
        let before: Value = json!({
            "sourceEpoch": epoch,
            "session": {
                "id": session,
                "projectID": "global",
                "cost": 0,
                "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}},
                "time": {"created": 1798784608463_i64, "updated": 1798784608463_i64},
                "title": "Shell capture",
                "location": {
                    "directory": "/private/tmp/ycoding-shell-capture/project"
                },
                "subpath": "private/tmp/ycoding-shell-capture/project",
                "scope": "bound"
            },
            "messages": [],
            "watermark": {"type": "log.synced", "aggregateID": session, "seq": 0},
            "oversized": [],
            "matches": [],
            "outline": []
        });
        let started_ok = json!({
            "id": "evt_87f267c687b32ce529c868dcb3037007",
            "created": 1798784608623_i64,
            "sourceEpoch": epoch,
            "type": "session.shell.started",
            "durable": {"aggregateID": session, "seq": 1, "version": 1},
            "data": {
                "sessionID": session,
                "shell": {
                    "id": "sh_2cfeae95b001pW5ew0mJAVAwE3",
                    "status": "running",
                    "command": "echo MARKER-LIVE",
                    "cwd": "/private/tmp/ycoding-shell-capture/project",
                    "shell": "/bin/sh",
                    "file": "/tmp/ycoding-shell-capture/data/ycoding/shell/global/sh_2cfeae95b001pW5ew0mJAVAwE3.out",
                    "pid": 38560,
                    "metadata": {"sessionID": session},
                    "time": {"started": 1798784608622_i64}
                }
            }
        });
        let ended_ok = json!({
            "id": "evt_46bcef00010bff84bfc399d3ed9937b4",
            "created": 1798784608645_i64,
            "sourceEpoch": epoch,
            "type": "session.shell.ended",
            "durable": {"aggregateID": session, "seq": 2, "version": 1},
            "data": {
                "sessionID": session,
                "shell": {
                    "id": "sh_2cfeae95b001pW5ew0mJAVAwE3",
                    "status": "exited",
                    "command": "echo MARKER-LIVE",
                    "cwd": "/private/tmp/ycoding-shell-capture/project",
                    "shell": "/bin/sh",
                    "file": "/tmp/ycoding-shell-capture/data/ycoding/shell/global/sh_2cfeae95b001pW5ew0mJAVAwE3.out",
                    "pid": 38560,
                    "exit": 0,
                    "metadata": {"sessionID": session},
                    "time": {"started": 1798784608622_i64, "completed": 1798784608623_i64}
                },
                "output": {
                    "output": "MARKER-LIVE\n",
                    "cursor": 12,
                    "size": 12,
                    "truncated": false
                }
            }
        });
        let started_fail = json!({
            "id": "evt_cb1fea524120b786509f03c9e238c52f",
            "created": 1798784608753_i64,
            "sourceEpoch": epoch,
            "type": "session.shell.started",
            "durable": {"aggregateID": session, "seq": 5, "version": 1},
            "data": {
                "sessionID": session,
                "shell": {
                    "id": "sh_2cfeae9dc001dfTn1mmgUE6Kfr",
                    "status": "running",
                    "command": "echo MARKER-FAIL && exit 7",
                    "cwd": "/private/tmp/ycoding-shell-capture/project",
                    "shell": "/bin/sh",
                    "file": "/tmp/ycoding-shell-capture/data/ycoding/shell/global/sh_2cfeae9dc001dfTn1mmgUE6Kfr.out",
                    "pid": 38563,
                    "metadata": {"sessionID": session},
                    "time": {"started": 1798784608753_i64}
                }
            }
        });
        let ended_fail = json!({
            "id": "evt_52165bd341ce79f0796ad3c8b23edf9d",
            "created": 1798784608762_i64,
            "sourceEpoch": epoch,
            "type": "session.shell.ended",
            "durable": {"aggregateID": session, "seq": 6, "version": 1},
            "data": {
                "sessionID": session,
                "shell": {
                    "id": "sh_2cfeae9dc001dfTn1mmgUE6Kfr",
                    "status": "exited",
                    "command": "echo MARKER-FAIL && exit 7",
                    "cwd": "/private/tmp/ycoding-shell-capture/project",
                    "shell": "/bin/sh",
                    "file": "/tmp/ycoding-shell-capture/data/ycoding/shell/global/sh_2cfeae9dc001dfTn1mmgUE6Kfr.out",
                    "pid": 38563,
                    "exit": 7,
                    "metadata": {"sessionID": session},
                    "time": {"started": 1798784608753_i64, "completed": 1798784608754_i64}
                },
                "output": {
                    "output": "MARKER-FAIL\n",
                    "cursor": 12,
                    "size": 12,
                    "truncated": false
                }
            }
        });
        let expected_after_messages = json!([
            {
                "id": "msg_87f267c687b32ce529c868dcb3037007",
                "time": {"created": 1798784608623_i64, "completed": 1798784608645_i64},
                "type": "shell",
                "shellID": "sh_2cfeae95b001pW5ew0mJAVAwE3",
                "command": "echo MARKER-LIVE",
                "status": "exited",
                "exit": 0,
                "output": {
                    "output": "MARKER-LIVE\n",
                    "cursor": 12,
                    "size": 12,
                    "truncated": false
                }
            },
            {
                "id": "msg_cb1fea524120b786509f03c9e238c52f",
                "time": {"created": 1798784608753_i64, "completed": 1798784608762_i64},
                "type": "shell",
                "shellID": "sh_2cfeae9dc001dfTn1mmgUE6Kfr",
                "command": "echo MARKER-FAIL && exit 7",
                "status": "exited",
                "exit": 7,
                "output": {
                    "output": "MARKER-FAIL\n",
                    "cursor": 12,
                    "size": 12,
                    "truncated": false
                }
            }
        ]);

        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/private/tmp/ycoding-shell-capture/project".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact(session.into()),
        );
        app.transcript.latest(session, epoch, before).unwrap();

        let mut wrong_epoch = started_ok.clone();
        wrong_epoch["sourceEpoch"] = json!("wrong-epoch");
        assert_eq!(
            app.transcript.event(session, epoch, &wrong_epoch),
            Event::WrongEpoch
        );
        assert_eq!(
            app.transcript.event(session, epoch, &started_ok),
            Event::Applied
        );
        assert_eq!(
            app.transcript.event(session, epoch, &started_ok),
            Event::Ignored
        );
        assert_eq!(app.transcript.messages.len(), 1);
        assert_eq!(
            app.transcript.event(session, epoch, &ended_ok),
            Event::Applied
        );
        assert_eq!(
            app.transcript.event(session, epoch, &started_fail),
            Event::Applied
        );
        assert_eq!(
            app.transcript.event(session, epoch, &ended_fail),
            Event::Applied
        );
        assert_eq!(
            Value::Array(app.transcript.messages.clone()),
            expected_after_messages
        );
        let mut duplicate_shell = started_ok.clone();
        duplicate_shell["id"] = json!("evt_87f267c687b32ce529c868dcb3037008");
        duplicate_shell["durable"]["seq"] = json!(7);
        assert_eq!(
            app.transcript.event(session, epoch, &duplicate_shell),
            Event::Ignored
        );
        assert_eq!(app.transcript.messages.len(), 2);

        let frame = crate::view::frame(&app, (110, 40));
        let text = frame
            .lines
            .iter()
            .map(|line| {
                if line.spans.is_empty() {
                    line.text.clone()
                } else {
                    line.spans
                        .iter()
                        .map(|(_, text)| text.as_str())
                        .collect::<String>()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("$ echo MARKER-LIVE"),
            "missing ok command row:\n{text}"
        );
        assert!(
            text.contains("MARKER-LIVE"),
            "missing ok output row:\n{text}"
        );
        assert!(
            text.contains("$ echo MARKER-FAIL && exit 7"),
            "missing fail command row:\n{text}"
        );
        assert!(
            text.contains("MARKER-FAIL"),
            "missing fail output row:\n{text}"
        );
        assert!(text.contains("exit 7"), "missing exit 7 badge:\n{text}");

        let mut orphan_end = ended_ok.clone();
        orphan_end["id"] = json!("evt_46bcef00010bff84bfc399d3ed9937b5");
        orphan_end["durable"]["seq"] = json!(9);
        orphan_end["data"]["shell"]["id"] = json!("sh_unseen");
        assert_eq!(
            app.transcript.event(session, epoch, &orphan_end),
            Event::Resnapshot
        );
        let mut bad_end = ended_ok;
        bad_end["id"] = json!("evt_46bcef00010bff84bfc399d3ed9937b6");
        bad_end["durable"]["seq"] = json!(10);
        bad_end["data"]["output"] = Value::Null;
        assert_eq!(
            app.transcript.event(session, epoch, &bad_end),
            Event::Resnapshot
        );
    }

    #[test]
    fn dots_write_notice_fences_replay_and_reconciles_canonical_snapshots() {
        let mut view = Transcript::default();
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 10, None, &["msg_previous"]),
        )
        .unwrap();
        let write = dots_write("epoch_a", 12, "evt_write");
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &dots_write("epoch_b", 15, "evt_foreign")
            ),
            Event::WrongEpoch
        );
        let mut other = dots_write("epoch_a", 15, "evt_foreign");
        other["durable"]["aggregateID"] = json!("ses_b");
        other["data"]["sessionID"] = json!("ses_b");
        assert_eq!(view.event("ses_a", "epoch_a", &other), Event::Ignored);
        assert_eq!(view.event("ses_a", "epoch_a", &write), Event::Applied);
        assert_eq!(view.event("ses_a", "epoch_a", &write), Event::Ignored);
        let patch = json!({"id":"evt_patch","type":"session.file-change.recorded","sourceEpoch":"epoch_a","created":21,
            "durable":{"aggregateID":"ses_a","seq":13,"version":1},"data":{"sessionID":"ses_a",
                "change":{"path":"changed.rs","patch":"@@ -1 +1 @@\n-old\n+new\n","additions":1,"deletions":1}}});
        assert_eq!(view.event("ses_a", "epoch_a", &patch), Event::Ignored);
        assert!(
            view.latest(
                "ses_a",
                "epoch_a",
                snapshot("epoch_a", 12, None, &["msg_previous"])
            )
            .is_err()
        );
        assert_eq!(view.messages.len(), 2);
        let mut page = snapshot("epoch_a", 13, None, &["msg_previous", "msg_write"]);
        page["messages"][1] = json!({"id":"msg_write","type":"synthetic","text":"Canonical text","description":"Canonical notice","time":{"created":20}});
        view.latest("ses_a", "epoch_a", page).unwrap();
        assert_eq!(view.event("ses_a", "epoch_a", &write), Event::Ignored);
        assert_eq!(
            view.find("msg_write").unwrap()["description"],
            "Canonical notice"
        );
        assert_eq!(view.messages.len(), 2);
        view.latest(
            "ses_a",
            "epoch_b",
            snapshot("epoch_b", 3, None, &["msg_new_epoch"]),
        )
        .unwrap();
        assert_eq!(view.event("ses_a", "epoch_b", &write), Event::WrongEpoch);
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_b",
                &dots_write("epoch_b", 4, "evt_new_write")
            ),
            Event::Applied
        );
        assert!(view.find("msg_write").is_none());
        assert_eq!(view.messages.len(), 2);
    }

    #[test]
    fn unsupported_synthetic_notices_still_request_a_snapshot() {
        let mut view = Transcript::default();
        view.latest("ses_a", "epoch_a", snapshot("epoch_a", 10, None, &[]))
            .unwrap();
        let mut read = dots_write("epoch_a", 11, "evt_read");
        read["data"]["metadata"]["dots"]["operation"] = json!("read");
        let mut checkpoint = dots_write("epoch_a", 12, "evt_checkpoint");
        checkpoint["data"]["metadata"]["compactionCheckpoint"] = json!({});
        let mut no_id = dots_write("epoch_a", 13, "not_an_event_id");
        no_id["data"]["description"] = Value::Null;
        for event in [read, checkpoint, no_id] {
            assert_eq!(view.event("ses_a", "epoch_a", &event), Event::Resnapshot);
        }
        assert!(view.messages.is_empty());
    }

    #[test]
    fn unchanged_head_preserves_the_paged_transcript_and_advances_the_watermark() {
        let mut view = Transcript::default();
        let origin = url::Url::parse("https://example.test").unwrap();
        assert_eq!(view.known_head(&origin, "ses_a", "epoch_a"), "");
        let mut first = snapshot("epoch_a", 10, Some("older"), &["msg_new"]);
        first["headToken"] = json!("opaque-token");
        view.latest("ses_a", "epoch_a", first).unwrap();
        assert!(
            view.older(
                "ses_a",
                "epoch_a",
                "older",
                snapshot("epoch_a", 10, Some("earliest"), &["msg_old"])
            )
            .unwrap()
        );
        assert_eq!(view.known_head(&origin, "ses_a", "epoch_a"), "opaque-token");

        let mut matched = snapshot("epoch_a", 13, None, &[]);
        matched["session"]["title"] = json!("Renamed");
        matched["headToken"] = json!("opaque-token");
        matched["headUnchanged"] = json!(true);
        let rows = view.messages.as_ptr();
        view.latest("ses_a", "epoch_a", matched.clone()).unwrap();
        assert_eq!(view.info["title"], "Renamed");
        assert_eq!(view.before.as_deref(), Some("earliest"));
        assert_eq!(view.messages.as_ptr(), rows);
        assert_eq!(
            view.messages
                .iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["msg_old", "msg_new"]
        );
        let event = |seq| json!({"type":"session.revert.committed","sourceEpoch":"epoch_a","durable":{"aggregateID":"ses_a","seq":seq},"data":{"sessionID":"ses_a"}});
        assert_eq!(view.event("ses_a", "epoch_a", &event(13)), Event::Ignored);
        assert_eq!(
            view.event("ses_a", "epoch_a", &event(14)),
            Event::Resnapshot
        );
        assert_eq!(view.known_head(&origin, "ses_a", "epoch_a"), "");
        matched["watermark"]["seq"] = json!(15);
        assert!(view.latest("ses_a", "epoch_a", matched.clone()).is_err());

        assert_eq!(view.known_head(&origin, "ses_a", "epoch_b"), "");
        matched["sourceEpoch"] = json!("epoch_b");
        assert!(view.latest("ses_a", "epoch_b", matched).is_err());
        view.latest(
            "ses_a",
            "epoch_b",
            snapshot("epoch_b", 1, None, &["msg_other"]),
        )
        .unwrap();
        assert!(view.before.is_none());
        assert!(view.find("msg_other").is_some());
        assert!(view.find("msg_new").is_none());
    }

    #[test]
    fn snapshot_fences_sequences_and_accepts_sparse_new_events() {
        let mut view = Transcript::default();
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 10, None, &["msg_1"]),
        )
        .unwrap();
        let event = |epoch, session, seq| json!({"type":"session.execution.started","sourceEpoch":epoch,"durable":{"aggregateID":session,"seq":seq},"data":{"sessionID":session}});
        assert_eq!(
            view.event("ses_a", "epoch_a", &event("epoch_a", "ses_a", 10)),
            Event::Ignored
        );
        assert_eq!(
            view.event("ses_a", "epoch_a", &event("epoch_b", "ses_a", 12)),
            Event::WrongEpoch
        );
        assert_eq!(
            view.event("ses_a", "epoch_a", &event("epoch_a", "ses_b", 12)),
            Event::Ignored
        );
        assert_eq!(
            view.event("ses_a", "epoch_a", &event("epoch_a", "ses_a", 25)),
            Event::Applied
        );
        assert!(view.running);
        assert!(
            view.latest("ses_a", "epoch_a", snapshot("epoch_a", 24, None, &[]))
                .is_err()
        );
        assert!(view.find("msg_1").is_some());
    }

    #[test]
    fn older_page_preserves_anchor_and_survives_newest_refresh() {
        let mut view = Transcript::default();
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 12, Some("p1"), &["msg_2", "msg_3"]),
        )
        .unwrap();
        view.anchor = Some(Anchor {
            id: "msg_2".into(),
            line: 1,
        });
        assert!(
            view.older(
                "ses_a",
                "epoch_a",
                "p1",
                snapshot("epoch_a", 12, Some("p2"), &["msg_1", "msg_2"])
            )
            .unwrap()
        );
        assert!(
            !view
                .older(
                    "ses_a",
                    "epoch_a",
                    "p1",
                    snapshot("epoch_a", 12, Some("p2"), &["msg_0"])
                )
                .unwrap()
        );
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 15, Some("newest"), &["msg_2", "msg_3", "msg_4"]),
        )
        .unwrap();
        assert_eq!(
            view.anchor,
            Some(Anchor {
                id: "msg_2".into(),
                line: 1
            })
        );
        assert_eq!(
            view.messages
                .iter()
                .filter_map(|message| field(message, "id"))
                .collect::<Vec<_>>(),
            ["msg_1", "msg_2", "msg_3", "msg_4"]
        );
        assert_eq!(view.before.as_deref(), Some("p2"));
    }

    #[test]
    fn refresh_preserves_contiguous_resident_prefix_and_resets_on_gap() {
        let mut view = Transcript::default();
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 1, Some("c1"), &["msg_2", "msg_3", "msg_4"]),
        )
        .unwrap();
        view.older(
            "ses_a",
            "epoch_a",
            "c1",
            snapshot("epoch_a", 1, None, &["msg_1"]),
        )
        .unwrap();
        let mut next = snapshot("epoch_a", 2, Some("c2"), &["msg_4", "msg_5"]);
        next["messages"][0]["text"] = json!("updated");
        view.latest("ses_a", "epoch_a", next).unwrap();
        assert_eq!(
            view.messages
                .iter()
                .filter_map(|m| field(m, "id"))
                .collect::<Vec<_>>(),
            ["msg_1", "msg_2", "msg_3", "msg_4", "msg_5"]
        );
        assert_eq!(view.find("msg_4").unwrap()["text"], "updated");
        assert_eq!(view.before, None);
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 3, Some("c3"), &["msg_5", "msg_7"]),
        )
        .unwrap();
        assert!(view.find("msg_3").is_some());
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 4, Some("c4"), &["msg_9"]),
        )
        .unwrap();
        assert_eq!(view.messages.len(), 1);
        assert_eq!(view.before.as_deref(), Some("c4"));
        assert!(!view.loaded_older());
    }

    #[test]
    fn refresh_without_paging_replaces_the_head_instead_of_growing_history() {
        let mut view = Transcript::default();
        for n in 0..30 {
            let ids = [format!("msg_{n}"), format!("msg_{}", n + 1)];
            view.latest(
                "ses_a",
                "epoch_a",
                snapshot("epoch_a", n, Some("cursor"), &[&ids[0], &ids[1]]),
            )
            .unwrap();
            assert_eq!(view.messages.len(), 2);
            assert!(!view.loaded_older());
        }
    }

    #[test]
    fn refresh_resets_resident_history_on_invalidated_overlap_and_checkpoint() {
        let mut view = Transcript::default();
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 1, Some("c1"), &["msg_1", "msg_2", "msg_3"]),
        )
        .unwrap();
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 2, Some("c2"), &["msg_2", "msg_4"]),
        )
        .unwrap();
        assert!(view.find("msg_1").is_none());
        assert_eq!(view.before.as_deref(), Some("c2"));
        let mut page = snapshot("epoch_a", 3, Some("c3"), &["msg_4", "msg_5"]);
        page["messages"][0] =
            json!({"id":"msg_4","type":"synthetic","metadata":{"compactionCheckpoint":{}}});
        view.latest("ses_a", "epoch_a", page).unwrap();
        assert!(view.find("msg_2").is_none());
        assert!(view.find("msg_4").is_none());
        assert_eq!(view.before.as_deref(), Some("c3"));
    }

    #[test]
    fn promotion_keeps_pending_text_visible_and_consumption_reconciles_it_once() {
        let mut view = Transcript::default();
        view.latest("ses_a", "epoch_a", snapshot("epoch_a", 10, None, &[]))
            .unwrap();
        let event = |tag, seq, data| json!({"type":tag,"created":seq,"sourceEpoch":"epoch_a","durable":{"aggregateID":"ses_a","seq":seq},"data":data});
        view.event("ses_a","epoch_a",&event("session.input.admitted",11,json!({"inputID":"msg_exact","input":{"type":"user","delivery":"queue","data":{"text":"queued text"}}})));
        assert_eq!(view.pending("msg_exact").unwrap()["delivery"], "queue");
        let promoted = event("session.input.promoted", 13, json!({"inputID":"msg_exact"}));
        assert_eq!(view.event("ses_a", "epoch_a", &promoted), Event::Applied);
        assert_eq!(view.find("msg_exact").unwrap()["text"], "queued text");
        assert!(view.pending("msg_exact").is_none());
        assert_eq!(view.event("ses_a", "epoch_a", &promoted), Event::Ignored);
        let consumed = event(
            "session.input.consumed",
            15,
            json!({"inputIDs":["msg_exact"]}),
        );
        assert_eq!(view.event("ses_a", "epoch_a", &consumed), Event::Applied);
        assert_eq!(view.find("msg_exact").unwrap()["time"]["consumed"], 15);
        assert_eq!(view.messages.len(), 1);
    }

    #[test]
    fn latest_refresh_keeps_paged_and_unprojected_promoted_ids_only() {
        let mut view = Transcript::default();
        let sync = |view: &mut Transcript, seq, ids: &[&str]| {
            view.latest(
                "ses_a",
                "epoch_a",
                snapshot("epoch_a", seq, Some("latest"), ids),
            )
            .unwrap();
        };
        let input = |view: &mut Transcript, kind: &str, seq, id: &str| {
            view.event("ses_a", "epoch_a", &json!({"type":kind,"created":seq,"sourceEpoch":"epoch_a","durable":{"aggregateID":"ses_a","seq":seq},"data":{"inputID":id,"input":{"type":"user","delivery":"steer","data":{"text":"admitted text"}}}}));
        };
        sync(&mut view, 10, &["msg_aged_out", "msg_latest"]);
        assert!(
            view.older(
                "ses_a",
                "epoch_a",
                "latest",
                snapshot("epoch_a", 10, None, &["msg_paged"])
            )
            .unwrap()
        );
        input(&mut view, "session.input.admitted", 11, "msg_promoted");
        input(&mut view, "session.input.promoted", 12, "msg_promoted");
        input(&mut view, "session.input.admitted", 13, "msg_deleted");
        input(&mut view, "session.input.promoted", 14, "msg_deleted");
        sync(&mut view, 14, &["msg_latest", "msg_new"]);
        assert!(view.find("msg_paged").is_some());
        assert!(view.before.is_none());
        assert!(
            view.find("msg_aged_out").is_some(),
            "a contiguous resident prefix stays as older history"
        );
        assert_eq!(view.find("msg_promoted").unwrap()["text"], "admitted text");
        assert!(view.pending("msg_promoted").is_none());
        assert!(view.find("msg_deleted").is_some());
        input(&mut view, "session.input.deleted", 15, "msg_deleted");
        sync(&mut view, 15, &["msg_new", "msg_promoted", "msg_after"]);
        assert_eq!(view.find("msg_promoted").unwrap()["text"], "msg_promoted");
        assert_eq!(
            view.messages
                .iter()
                .filter(|row| row["id"] == "msg_promoted")
                .count(),
            1
        );
        assert!(view.find("msg_deleted").is_none());
        sync(&mut view, 16, &["msg_after"]);
        assert_eq!(
            view.messages
                .iter()
                .filter_map(|message| field(message, "id"))
                .collect::<Vec<_>>(),
            [
                "msg_paged",
                "msg_aged_out",
                "msg_latest",
                "msg_new",
                "msg_promoted",
                "msg_after"
            ],
            "a contiguous refresh keeps the resident prefix once and drops the deleted input"
        );
    }

    #[test]
    fn validated_refresh_replaces_old_rows_and_retains_unprojected_promotions() {
        let mut view = Transcript::default();
        let sync = |view: &mut Transcript, seq, ids: &[&str]| {
            view.latest(
                "ses_a",
                "epoch_a",
                snapshot("epoch_a", seq, Some("latest"), ids),
            )
            .unwrap();
        };
        let input = |view: &mut Transcript, kind: &str, seq, id: &str| {
            view.event("ses_a", "epoch_a", &json!({"type":kind,"created":seq,"sourceEpoch":"epoch_a","durable":{"aggregateID":"ses_a","seq":seq},"data":{"inputID":id,"input":{"type":"user","delivery":"steer","data":{"text":"admitted text"}}}}));
        };
        sync(&mut view, 10, &["msg_aged_out", "msg_latest"]);
        assert!(
            view.older(
                "ses_a",
                "epoch_a",
                "latest",
                snapshot("epoch_a", 10, None, &["msg_paged"])
            )
            .unwrap()
        );
        input(&mut view, "session.input.admitted", 11, "msg_promoted");
        input(&mut view, "session.input.promoted", 12, "msg_promoted");
        input(&mut view, "session.input.admitted", 13, "msg_deleted");
        input(&mut view, "session.input.promoted", 14, "msg_deleted");
        let recover = |view: &mut Transcript, seq, head: &[&str]| {
            let mut ids = vec!["msg_paged"];
            ids.extend_from_slice(head);
            view.latest_covered(
                "ses_a",
                "epoch_a",
                snapshot("epoch_a", seq, None, &ids),
                Some(1),
            )
            .unwrap();
        };
        recover(&mut view, 14, &["msg_latest", "msg_new"]);
        assert!(view.find("msg_paged").is_some());
        assert!(view.before.is_none());
        assert!(view.find("msg_aged_out").is_none());
        assert_eq!(view.find("msg_promoted").unwrap()["text"], "admitted text");
        assert!(view.pending("msg_promoted").is_none());
        assert!(view.find("msg_deleted").is_some());
        input(&mut view, "session.input.deleted", 15, "msg_deleted");
        recover(&mut view, 15, &["msg_new", "msg_promoted", "msg_after"]);
        assert_eq!(view.find("msg_promoted").unwrap()["text"], "msg_promoted");
        assert_eq!(
            view.messages
                .iter()
                .filter(|row| row["id"] == "msg_promoted")
                .count(),
            1
        );
        assert!(view.find("msg_deleted").is_none());
        recover(&mut view, 16, &["msg_after"]);
        assert!(view.find("msg_promoted").is_none());
        assert!(view.find("msg_paged").is_some());
    }

    #[test]
    fn compactions_leave_the_chat_and_its_paging_alone_and_stay_in_place_for_context() {
        let compaction = |id: &str, status: &str| json!({"id":id,"type":"compaction","jobID":id,"status":status,"boundary":{"messageID":"msg_1"}});
        let ids = |rows: Vec<&Value>| {
            rows.iter()
                .map(|row| field(row, "id").unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let mut view = Transcript::default();
        let mut page = snapshot(
            "epoch_a",
            20,
            Some("p1"),
            &["cmp_1", "msg_3", "cmp_2", "msg_4"],
        );
        page["messages"][0] = compaction("cmp_1", "completed");
        page["messages"][2] = compaction("cmp_2", "running");
        view.latest("ses_a", "epoch_a", page.clone()).unwrap();
        assert_eq!(ids(view.messages.iter().collect()), ["msg_3", "msg_4"]);
        assert_eq!(ids(view.recorded()), ["cmp_1", "msg_3", "cmp_2", "msg_4"]);
        assert_eq!(view.before.as_deref(), Some("p1"));
        assert!(
            view.older(
                "ses_a",
                "epoch_a",
                "p1",
                snapshot("epoch_a", 20, Some("p0"), &["msg_1", "msg_2"])
            )
            .unwrap()
        );
        page["watermark"]["seq"] = json!(21);
        page["messages"][2] = compaction("cmp_2", "completed");
        view.latest("ses_a", "epoch_a", page).unwrap();
        assert_eq!(
            ids(view.messages.iter().collect()),
            ["msg_1", "msg_2", "msg_3", "msg_4"]
        );
        assert_eq!(
            ids(view.recorded()),
            ["msg_1", "msg_2", "cmp_1", "msg_3", "cmp_2", "msg_4"]
        );
        assert_eq!(view.recorded()[4]["status"], "completed");
        assert_eq!(view.before.as_deref(), Some("p0"));
    }

    #[test]
    fn reset_execution_observation_preserves_running_until_sampled_or_settled() {
        let mut view = Transcript::default();
        view.latest(
            "ses_a",
            "epoch_a",
            snapshot("epoch_a", 10, None, &["msg_1"]),
        )
        .unwrap();
        let started = json!({"type":"session.execution.started","sourceEpoch":"epoch_a","durable":{"aggregateID":"ses_a","seq":11},"data":{"sessionID":"ses_a"}});
        assert_eq!(view.event("ses_a", "epoch_a", &started), Event::Applied);
        assert!(view.running);

        view.reset_execution_observation();
        assert!(view.running);

        view.sample_execution(true);
        assert!(view.running);

        view.sample_execution(false);
        assert!(!view.running);
    }

    #[test]
    fn a_wait_for_disk_space_is_shown_once_while_it_lasts() {
        let mut view = Transcript::default();
        view.latest("ses_a", "epoch_a", stream_page(10, json!([]), false))
            .unwrap();
        let status = |status: Value| {
            json!({"type":"session.status","sourceEpoch":"epoch_a","created":10,
                "data":{"sessionID":"ses_a","status":status}})
        };
        let waiting = "Waiting: less than 256 MB free on this disk.";
        for next in 1..3 {
            view.event(
                "ses_a",
                "epoch_a",
                &status(json!({"type":"retry","attempt":0,"message":waiting,"next":next})),
            );
        }
        let shown = serde_json::to_string(&view.messages).unwrap();
        assert_eq!(shown.matches(waiting).count(), 1, "{shown}");

        view.event("ses_a", "epoch_a", &status(json!({"type":"busy"})));
        let shown = serde_json::to_string(&view.messages).unwrap();
        assert!(!shown.contains(waiting), "{shown}");
    }

    #[test]
    fn late_deltas_after_empty_text_reasoning_tool_and_step_settlement_are_ignored() {
        let mut view = Transcript::default();
        view.latest("ses_a", "epoch_a", stream_page(10, json!([]), false))
            .unwrap();

        let make = |kind: &str, seq: Option<u64>, mut data: Value| {
            data["sessionID"] = json!("ses_a");
            data["assistantMessageID"] = json!("msg_reply");
            let mut event = json!({"type":kind,"sourceEpoch":"epoch_a","created":seq.unwrap_or(10),"data":data});
            if let Some(seq) = seq {
                event["durable"] = json!({"aggregateID":"ses_a","seq":seq});
            }
            event
        };

        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make("session.text.started", Some(11), json!({"ordinal":0}))
            ),
            Event::Applied
        );
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.text.ended",
                    Some(12),
                    json!({"ordinal":0,"text":""})
                )
            ),
            Event::Applied
        );
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.text.delta",
                    None,
                    json!({"ordinal":0,"delta":"late after empty"})
                )
            ),
            Event::Ignored
        );
        assert_eq!(view.find("msg_reply").unwrap()["content"][0]["text"], "");

        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make("session.reasoning.started", Some(13), json!({"ordinal":0}))
            ),
            Event::Applied
        );
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.reasoning.ended",
                    Some(14),
                    json!({"ordinal":0,"text":""})
                )
            ),
            Event::Applied
        );
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.reasoning.delta",
                    None,
                    json!({"ordinal":0,"delta":"late thought"})
                )
            ),
            Event::Ignored
        );
        assert_eq!(view.find("msg_reply").unwrap()["content"][1]["text"], "");

        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.tool.input.started",
                    Some(15),
                    json!({"callID":"call_1","name":"shell"})
                )
            ),
            Event::Applied
        );
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.tool.input.delta",
                    None,
                    json!({"callID":"call_1","delta":"{\"cmd\":"})
                )
            ),
            Event::Applied
        );
        assert_eq!(
            view.find("msg_reply").unwrap()["content"][2]["state"]["rawInput"],
            "{\"cmd\":"
        );
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.tool.called",
                    Some(16),
                    json!({"callID":"call_1","name":"shell","input":{"cmd":"ls"}})
                )
            ),
            Event::Applied
        );
        assert!(view.find("msg_reply").unwrap()["content"][2]["state"]["rawInput"].is_null());
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.tool.input.delta",
                    None,
                    json!({"callID":"call_1","delta":"\"late\"}"})
                )
            ),
            Event::Ignored
        );
        assert_eq!(
            view.event("ses_a", "epoch_a", &make("session.tool.progress", None, json!({"callID":"call_1","content":[{"type":"text","text":"running 50%"}],"structured":{"pct":50}}))),
            Event::Applied
        );
        assert_eq!(
            view.find("msg_reply").unwrap()["content"][2]["state"]["content"][0]["text"],
            "running 50%"
        );
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.tool.success",
                    Some(17),
                    json!({"callID":"call_1","content":[{"type":"text","text":"done"}]})
                )
            ),
            Event::Applied
        );
        assert_eq!(
            view.event("ses_a", "epoch_a", &make("session.tool.progress", None, json!({"callID":"call_1","content":[{"type":"text","text":"stale progress"}],"structured":{}}))),
            Event::Ignored
        );
        assert_eq!(
            view.find("msg_reply").unwrap()["content"][2]["state"]["content"][0]["text"],
            "done"
        );

        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make("session.step.ended", Some(18), json!({}))
            ),
            Event::Applied
        );
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &make(
                    "session.text.delta",
                    None,
                    json!({"ordinal":1,"delta":"after step ended"})
                )
            ),
            Event::Ignored
        );
    }

    #[test]
    fn early_deltas_attach_on_started_or_partial_snapshot_and_clear_on_session_switch() {
        let mut view = Transcript::default();
        view.latest("ses_a", "epoch_a", snapshot("epoch_a", 10, None, &[]))
            .unwrap();

        let early = |kind: &str, data: Value| {
            let mut event = json!({"type":kind,"sourceEpoch":"epoch_a","created":10,"data":data});
            event["data"]["sessionID"] = json!("ses_a");
            event["data"]["assistantMessageID"] = json!("msg_early");
            event
        };

        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &early("session.text.delta", json!({"ordinal":0,"delta":"Hello "}))
            ),
            Event::Applied
        );
        assert_eq!(
            view.event(
                "ses_a",
                "epoch_a",
                &early("session.text.delta", json!({"ordinal":0,"delta":"world"}))
            ),
            Event::Applied
        );
        assert_eq!(
            view.event("ses_a", "epoch_a", &early("session.tool.progress", json!({"callID":"call_early","content":[{"type":"text","text":"early step"}],"structured":{}}))),
            Event::Applied
        );

        let partial = json!({
            "sourceEpoch": "epoch_a",
            "session": {"id": "ses_a"},
            "watermark": {"aggregateID": "ses_a", "seq": 11},
            "messages": [{
                "id": "msg_early",
                "type": "assistant",
                "content": [
                    {"type": "text", "text": ""},
                    {"type": "tool", "id": "call_early", "name": "shell", "state": {"status": "running"}}
                ],
                "time": {"created": 1}
            }]
        });
        view.latest("ses_a", "epoch_a", partial).unwrap();
        assert_eq!(
            view.find("msg_early").unwrap()["content"][0]["text"],
            "Hello world"
        );
        assert_eq!(
            view.find("msg_early").unwrap()["content"][1]["state"]["content"][0]["text"],
            "early step"
        );

        let other = json!({
            "sourceEpoch": "epoch_a",
            "session": {"id": "ses_b"},
            "watermark": {"aggregateID": "ses_b", "seq": 1},
            "messages": [{
                "id": "msg_early",
                "type": "assistant",
                "content": [{"type": "text", "text": ""}],
                "time": {"created": 1}
            }]
        });
        view.latest("ses_b", "epoch_a", other).unwrap();
        assert_eq!(view.find("msg_early").unwrap()["content"][0]["text"], "");
    }

    #[test]
    fn pending_edit_revision_requires_explicit_top_level_safe_integer() {
        let missing = json!({
            "id": "msg_q0",
            "sessionID": "ses_1",
            "type": "user",
            "delivery": "queue",
            "data": {"text": "draft 0", "metadata": {"origin": "direct"}}
        });
        assert_eq!(pending_edit_revision(&missing), None);
        assert!(!pending_editable(&missing));
        assert_eq!(pending_edit_request("ses_1", &missing, "updated 0"), None);

        let null_rev = json!({
            "id": "msg_q_null",
            "sessionID": "ses_1",
            "type": "user",
            "delivery": "queue",
            "editRevision": null,
            "data": {"text": "null"}
        });
        assert_eq!(pending_edit_revision(&null_rev), None);

        let nested_only = json!({
            "id": "msg_q_nested",
            "sessionID": "ses_1",
            "type": "user",
            "delivery": "queue",
            "data": {"text": "nested", "editRevision": 0}
        });
        assert_eq!(pending_edit_revision(&nested_only), None);

        let explicit_zero = json!({
            "id": "msg_q_zero",
            "sessionID": "ses_1",
            "type": "user",
            "delivery": "queue",
            "editRevision": 0,
            "data": {"text": "draft zero"}
        });
        assert_eq!(pending_edit_revision(&explicit_zero), Some(0));
        assert!(pending_editable(&explicit_zero));
        assert_eq!(
            pending_edit_request("ses_1", &explicit_zero, "updated zero"),
            Some(json!({
                "params": {"sessionID": "ses_1", "messageID": "msg_q_zero"},
                "payload": {"expectedRevision": 0, "text": "updated zero"}
            }))
        );
        assert_eq!(pending_edit_request("ses_1", &explicit_zero, "   "), None);

        let max_safe = json!({
            "id": "msg_q_max",
            "sessionID": "ses_1",
            "type": "user",
            "delivery": "queue",
            "editRevision": MAX_SAFE_EDIT_REVISION,
            "data": {"text": "max"}
        });
        assert_eq!(
            pending_edit_revision(&max_safe),
            Some(MAX_SAFE_EDIT_REVISION)
        );

        for bad in [
            json!("0"),
            json!(true),
            json!(-1),
            json!(1.0),
            json!(MAX_SAFE_EDIT_REVISION + 1),
        ] {
            let invalid = json!({
                "id": "msg_bad",
                "sessionID": "ses_1",
                "type": "user",
                "delivery": "queue",
                "editRevision": bad,
                "data": {"text": "bad"}
            });
            assert_eq!(pending_edit_revision(&invalid), None);
        }

        let steer = json!({
            "id": "msg_steer",
            "sessionID": "ses_1",
            "type": "user",
            "delivery": "steer",
            "editRevision": 0,
            "data": {"text": "steer", "metadata": {"origin": "direct"}}
        });
        assert_eq!(pending_edit_revision(&steer), None);
        assert!(!pending_editable(&steer));
        assert_eq!(pending_edit_request("ses_1", &steer, "new"), None);
    }

    #[test]
    fn decode_pending_list_preserves_safe_revisions_and_strips_malformed() {
        assert!(decode_pending_list(&json!({"data": "bad"})).is_err());
        let items = decode_pending_list(&json!({
            "data": [
                {"id": "q_zero", "type": "user", "delivery": "queue", "editRevision": 0, "data": {"text": "a"}},
                {"id": "q_omitted", "type": "user", "delivery": "queue", "data": {"text": "b"}},
                {"id": "q_null", "type": "user", "delivery": "queue", "editRevision": null, "data": {"text": "c"}},
                {"id": "q_str", "type": "user", "delivery": "queue", "editRevision": "2", "data": {"text": "d"}},
                {"id": "q_over", "type": "user", "delivery": "queue", "editRevision": MAX_SAFE_EDIT_REVISION + 1, "data": {"text": "e"}}
            ]
        }))
        .unwrap();
        assert_eq!(pending_edit_revision(&items[0]), Some(0));
        assert!(items[1].get("editRevision").is_none());
        assert_eq!(pending_edit_revision(&items[1]), None);
        for item in &items[2..] {
            assert!(item.get("editRevision").is_none());
            assert_eq!(pending_edit_revision(item), None);
        }
    }

    #[test]
    fn apply_pending_edit_fences_stale_acknowledged_revisions_without_client_event() {
        let mut view = Transcript::default();
        view.latest("ses_a", "epoch_1", snapshot("epoch_1", 1, None, &[]))
            .unwrap();
        view.record_pending(json!({
            "id": "msg_q1",
            "sessionID": "ses_a",
            "type": "user",
            "delivery": "queue",
            "editRevision": 0,
            "data": {"text": "first"}
        }));
        assert_eq!(
            pending_edit_revision(view.pending("msg_q1").unwrap()),
            Some(0)
        );

        assert!(matches!(
            view.event(
                "ses_a",
                "epoch_1",
                &json!({
                    "type": "session.input.edited",
                    "sourceEpoch": "epoch_1",
                    "durable": {"aggregateID": "ses_a", "seq": 3},
                    "data": {
                        "sessionID": "ses_a",
                        "inputID": "msg_q1",
                        "text": "second",
                        "editRevision": 1
                    }
                }),
            ),
            Event::Ignored
        ));
        assert_eq!(view.pending("msg_q1").unwrap()["data"]["text"], "first");
        assert_eq!(
            pending_edit_revision(view.pending("msg_q1").unwrap()),
            Some(0)
        );

        assert!(view.apply_pending_edit("msg_q1", "second", 1));
        assert_eq!(view.pending("msg_q1").unwrap()["data"]["text"], "second");
        assert_eq!(
            pending_edit_revision(view.pending("msg_q1").unwrap()),
            Some(1)
        );

        assert!(!view.apply_pending_edit("msg_q1", "stale", 0));
        let after_stale = view.pending("msg_q1").unwrap();
        assert_eq!(after_stale["data"]["text"], "second");
        assert_eq!(pending_edit_revision(after_stale), Some(1));

        assert!(!view.apply_pending_edit("msg_q1", "overflow", MAX_SAFE_EDIT_REVISION + 1));
        assert_eq!(view.pending("msg_q1").unwrap()["data"]["text"], "second");

        assert!(view.apply_pending_edit("msg_q1", "third", 2));
        assert_eq!(view.pending("msg_q1").unwrap()["data"]["text"], "third");
        assert_eq!(
            pending_edit_revision(view.pending("msg_q1").unwrap()),
            Some(2)
        );
    }

    #[test]
    fn admitted_replay_preserves_newer_pending_edit_revision() {
        let mut view = Transcript::default();
        view.record_pending(json!({
            "id": "msg_q2",
            "sessionID": "ses_1",
            "type": "user",
            "delivery": "queue",
            "editRevision": 2,
            "data": {"text": "latest"}
        }));
        view.record_pending(json!({
            "id": "msg_q2",
            "sessionID": "ses_1",
            "type": "user",
            "delivery": "queue",
            "editRevision": 0,
            "data": {"text": "older", "metadata": {"origin": "direct"}}
        }));
        view.record_pending(json!({
            "id": "msg_q2",
            "sessionID": "ses_1",
            "type": "user",
            "delivery": "queue",
            "data": {"text": "without-revision"}
        }));
        let current = view.pending("msg_q2").unwrap();
        assert_eq!(current["data"]["text"], "latest");
        assert_eq!(pending_edit_revision(current), Some(2));
    }
}
