use super::{
    history_pruning::{ContextFloor, checkpoint_message, context_floor},
    info, key,
    model_history::Plan,
    readable::{Needle, Part},
    store::Service,
    transcript::{self, Place},
};
use std::{
    borrow::Borrow,
    collections::BTreeSet,
    ops::{Bound, ControlFlow, Range},
    sync::Arc,
};
use ycoding_schema::{
    DomainDecode, JsonValue, LosslessString, session,
    session_cache_diagnostics::{GenerationLive, GenerationSpeedHistory},
    session_message,
};
use ycoding_store::{
    Client, Error, IndexCursor, IndexEntry, IndexOrder, IndexQuery, KeyPart, Snapshot,
    analytics::operations::{Metric, Outcome, record},
    session::{self as tables, EventTable, Message, MessageTable, SessionTable},
    tuple_key,
};

mod budget;
mod evidence;
mod excerpt;
mod model;
mod progress;
pub(crate) use budget::Access;
pub(super) use budget::budget_key;
pub(super) use evidence::Evidence;
pub use progress::{Decision, Next, Progress};

const OBSERVATION_PAGE: usize = 100;
const OBSERVATION_SOURCES: usize = 3;
const ROWS_PER_SNAPSHOT: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub messages: Vec<session_message::Info>,
    pub before: Option<String>,
    pub cursors: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub seq: i64,
    pub message: session_message::Info,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionSnapshot {
    pub session: session::Info,
    pub messages: Vec<Arc<session_message::Info>>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub cursors: Vec<String>,
    pub revisions: Vec<String>,
    pub watermark: Option<i64>,
    pub generation_speed: Option<GenerationSpeedHistory>,
    focus: usize,
}

impl SessionSnapshot {
    /// Keeps `limit` messages next to the place the caller asked for and returns their former range.
    pub fn shrink(&mut self, limit: usize) -> Range<usize> {
        let (length, limit) = (self.messages.len(), limit.max(1));
        let start = self
            .focus
            .saturating_sub(limit / 2)
            .min(length.saturating_sub(limit));
        let end = (start + limit).min(length);
        if start > 0 {
            self.before = Some(self.cursors[start].clone());
        }
        if end < length {
            self.after = Some(self.cursors[end - 1].clone());
        }
        fn keep<T>(rows: &mut Vec<T>, range: &Range<usize>) {
            rows.truncate(range.end);
            rows.drain(..range.start);
        }
        let range = start..end;
        keep(&mut self.messages, &range);
        keep(&mut self.cursors, &range);
        keep(&mut self.revisions, &range);
        self.focus = self.focus.saturating_sub(start);
        range
    }
}

/// Where in a Session's history a page is read.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Position {
    #[default]
    Newest,
    Oldest,
    Before(String),
    After(String),
    Around(session_message::Id),
}

impl From<Option<&str>> for Position {
    fn from(before: Option<&str>) -> Self {
        before.map_or(Self::Newest, |cursor| Self::Before(cursor.into()))
    }
}

pub struct SnapshotHeadRequest<'a> {
    pub known: &'a LosslessString,
    pub source_epoch: &'a str,
    /// Encoded bytes the page and one of its rows may take. Another limit is another page.
    pub bounds: (u64, u64),
}

pub struct SnapshotHead {
    pub token: String,
    pub unchanged: bool,
}

struct WindowEntries<T> {
    entries: Vec<T>,
    before: Option<String>,
    cursors: Vec<String>,
}

const PAGE_BYTES: usize = 8 * 1024;
const SEARCH_BYTES: usize = 2 * 1024;

/// Which piece of earlier history the model asks for.
pub enum Earlier {
    /// The newest message that holds this text, before a message or cursor.
    Search(String, Option<String>),
    /// The text of one message from this byte on.
    At(session_message::Id, u64),
}

#[derive(Default)]
pub struct Excerpt {
    pub piece: Option<Piece>,
    /// Where the same search goes on.
    pub before: Option<LosslessString>,
}

pub struct Piece {
    pub message: session_message::Id,
    pub role: LosslessString,
    pub created: i64,
    pub found: Option<u64>,
    pub part: Part,
}

fn earlier_message(
    snapshot: &Snapshot,
    id: &session::Id,
    message: &session_message::Id,
    end: i64,
) -> Result<session_message::Info, Error> {
    snapshot
        .get::<MessageTable>(&key(message.as_lossless()))?
        .filter(|row| &row.session_id == id.as_lossless() && row.seq < end)
        .filter(|row| matches!(row.type_.as_str(), Some("user" | "assistant" | "shell")))
        .ok_or_else(unavailable)?
        .into_info()
}

fn unavailable() -> Error {
    Error::Domain {
        kind: "not_found",
        message: "No earlier message with this ID can be read in this Session",
    }
}

fn provenance(message: &session_message::Info) -> Result<(&'static str, i64), Error> {
    use session_message::Info;
    let (role, time) = match message {
        Info::User(user) => ("user", user.time.created),
        Info::Assistant(assistant) => ("assistant", assistant.time.created),
        Info::Shell(shell) => ("shell", shell.time.created),
        _ => return Err(unavailable()),
    };
    Ok((role, time.epoch_millis()))
}

/// What a snapshot is asked for: a page of messages, or the Session state alone.
enum Read {
    Page(Place),
    State,
}

fn snapshot_session(snapshot: &Snapshot, id: &session::Id) -> Result<tables::Session, Error> {
    snapshot
        .get::<SessionTable>(&key(id.as_lossless()))?
        .ok_or(Error::Domain {
            kind: "not_found",
            message: "Session not found",
        })
}

fn snapshot_watermark(snapshot: &Snapshot, id: &session::Id) -> Result<Option<i64>, Error> {
    let sequence = tables::latest_sequence(snapshot, id.as_lossless())?;
    Ok((sequence >= 0).then_some(sequence))
}

fn message_sequence(
    snapshot: &Snapshot,
    id: &session::Id,
    message: &session_message::Id,
) -> Result<i64, Error> {
    if let Some(row) = snapshot.get::<MessageTable>(&key(message.as_lossless()))?
        && &row.session_id == id.as_lossless()
    {
        return Ok(row.seq);
    }
    if let Some(event) = message_event(snapshot, message)?
        && event.type_.as_str() == Some("session.instructions.updated.2")
    {
        let at = Bound::Included(event.seq);
        let rows = transcript::History::read(snapshot, id)?.rows(
            snapshot,
            at,
            at,
            IndexOrder::Ascending,
            1,
            0,
        )?;
        if rows
            .first()
            .is_some_and(|row| &row.id == message.as_lossless())
        {
            return Ok(event.seq);
        }
    }
    Err(Error::Domain {
        kind: "invalid_cursor",
        message: "Message not found in this Session's history",
    })
}

/// A page can go on from a cursor or from any message of the Session.
fn edge(snapshot: &Snapshot, id: &session::Id, value: &str) -> Result<i64, Error> {
    cursor(id, value).or_else(|error| match session_message::Id::new(value) {
        Ok(message) if value.starts_with("msg_") => message_sequence(snapshot, id, &message),
        _ => Err(error),
    })
}

fn place(snapshot: &Snapshot, id: &session::Id, position: &Position) -> Result<Place, Error> {
    Ok(match position {
        Position::Newest => Place::Newest,
        Position::Oldest => Place::Oldest,
        Position::Before(value) => Place::Before(edge(snapshot, id, value)?),
        Position::After(value) => Place::After(edge(snapshot, id, value)?),
        Position::Around(message) => Place::Around(message_sequence(snapshot, id, message)?),
    })
}

impl Service {
    pub fn snapshot(
        &self,
        id: &session::Id,
        limit: usize,
        before: Option<&str>,
        activity: &crate::generation_activity::Service,
    ) -> Result<SessionSnapshot, Error> {
        let snapshot = self.pipeline.transcript_snapshot()?;
        let page = Read::Page(place(&snapshot, id, &before.into())?);
        self.snapshot_prepared(snapshot, id, limit, page, activity, None)
            .map(|(page, _)| page)
    }

    pub async fn snapshot_staged_async(
        &self,
        id: &session::Id,
        limit: usize,
        before: Option<&str>,
        activity: &crate::generation_activity::Service,
    ) -> Result<SessionSnapshot, Error> {
        self.snapshot_conditional_async(id, limit, before, activity, None)
            .await
            .map(|(snapshot, _)| snapshot)
    }

    /// The page around the next message that holds `text`, found and read in one snapshot. Without a
    /// match the page has no messages and a cursor when more history is left to search.
    pub async fn search_snapshot_async(
        &self,
        id: &session::Id,
        limit: usize,
        text: &str,
        position: Position,
        activity: &crate::generation_activity::Service,
    ) -> Result<(SessionSnapshot, Option<session_message::Id>), Error> {
        let (store, id, activity) = (self.clone(), id.clone(), activity.clone());
        let text = text.to_owned();
        self.pipeline
            .read_transcript(move |snapshot| {
                snapshot_session(&snapshot, &id)?;
                let from = place(&snapshot, &id, &position)?;
                let found = match Needle::new(&text) {
                    Some(needle) => transcript::search(&snapshot, &id, &needle, from)?,
                    None => transcript::Search::Exhausted,
                };
                if let transcript::Search::Match(seq, hit, _) = found {
                    let message = hit.id().clone();
                    drop(hit);
                    let (page, _) = store.snapshot_prepared(
                        snapshot,
                        &id,
                        limit,
                        Read::Page(Place::Around(seq)),
                        &activity,
                        None,
                    )?;
                    return Ok((page, Some(message)));
                }
                let (mut page, _) =
                    store.snapshot_prepared(snapshot, &id, limit, Read::State, &activity, None)?;
                if let transcript::Search::Unfinished(seq) = found {
                    let cursor = Some(encode_owner_cursor(&owner(&id), seq));
                    match from {
                        Place::Oldest | Place::After(_) => page.after = cursor,
                        Place::Newest | Place::Before(_) | Place::Around(_) => page.before = cursor,
                    }
                }
                Ok((page, None))
            })
            .await
    }

    /// An exact piece of the messages before `until`, for the model of this Session. A staged revert
    /// and messages only the runtime wrote stay out. A search without a match says where to go on.
    pub async fn earlier_async(
        &self,
        id: &session::Id,
        until: Option<session_message::Id>,
        wanted: Earlier,
    ) -> Result<Excerpt, Error> {
        let id = id.clone();
        self.pipeline
            .read_transcript(move |snapshot| {
                let session = info::from_row(&snapshot_session(&snapshot, &id)?)?;
                let mut end = i64::MAX;
                for message in until
                    .iter()
                    .chain(session.revert.iter().map(|r| &r.message_id))
                {
                    end = end.min(message_sequence(&snapshot, &id, message)?);
                }
                let (info, offset, found) = match wanted {
                    Earlier::At(message, offset) => {
                        let _turn = transcript::decoding_turn(i64::MAX);
                        (
                            Arc::new(earlier_message(&snapshot, &id, &message, end)?),
                            offset,
                            None,
                        )
                    }
                    Earlier::Search(text, before) => {
                        if let Some(before) = before {
                            end = end.min(edge(&snapshot, &id, &before)?);
                        }
                        let Some(needle) = Needle::for_model(&text) else {
                            return Ok(Excerpt::default());
                        };
                        match transcript::search(&snapshot, &id, &needle, Place::Before(end))? {
                            transcript::Search::Match(_, info, (start, _)) => {
                                (info, start.saturating_sub(256), Some(start))
                            }
                            transcript::Search::Unfinished(seq) => {
                                return Ok(Excerpt {
                                    before: Some(encode_owner_cursor(&owner(&id), seq).into()),
                                    ..Default::default()
                                });
                            }
                            transcript::Search::Exhausted => return Ok(Excerpt::default()),
                        }
                    }
                };
                let (role, created) = provenance(&info)?;
                let message = info.id().clone();
                let bytes = if found.is_some() {
                    SEARCH_BYTES
                } else {
                    PAGE_BYTES
                };
                let mut part = Part::for_model(offset, bytes as u64);
                super::readable::read(&info, &mut part);
                Ok(Excerpt {
                    before: found.map(|_| message.as_lossless().clone()),
                    piece: Some(Piece {
                        message,
                        role: role.into(),
                        created,
                        found,
                        part,
                    }),
                })
            })
            .await
    }

    pub async fn snapshot_conditional_async(
        &self,
        id: &session::Id,
        limit: usize,
        position: impl Into<Position>,
        activity: &crate::generation_activity::Service,
        request: Option<SnapshotHeadRequest<'_>>,
    ) -> Result<(SessionSnapshot, Option<SnapshotHead>), Error> {
        let position = position.into();
        let (store, id, activity) = (self.clone(), id.clone(), activity.clone());
        let request = request.map(|request| {
            (
                request.known.clone(),
                request.source_epoch.to_owned(),
                request.bounds,
            )
        });
        self.pipeline
            .read_transcript(move |snapshot| {
                let request =
                    request
                        .as_ref()
                        .map(|(known, source_epoch, bounds)| SnapshotHeadRequest {
                            known,
                            source_epoch,
                            bounds: *bounds,
                        });
                let page = Read::Page(place(&snapshot, &id, &position)?);
                store.snapshot_prepared(snapshot, &id, limit, page, &activity, request)
            })
            .await
    }

    fn snapshot_prepared(
        &self,
        snapshot: Snapshot,
        id: &session::Id,
        limit: usize,
        wanted: Read,
        activity: &crate::generation_activity::Service,
        request: Option<SnapshotHeadRequest<'_>>,
    ) -> Result<(SessionSnapshot, Option<SnapshotHead>), Error> {
        if !(1..=200).contains(&limit) {
            return Err(invalid_cursor());
        }
        let session = info::from_row(&snapshot_session(&snapshot, id)?)?;
        let watermark = snapshot_watermark(&snapshot, id)?;
        let cache = self.pipeline.transcript_cache();
        let place = match &wanted {
            Read::Page(place) => *place,
            Read::State => Place::Newest,
        };
        let newest = place == Place::Newest;
        let read = cache.window(&snapshot, id, limit, place)?;
        let rows = &read.page.rows;
        let has_older = read.page.has_older;

        let head = request.filter(|_| newest).map(|request| {
            let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
            digest.update(&tuple_key(&[
                KeyPart::String(&request.source_epoch.into()),
                KeyPart::String(id.as_lossless()),
                KeyPart::U64(limit as u64),
                KeyPart::U64(u64::from(has_older)),
                KeyPart::U64(request.bounds.0),
                KeyPart::U64(request.bounds.1),
            ]));
            for row in rows {
                digest.update(&tuple_key(&[
                    KeyPart::I64(row.seq),
                    KeyPart::String(&row.id),
                    KeyPart::String(&row.revision),
                ]));
            }
            let token = encode_base64(digest.finish().as_ref());
            let unchanged = request.known.as_str() == Some(token.as_str());
            record(
                Metric::TranscriptConditionalMatch,
                u64::from(unchanged),
                Outcome::Ok,
            );
            SnapshotHead { token, unchanged }
        });

        let boundary = session.revert.as_ref().map(|revert| &revert.message_id);
        let generation_speed = if newest
            && boundary.is_none()
            && let Some((model, live)) = activity.current(id)
        {
            let mut speed = super::diagnostics::settled_speed(&snapshot, id, &model, None)?
                .expect("live model registered");
            speed.live =
                Some(GenerationLive::decode(&live).map_err(super::projector::record_error)?);
            Some(speed)
        } else {
            let mut newest = rows.iter().rev();
            if boundary.is_none_or(|boundary| {
                newest
                    .find(|row| &row.id == boundary.as_lossless())
                    .is_some()
            }) && let Some(measured) = newest
                .take_while(|row| row.completed == 0)
                .find(|row| row.measured.is_some())
            {
                let measured_model = measured.measured.as_ref().expect("measured row").domain()?;
                let selected = if boundary.is_some() {
                    &measured_model
                } else {
                    session.model.as_ref().unwrap_or(&measured_model)
                };
                super::diagnostics::settled_speed(
                    &snapshot,
                    id,
                    selected,
                    boundary.map(|_| &measured.id),
                )?
            } else {
                None
            }
        };
        let mut page = SessionSnapshot {
            session,
            watermark,
            generation_speed,
            messages: Vec::new(),
            before: None,
            after: None,
            cursors: Vec::new(),
            revisions: Vec::new(),
            focus: 0,
        };
        let bodies =
            matches!(wanted, Read::Page(_)) && !head.as_ref().is_some_and(|head| head.unchanged);
        let window = cache.finish(&snapshot, read, bodies)?;
        drop(snapshot);
        if bodies {
            page.messages = window.messages();
            page.cursors = window.cursors.clone();
            page.revisions = window.revisions.clone();
            page.focus = window.focus(place);
            if window.has_older {
                page.before = page.cursors.first().cloned();
            }
            if window.has_newer {
                page.after = page.cursors.last().cloned();
            }
        }
        Ok((page, head))
    }

    pub fn context(&self, id: &session::Id) -> Result<Vec<session_message::Info>, Error> {
        load(&self.client.snapshot()?, id)
    }

    pub fn transcript(&self, id: &session::Id) -> Result<Vec<session_message::Info>, Error> {
        transcript(&self.pipeline.transcript_snapshot()?, id)
    }

    pub fn visit_transcript(
        &self,
        id: &session::Id,
        visit: impl FnMut(&session_message::Info) -> Result<(), Error>,
    ) -> Result<(), Error> {
        transcript::visit(&self.pipeline.transcript_snapshot()?, id, visit)
    }

    pub fn latest(
        &self,
        id: &session::Id,
        type_: &str,
    ) -> Result<Option<session_message::Info>, Error> {
        latest(&self.client.snapshot()?, id, type_)
    }

    pub fn recent(
        &self,
        id: &session::Id,
        limit: usize,
    ) -> Result<Vec<session_message::Info>, Error> {
        recent(&self.client.snapshot()?, id, limit)
    }

    pub fn unsettled_tool_messages(
        &self,
        id: &session::Id,
    ) -> Result<Vec<session_message::Info>, Error> {
        unsettled_tool_messages(&self.client.snapshot()?, id)
    }

    pub fn observation_state(&self, id: &session::Id) -> Result<ObservationState, Error> {
        observation_state(&self.client.snapshot()?, id)
    }
}

const STAGE: &str = "session history";

fn report(session: &LosslessString, primary: &[u8], reason: &'static str) {
    let item = format!(
        "{}/{}",
        crate::skip::item(&key(session)),
        crate::skip::item(primary)
    );
    crate::skip::report(STAGE, &item, reason);
}

fn readable_page(
    snapshot: &Snapshot,
    session: &LosslessString,
    index: &str,
    query: IndexQuery<'_>,
) -> Result<Vec<IndexEntry<Message>>, Error> {
    let mut after = query.after.cloned();
    let mut rows = Vec::new();
    while rows.len() < query.limit {
        let page = snapshot.index_range_each::<MessageTable>(
            index,
            IndexQuery {
                lower: query.lower,
                upper: query.upper,
                prefix: query.prefix,
                order: query.order,
                after: after.as_ref(),
                limit: query.limit - rows.len(),
            },
        )?;
        let Some((last, _)) = page.last() else { break };
        after = Some(last.clone());
        rows.extend(page.into_iter().filter_map(|(cursor, record)| {
            record
                .inspect_err(|_| report(session, &cursor.primary_key, crate::skip::UNREADABLE))
                .ok()
                .map(|record| IndexEntry { record, cursor })
        }));
    }
    Ok(rows)
}

fn message_page(
    snapshot: &Snapshot,
    session: &LosslessString,
    lower: Bound<i64>,
    upper: Bound<i64>,
    order: IndexOrder,
    after: Option<&IndexCursor>,
    limit: usize,
) -> Result<Vec<IndexEntry<Message>>, Error> {
    let bound = |bound: Bound<i64>| {
        bound.map(|seq| tuple_key(&[KeyPart::String(session), KeyPart::I64(seq)]))
    };
    let (lower, upper) = (bound(lower), bound(upper));
    readable_page(
        snapshot,
        session,
        "session_message_session_seq_idx",
        IndexQuery {
            lower: lower.as_ref().map(Vec::as_slice),
            upper: upper.as_ref().map(Vec::as_slice),
            prefix: Some(&key(session)),
            order,
            after,
            limit,
        },
    )
}

fn message_info(row: &Message) -> Option<session_message::Info> {
    row.info()
        .inspect_err(|_| report(&row.session_id, &key(&row.id), crate::skip::UNUSABLE))
        .ok()
}

fn entry(row: Message) -> Option<Entry> {
    message_info(&row).map(|message| Entry {
        seq: row.seq,
        message,
    })
}

pub(super) fn read_each(
    client: &Client,
    session: &LosslessString,
    lower: Bound<i64>,
    upper: Bound<i64>,
    mut visit: impl FnMut(i64, session_message::Info),
) -> Result<bool, Error> {
    let bound = |bound: Bound<i64>| {
        bound.map(|seq| tuple_key(&[KeyPart::String(session), KeyPart::I64(seq)]))
    };
    let (lower, upper) = (bound(lower), bound(upper));
    let prefix = key(session);
    let mut after = None;
    loop {
        let snapshot = client.snapshot()?;
        for _ in 0..ROWS_PER_SNAPSHOT {
            let Some((cursor, record)) = snapshot
                .index_range_each::<MessageTable>(
                    "session_message_session_seq_idx",
                    IndexQuery {
                        lower: lower.as_ref().map(Vec::as_slice),
                        upper: upper.as_ref().map(Vec::as_slice),
                        prefix: Some(&prefix),
                        order: IndexOrder::Ascending,
                        after: after.as_ref(),
                        limit: 1,
                    },
                )?
                .pop()
            else {
                return Ok(true);
            };
            after = Some(cursor);
            let Some((seq, info)) = record
                .ok()
                .and_then(|row| row.info().ok().map(|info| (row.seq, info)))
            else {
                return Ok(false);
            };
            visit(seq, info);
        }
    }
}

pub fn latest_compaction(snapshot: &Snapshot, id: &session::Id) -> Result<Option<i64>, Error> {
    Ok(snapshot
        .index_range::<tables::DiagnosticMessageTable>(
            "session_diagnostic_message_legacy_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&key(id.as_lossless())),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
        .map(|entry| entry.record.seq))
}

pub fn load(snapshot: &Snapshot, id: &session::Id) -> Result<Vec<session_message::Info>, Error> {
    let floor = context_floor(snapshot, id)?;
    let mut entries = entries(snapshot, id)?;
    if let Some(checkpoint) = floor.checkpoint {
        entries.insert(0, checkpoint_message(&checkpoint)?);
    }
    Ok(entries.into_iter().map(|entry| entry.message).collect())
}

pub fn entries(snapshot: &Snapshot, id: &session::Id) -> Result<Vec<Entry>, Error> {
    entries_after(snapshot, id, None)
}

/// Reads only rows with a sequence above `after`, so covered payloads stay undecoded.
pub(crate) fn entries_after(
    snapshot: &Snapshot,
    id: &session::Id,
    after: Option<i64>,
) -> Result<Vec<Entry>, Error> {
    let lower = lower_bound(snapshot, id, after)?;
    let mut after = None;
    let mut messages = Vec::new();
    loop {
        let rows = message_page(
            snapshot,
            id.as_lossless(),
            lower,
            Bound::Unbounded,
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )?;
        if rows.is_empty() {
            return Ok(messages);
        }
        after = rows.last().map(|row| row.cursor.clone());
        messages.extend(rows.into_iter().filter_map(|row| entry(row.record)));
    }
}

/// Visits messages one row at a time, in order, until `visit` breaks. Unusable rows are reported and left out.
pub(crate) fn visit(
    snapshot: &Snapshot,
    session: &LosslessString,
    lower: Bound<i64>,
    upper: Bound<i64>,
    order: IndexOrder,
    mut visit: impl FnMut(Message, session_message::Info) -> Result<ControlFlow<()>, Error>,
) -> Result<(), Error> {
    let bound = |bound: Bound<i64>| {
        bound.map(|seq| tuple_key(&[KeyPart::String(session), KeyPart::I64(seq)]))
    };
    let (lower, upper) = (bound(lower), bound(upper));
    snapshot.index_range_visit::<MessageTable>(
        "session_message_session_seq_idx",
        IndexQuery {
            lower: lower.as_ref().map(Vec::as_slice),
            upper: upper.as_ref().map(Vec::as_slice),
            prefix: Some(&key(session)),
            order,
            after: None,
            limit: usize::MAX,
        },
        |cursor, record| {
            let row = match record {
                Ok(row) => row,
                Err(_) => {
                    report(session, &cursor.primary_key, crate::skip::UNREADABLE);
                    return Ok(ControlFlow::Continue(()));
                }
            };
            match message_info(&row) {
                Some(info) => visit(row, info),
                None => Ok(ControlFlow::Continue(())),
            }
        },
    )
}

pub(crate) fn latest_user(
    snapshot: &Snapshot,
    id: &session::Id,
) -> Result<Option<session_message::User>, Error> {
    let mut after = None;
    loop {
        let rows = message_page(
            snapshot,
            id.as_lossless(),
            Bound::Unbounded,
            Bound::Unbounded,
            IndexOrder::Descending,
            after.as_ref(),
            32,
        )?;
        if rows.is_empty() {
            return Ok(None);
        }
        for row in &rows {
            if let Some(session_message::Info::User(user)) = message_info(&row.record) {
                return Ok(Some(user));
            }
        }
        after = rows.last().map(|row| row.cursor.clone());
    }
}

pub(crate) fn latest_seq(snapshot: &Snapshot, id: &session::Id) -> Result<Option<i64>, Error> {
    Ok(message_page(
        snapshot,
        id.as_lossless(),
        Bound::Unbounded,
        Bound::Unbounded,
        IndexOrder::Descending,
        None,
        1,
    )?
    .first()
    .map(|row| row.record.seq))
}

pub fn transcript(
    snapshot: &Snapshot,
    id: &session::Id,
) -> Result<Vec<session_message::Info>, Error> {
    let mut messages = Vec::new();
    transcript::visit(snapshot, id, |message| {
        messages.push(message.clone());
        Ok(())
    })?;
    Ok(messages)
}

fn context_notices(
    snapshot: &Snapshot,
    id: &session::Id,
    floor: &ContextFloor,
    lower: Bound<i64>,
    before: Option<i64>,
) -> Result<Vec<Entry>, Error> {
    let mut notices = floor
        .checkpoint
        .as_ref()
        .map(checkpoint_message)
        .transpose()?
        .into_iter()
        .collect::<Vec<_>>();
    notices.extend(super::instruction_state::notices(
        snapshot, id, lower, before,
    )?);
    Ok(notices)
}

fn merge<T: Borrow<Entry> + From<Entry>>(mut entries: Vec<T>, notices: Vec<Entry>) -> Vec<T> {
    let ids = entries
        .iter()
        .map(|entry| entry.borrow().message.id().clone())
        .collect::<BTreeSet<_>>();
    for notice in notices {
        if !ids.contains(notice.message.id()) {
            entries.push(notice.into());
        }
    }
    entries.sort_by_key(|entry| entry.borrow().seq);
    entries
}

pub fn window(
    snapshot: &Snapshot,
    id: &session::Id,
    limit: usize,
    before: Option<i64>,
) -> Result<Window, Error> {
    if !(1..=200).contains(&limit) {
        return Err(invalid_cursor());
    }
    let floor = context_floor(snapshot, id)?;
    let upper = before.map_or(Bound::Unbounded, Bound::Excluded);
    let rows = message_page(
        snapshot,
        id.as_lossless(),
        floor.lower,
        upper,
        IndexOrder::Descending,
        None,
        limit,
    )?;
    let has_older = rows.len() == limit
        && !tables::message_cursors(
            snapshot,
            id.as_lossless(),
            floor.lower,
            upper,
            IndexOrder::Descending,
            rows.last().map(|row| &row.cursor),
            1,
        )?
        .is_empty();
    let entries = rows
        .into_iter()
        .rev()
        .filter_map(|row| entry(row.record))
        .collect::<Vec<_>>();
    let window = finish_window(snapshot, id, limit, before, &floor, entries, has_older)?;
    Ok(Window {
        messages: window
            .entries
            .into_iter()
            .map(|entry| entry.message)
            .collect(),
        before: window.before,
        cursors: window.cursors,
    })
}

fn finish_window<T: Borrow<Entry> + From<Entry>>(
    snapshot: &Snapshot,
    id: &session::Id,
    limit: usize,
    before: Option<i64>,
    floor: &ContextFloor,
    entries: Vec<T>,
    has_older: bool,
) -> Result<WindowEntries<T>, Error> {
    let oldest = entries.first().map(|entry| entry.borrow().seq);
    let lower = if has_older {
        oldest.map_or(floor.lower, Bound::Included)
    } else {
        floor.lower
    };
    let notices = context_notices(snapshot, id, floor, lower, before)?
        .into_iter()
        .filter(|notice| {
            before.is_none_or(|before| notice.seq < before)
                && oldest.is_none_or(|oldest| notice.seq >= oldest || !has_older)
        })
        .collect();
    let mut entries = merge(entries, notices);
    let start = entries.len().saturating_sub(limit);
    if start > 0 {
        entries = entries.split_off(start);
    }
    let owner = owner(id);
    let cursors: Vec<_> = entries
        .iter()
        .map(|entry| encode_owner_cursor(&owner, entry.borrow().seq))
        .collect();
    Ok(WindowEntries {
        entries,
        before: (has_older || start > 0).then(|| cursors[0].clone()),
        cursors,
    })
}

pub(super) fn owner(id: &session::Id) -> String {
    let utf8 = String::from_utf16_lossy(&id.as_lossless().code_units().collect::<Vec<_>>());
    ring::digest::digest(&ring::digest::SHA256, utf8.as_bytes()).as_ref()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn encode_cursor(id: &session::Id, sequence: i64) -> String {
    encode_owner_cursor(&owner(id), sequence)
}

pub(super) fn encode_owner_cursor(owner: &str, sequence: i64) -> String {
    encode_base64(format!("{owner}:{sequence}").as_bytes())
}

pub fn cursor(id: &session::Id, value: &str) -> Result<i64, Error> {
    if value.is_empty()
        || value.len() > 256
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(invalid_cursor());
    }
    let mut accumulator = 0u32;
    let mut bits = 0;
    let mut bytes = Vec::new();
    for byte in value.bytes() {
        let index = ALPHABET
            .iter()
            .position(|item| *item == byte)
            .ok_or_else(invalid_cursor)? as u32;
        accumulator = (accumulator << 6) | index;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((accumulator >> bits) as u8);
        }
    }
    if encode_base64(&bytes) != value {
        return Err(invalid_cursor());
    }
    let decoded = std::str::from_utf8(&bytes).map_err(|_| invalid_cursor())?;
    let (expected_owner, sequence) = decoded.split_once(':').ok_or_else(invalid_cursor)?;
    if expected_owner != owner(id)
        || sequence.is_empty()
        || (sequence.len() > 1 && sequence.starts_with('0'))
        || !sequence.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid_cursor());
    }
    let sequence: i64 = sequence.parse().map_err(|_| invalid_cursor())?;
    if sequence > 9_007_199_254_740_991 {
        return Err(invalid_cursor());
    }
    Ok(sequence)
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn encode_base64(bytes: &[u8]) -> String {
    let mut output = String::new();
    let mut accumulator = 0u32;
    let mut bits = 0;
    for byte in bytes {
        accumulator = (accumulator << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            output.push(ALPHABET[((accumulator >> bits) & 63) as usize] as char);
        }
    }
    if bits > 0 {
        output.push(ALPHABET[((accumulator << (6 - bits)) & 63) as usize] as char);
    }
    output
}

fn invalid_cursor() -> Error {
    Error::Domain {
        kind: "invalid_cursor",
        message: "invalid Session history cursor or window limit",
    }
}

/// First sequence a read may touch: the completed legacy checkpoint, or just past `after`.
pub(crate) fn lower_bound(
    snapshot: &Snapshot,
    id: &session::Id,
    after: Option<i64>,
) -> Result<Bound<i64>, Error> {
    let checkpoint = super::history_pruning::checkpoint(snapshot, id)?;
    let floor = match checkpoint {
        Some(checkpoint) => Some(checkpoint.through.saturating_add(1)),
        None => latest_compaction(snapshot, id)?,
    };
    Ok(floor
        .into_iter()
        .chain(after.map(|after| after + 1))
        .max()
        .map_or(Bound::Unbounded, Bound::Included))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn type_rows(
    snapshot: &Snapshot,
    id: &session::Id,
    type_: &str,
    lower: Bound<i64>,
    upper: Bound<i64>,
    order: IndexOrder,
    after: Option<&IndexCursor>,
    limit: usize,
) -> Result<Vec<IndexEntry<Message>>, Error> {
    let type_ = LosslessString::from(type_);
    let prefix = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::String(&type_)]);
    let bound = |bound: Bound<i64>| {
        bound.map(|seq| {
            tuple_key(&[
                KeyPart::String(id.as_lossless()),
                KeyPart::String(&type_),
                KeyPart::I64(seq),
            ])
        })
    };
    let (lower, upper) = (bound(lower), bound(upper));
    readable_page(
        snapshot,
        id.as_lossless(),
        "session_message_session_type_seq_idx",
        IndexQuery {
            lower: lower.as_ref().map(Vec::as_slice),
            upper: upper.as_ref().map(Vec::as_slice),
            prefix: Some(&prefix),
            order,
            after,
            limit,
        },
    )
}

pub fn latest(
    snapshot: &Snapshot,
    id: &session::Id,
    type_: &str,
) -> Result<Option<session_message::Info>, Error> {
    Ok(type_rows(
        snapshot,
        id,
        type_,
        Bound::Unbounded,
        Bound::Unbounded,
        IndexOrder::Descending,
        None,
        1,
    )?
    .first()
    .and_then(|row| message_info(&row.record)))
}

pub(crate) fn latest_is_unreadable(
    snapshot: &Snapshot,
    id: &session::Id,
    type_: &str,
) -> Result<bool, Error> {
    let type_ = LosslessString::from(type_);
    let prefix = tuple_key(&[KeyPart::String(id.as_lossless()), KeyPart::String(&type_)]);
    let newest = snapshot.index_range_each::<MessageTable>(
        "session_message_session_type_seq_idx",
        IndexQuery {
            lower: Bound::Unbounded,
            upper: Bound::Unbounded,
            prefix: Some(&prefix),
            order: IndexOrder::Descending,
            after: None,
            limit: 1,
        },
    )?;
    Ok(newest.first().is_some_and(|(cursor, record)| {
        let unreadable = !record.as_ref().is_ok_and(|row| row.info().is_ok());
        if unreadable {
            report(
                id.as_lossless(),
                &cursor.primary_key,
                crate::skip::UNREADABLE,
            );
        }
        unreadable
    }))
}

pub fn recent(
    snapshot: &Snapshot,
    id: &session::Id,
    limit: usize,
) -> Result<Vec<session_message::Info>, Error> {
    Ok(message_page(
        snapshot,
        id.as_lossless(),
        Bound::Unbounded,
        Bound::Unbounded,
        IndexOrder::Descending,
        None,
        limit,
    )?
    .iter()
    .rev()
    .filter_map(|row| message_info(&row.record))
    .collect())
}

pub fn unsettled_tool_messages(
    snapshot: &Snapshot,
    id: &session::Id,
) -> Result<Vec<session_message::Info>, Error> {
    let lower = context_floor(snapshot, id)?.lower;
    let mut after = None;
    let mut unsettled = Vec::new();
    loop {
        let rows = type_rows(
            snapshot,
            id,
            "assistant",
            lower,
            Bound::Unbounded,
            IndexOrder::Ascending,
            after.as_ref(),
            128,
        )?;
        if rows.is_empty() {
            return Ok(unsettled);
        }
        after = rows.last().map(|row| row.cursor.clone());
        for row in rows
            .iter()
            .filter(|row| has_unsettled_tool(&row.record.data))
        {
            unsettled.extend(message_info(&row.record));
        }
    }
}

fn has_unsettled_tool(data: &JsonValue) -> bool {
    let JsonValue::Object(data) = data else {
        return false;
    };
    let Some(JsonValue::Array(content)) = data.get(&"content".into()) else {
        return false;
    };
    content.iter().any(|part| {
        let JsonValue::Object(part) = part else {
            return false;
        };
        part.get(&"type".into()) == Some(&JsonValue::String("tool".into()))
            && matches!(
                part.get(&"state".into()),
                Some(JsonValue::Object(state))
                    if matches!(state.get(&"status".into()), Some(JsonValue::String(status))
                        if matches!(status.as_str(), Some("streaming" | "running")))
            )
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    SessionState,
    TeamView,
    StepLimit,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SessionState => "session-state",
            Self::TeamView => "team-view",
            Self::StepLimit => "step-limit",
        }
    }

    fn parse(value: &JsonValue) -> Option<Self> {
        match value {
            JsonValue::String(value) => match value.as_str()? {
                "session-state" => Some(Self::SessionState),
                "team-view" => Some(Self::TeamView),
                "step-limit" => Some(Self::StepLimit),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObservationState {
    pub latest: Vec<(Source, LosslessString)>,
    pub present: Vec<Source>,
}

impl ObservationState {
    pub fn text(&self, source: Source) -> Option<&LosslessString> {
        self.latest
            .iter()
            .find(|(candidate, _)| *candidate == source)
            .map(|(_, text)| text)
    }

    pub fn has(&self, source: Source) -> bool {
        self.present.contains(&source)
    }
}

/// Newest trusted text per observation source, found by paging observation-bearing
/// rows newest-first through the model-visible window instead of loading history.
pub fn observation_state(snapshot: &Snapshot, id: &session::Id) -> Result<ObservationState, Error> {
    let plan = Plan::read(snapshot, id)?;
    let lower = lower_bound(snapshot, id, plan.floor())?;
    let mut state = ObservationState::default();
    let mut before = None;
    while state.latest.len() < OBSERVATION_SOURCES {
        let upper = before.map_or(Bound::Unbounded, Bound::Excluded);
        let mut rows = Vec::new();
        let mut full = false;
        for type_ in ["system", "synthetic"] {
            let page = type_rows(
                snapshot,
                id,
                type_,
                lower,
                upper,
                IndexOrder::Descending,
                None,
                OBSERVATION_PAGE,
            )?;
            full |= page.len() == OBSERVATION_PAGE;
            rows.extend(page.into_iter().map(|row| row.record));
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.seq));
        let exhausted = !full && rows.len() <= OBSERVATION_PAGE;
        rows.truncate(OBSERVATION_PAGE);
        before = rows.last().map(|row| row.seq);
        let selected = rows
            .iter()
            .filter(|row| observation_source(&row.data).is_some())
            .filter_map(|row| {
                message_info(row).map(|message| Entry {
                    seq: row.seq,
                    message,
                })
            })
            .collect::<Vec<_>>();
        let mut visible = plan.visible(selected);
        visible.sort_by_key(|entry| std::cmp::Reverse(entry.seq));
        for entry in &visible {
            let Some((source, id_, text)) = candidate(&entry.message) else {
                continue;
            };
            if !state.present.contains(&source) {
                state.present.push(source);
            }
            if state.text(source).is_none() && trusted(snapshot, id, id_, source, text)? {
                state.latest.push((source, text.clone()));
            }
        }
        if exhausted {
            break;
        }
    }
    Ok(state)
}

fn observation_source(data: &JsonValue) -> Option<Source> {
    let JsonValue::Object(data) = data else {
        return None;
    };
    let Some(JsonValue::Object(metadata)) = data.get(&"metadata".into()) else {
        return None;
    };
    Source::parse(metadata.get(&"contextSource".into())?)
}

fn candidate(
    message: &session_message::Info,
) -> Option<(Source, &session_message::Id, &LosslessString)> {
    let (metadata, id, text, description) = match message {
        session_message::Info::System(message) => {
            (&message.metadata, &message.id, &message.text, None)
        }
        session_message::Info::Synthetic(message) => (
            &message.metadata,
            &message.id,
            &message.text,
            message.description.as_ref(),
        ),
        _ => return None,
    };
    let source = Source::parse(metadata.as_ref()?.get(&"contextSource".into())?)?;
    let team = source == Source::TeamView;
    let is_synthetic = matches!(message, session_message::Info::Synthetic(_));
    if team != is_synthetic {
        return None;
    }
    if team && description.and_then(|value| value.as_str()) != Some("TeamView update") {
        return None;
    }
    Some((source, id, text))
}

fn message_event(
    snapshot: &Snapshot,
    message: &session_message::Id,
) -> Result<Option<tables::Event>, Error> {
    let Some(suffix) = message
        .as_lossless()
        .as_str()
        .and_then(|id| id.strip_prefix("msg_"))
    else {
        return Ok(None);
    };
    snapshot.get::<EventTable>(&key(&format!("evt_{suffix}").into()))
}

fn trusted(
    snapshot: &Snapshot,
    session: &session::Id,
    message: &session_message::Id,
    source: Source,
    text: &LosslessString,
) -> Result<bool, Error> {
    let Some(event) = message_event(snapshot, message)? else {
        return Ok(false);
    };
    let JsonValue::Object(data) = &event.data else {
        return Ok(false);
    };
    Ok(event.aggregate_id == *session.as_lossless()
        && event.type_.as_str() == Some("session.context.observed.1")
        && data.get(&"source".into()) == Some(&JsonValue::String(source.as_str().into()))
        && data.get(&"text".into()) == Some(&JsonValue::String(text.clone())))
}
