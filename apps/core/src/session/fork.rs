use super::{
    info, key,
    projector::{append, random_event_id, record_error},
    store::Service,
};
use futures_util::future::{Either, select};
use std::{ops::Bound, time::Duration};
use ycoding_schema::{
    JsonPath, JsonValue, LosslessString, ObjectDecoder, ObjectEncoder, session, session_message,
    stringify_json,
};
use ycoding_store::{
    Client, Error, IndexOrder, IndexQuery, KeyPart, Write,
    resources::{Kv, KvTable, first_kv, remove_kv, set_kv},
    session::{self as tables, Event, Message, MessageTable, NewEvent, PendingTable, SessionTable},
    tuple_key,
};

pub(super) const MARKER: &str = "fork-copy:";
const PARENT: &str = "fork-parent:";
const COPY_MESSAGES: usize = 200;
const COPY_BYTES: usize = 2 * 1024 * 1024;
const COPY_WAIT: Duration = Duration::from_secs(10);
const COPY_RETRY: Duration = Duration::from_millis(250);
const COPY_RETRIES: u32 = 4;
const SETTLE_ATTEMPTS: usize = 3;
const COPYING: Error = Error::Domain {
    kind: "fork_copying",
    message: "Older messages are still being copied into a fork. Try again in a moment",
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    Context,
    Whole,
}

impl Service {
    pub async fn fork(
        &self,
        parent: &session::Id,
        boundary: Option<session_message::Id>,
    ) -> Result<session::Info, Error> {
        self.fork_ready(parent, Need::Whole).await?;
        let parent = parent.clone();
        let event_id = random_event_id()?;
        let id = session::Id::new(format!(
            "ses_{}",
            event_id
                .as_lossless()
                .as_str()
                .ok_or(Error::Rejected("invalid generated event ID"))?
                .trim_start_matches("evt_")
        ))
        .map_err(record_error)?;
        crate::exec::spawn_blocking({
            let (client, parent, boundary) =
                (self.client.clone(), parent.clone(), boundary.clone());
            move || readable_to(&client, &parent, boundary.as_ref())
        })
        .await
        .map_err(|_| Error::Rejected("checking the messages to fork stopped"))??;
        let child = id.clone();
        let info = self
            .client
            .submit(move |tx| {
                let row =
                    tx.get::<SessionTable>(&key(parent.as_lossless()))?
                        .ok_or(Error::Domain {
                            kind: "not_found",
                            message: "Session not found",
                        })?;
                let through = match &boundary {
                    Some(boundary) => {
                        let message = tx.get::<MessageTable>(&key(boundary.as_lossless()))?;
                        super::history_pruning::validate_target(&parent, message, || {
                            super::history_pruning::pruned_in(tx, &parent)
                        })?
                        .seq - 1
                    }
                    None => tx
                        .get::<tables::SequenceTable>(&key(parent.as_lossless()))?
                        .map_or(-1, |row| row.seq),
                };
                let now = chrono::Utc::now().timestamp_millis();
                append(
                    tx,
                    &NewEvent {
                        id: event_id.as_lossless().clone(),
                        aggregate_id: id.as_lossless().clone(),
                        created: now,
                        type_: "session.forked.2".into(),
                        data: ObjectEncoder::new()
                            .field("sessionID", &id)
                            .field("parentID", &parent)
                            .field("parentSeq", &(through as f64))
                            .optional("from", &boundary)
                            .finish(),
                    },
                )?;
                if let Some(binding) = row.profile_binding {
                    append(
                        tx,
                        &NewEvent {
                            id: random_event_id()?.as_lossless().clone(),
                            aggregate_id: id.as_lossless().clone(),
                            created: now,
                            type_: "session.profile.bound.1".into(),
                            data: ObjectEncoder::new()
                                .field("sessionID", &id)
                                .field("binding", binding.value())
                                .finish(),
                        },
                    )?;
                }
                info::from_row(
                    &tx.get::<SessionTable>(&key(id.as_lossless()))?
                        .ok_or(Error::Rejected("fork projection missing"))?,
                )
            })?
            .await?;
        let service = self.clone();
        let copying =
            crate::exec::spawn(async move { service.finish_copy(&child, Need::Whole).await });
        match select(copying, std::pin::pin!(crate::exec::sleep(COPY_WAIT))).await {
            Either::Left((copied, _)) => {
                if let Ok(Err(error)) = copied {
                    tracing::warn!(%error, "copying older messages into a fork is delayed");
                }
            }
            Either::Right(((), copying)) => copying.detach(),
        }
        Ok(info)
    }

    pub async fn fork_ready(&self, session: &session::Id, need: Need) -> Result<(), Error> {
        let name = marker_key(session);
        if self
            .client
            .snapshot()?
            .get::<KvTable>(&key(&name))?
            .is_none()
        {
            return Ok(());
        }
        if need == Need::Context {
            return self.finish_copy(session, need).await;
        }
        let copying = std::pin::pin!(self.finish_copy(session, need));
        match select(copying, std::pin::pin!(crate::exec::sleep(COPY_WAIT))).await {
            Either::Left((copied, _)) => copied,
            Either::Right(_) => {
                self.pipeline.maintain_transcripts();
                Err(COPYING)
            }
        }
    }

    async fn finish_copy(&self, child: &session::Id, need: Need) -> Result<(), Error> {
        copy_until(&self.client, child, need)
            .await
            .map_err(|error| {
                if is_pressure(&error) {
                    self.pipeline.maintain_transcripts();
                }
                match error {
                    Error::QueueFull | Error::SnapshotLimit | Error::StorageBudgetExceeded => {
                        COPYING
                    }
                    error => error,
                }
            })
    }

    pub(super) async fn forks_ready(&self, parent: &session::Id) -> Result<(), Error> {
        let started = std::time::Instant::now();
        while started.elapsed() < COPY_WAIT {
            let prefix = parent_prefix(parent.as_lossless());
            let child = self
                .client
                .submit(move |tx| first_kv(tx, &prefix)?.map(|row| child_of(&row)).transpose())?
                .await?;
            let Some(child) = child else {
                return Ok(());
            };
            self.fork_ready(&child, Need::Whole).await?;
        }
        Err(COPYING)
    }
}

async fn copy_until(client: &Client, child: &session::Id, need: Need) -> Result<(), Error> {
    let turns = super::step_boundary::fork_copies(client);
    let mut failures = 0;
    loop {
        let step = {
            let _turn = turns.boundary_guard(child).await;
            advance(client, child, need).await
        };
        match step {
            Ok(Step::More) => failures = 0,
            Ok(Step::Settle) => settle(client, child).await?,
            Ok(Step::Done) => return Ok(()),
            Err(error) if is_pressure(&error) && failures < COPY_RETRIES => {
                crate::exec::sleep(COPY_RETRY * (1 << failures)).await;
                failures += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

async fn advance(client: &Client, child: &session::Id, need: Need) -> Result<Step, Error> {
    let name = marker_key(child);
    client
        .submit_background(move |tx| match tx.get::<KvTable>(&key(&name))? {
            Some(row) => {
                let marker = marker(&row)?;
                if need == Need::Context && marker.settled {
                    return Ok(Step::Done);
                }
                copy_older(tx, marker)
            }
            None => Ok(Step::Done),
        })?
        .await
}

fn is_pressure(error: &Error) -> bool {
    matches!(
        error,
        Error::QueueFull | Error::SnapshotLimit | Error::StorageBudgetExceeded | Error::DiskFull
    )
}

enum Step {
    More,
    Settle,
    Done,
}

pub(super) async fn settle(client: &Client, child: &session::Id) -> Result<(), Error> {
    for _ in 0..SETTLE_ATTEMPTS {
        let (reader, session) = (client.clone(), child.clone());
        let folded = crate::exec::spawn_blocking(move || {
            super::instruction_state::fold_snapshot(&reader.snapshot()?, &session)
        })
        .await
        .map_err(|_| Error::Closed)??;
        let session = child.clone();
        let settled = client
            .submit_background(move |tx| {
                let Some(row) = tx.get::<KvTable>(&key(&marker_key(&session)))? else {
                    return Ok(true);
                };
                let mut marker = marker(&row)?;
                if marker.settled || !context_copied(tx, &marker)? {
                    return Ok(true);
                }
                if !super::instruction_state::store_folded(tx, &session, folded)? {
                    return Ok(false);
                }
                settle_notices(tx, &session)?;
                marker.settled = true;
                if message_before(tx, &marker.parent, marker.before)?.is_some() {
                    put_marker(tx, &marker)?;
                } else {
                    remove_marker(tx, &marker)?;
                }
                Ok(true)
            })?
            .await?;
        if settled {
            return Ok(());
        }
    }
    Err(COPYING)
}

pub(super) fn marker_key(child: &session::Id) -> LosslessString {
    LosslessString::from_utf16(
        MARKER
            .encode_utf16()
            .chain(child.as_lossless().code_units())
            .collect(),
    )
}

pub(super) fn parent_prefix(parent: &LosslessString) -> LosslessString {
    format!(
        "{PARENT}{}:",
        stringify_json(&JsonValue::String(parent.clone()))
    )
    .into()
}

fn parent_key(marker: &Marker) -> LosslessString {
    LosslessString::from_utf16(
        parent_prefix(marker.parent.as_lossless())
            .code_units()
            .chain(marker.child.as_lossless().code_units())
            .collect(),
    )
}

struct Marker {
    child: session::Id,
    parent: session::Id,
    before: i64,
    context: Option<i64>,
    settled: bool,
    created: i64,
}

fn put_marker(tx: &mut Write<'_>, marker: &Marker) -> Result<(), Error> {
    let value = ObjectEncoder::new()
        .field("sessionID", &marker.child)
        .field("parentID", &marker.parent)
        .field("before", &(marker.before as f64))
        .optional("context", &marker.context.map(|seq| seq as f64))
        .field("settled", &marker.settled)
        .field("created", &(marker.created as f64))
        .finish();
    set_kv(
        tx,
        &marker_key(&marker.child),
        &tables::Document::new(value)?,
        marker.created,
    )
}

fn remove_marker(tx: &mut Write<'_>, marker: &Marker) -> Result<(), Error> {
    remove_kv(tx, &parent_key(marker))?;
    remove_kv(tx, &marker_key(&marker.child)).map(drop)
}

fn marker(row: &Kv) -> Result<Marker, Error> {
    let path = JsonPath::default();
    let object = ObjectDecoder::new(row.value.value(), &path).map_err(record_error)?;
    let number = |name| object.field::<f64>(name).map_err(record_error);
    Ok(Marker {
        child: object.field("sessionID").map_err(record_error)?,
        parent: object.field("parentID").map_err(record_error)?,
        before: number("before")? as i64,
        context: object
            .optional::<f64>("context")
            .map_err(record_error)?
            .map(|seq| seq as i64),
        settled: object.field("settled").map_err(record_error)?,
        created: number("created")? as i64,
    })
}

fn child_of(row: &Kv) -> Result<session::Id, Error> {
    let JsonValue::String(child) = row.value.value() else {
        return Err(Error::Rejected("fork copy has no child"));
    };
    session::Id::new(child.clone()).map_err(record_error)
}

pub(super) fn reject_while_copying(
    tx: &mut Write<'_>,
    session: &LosslessString,
) -> Result<(), Error> {
    let id = session::Id::new(session.clone()).map_err(record_error)?;
    if tx.get::<KvTable>(&key(&marker_key(&id)))?.is_some()
        || first_kv(tx, &parent_prefix(session))?.is_some()
    {
        return Err(COPYING);
    }
    Ok(())
}

pub(super) fn forget(tx: &mut Write<'_>, session: &session::Id) -> Result<(), Error> {
    if first_kv(tx, &parent_prefix(session.as_lossless()))?.is_some() {
        return Err(COPYING);
    }
    let Some(row) = tx.get::<KvTable>(&key(&marker_key(session)))? else {
        return Ok(());
    };
    remove_marker(tx, &marker(&row)?)
}

pub(super) enum Resumed {
    Idle,
    More,
    Settle(session::Id),
}

pub(super) fn resume(tx: &mut Write<'_>) -> Result<Resumed, Error> {
    let Some(row) = first_kv(tx, &MARKER.into())? else {
        return Ok(Resumed::Idle);
    };
    let marker = marker(&row)?;
    let child = marker.child.clone();
    Ok(match copy_older(tx, marker)? {
        Step::Settle => Resumed::Settle(child),
        Step::More | Step::Done => Resumed::More,
    })
}

fn copy_older(tx: &mut Write<'_>, mut marker: Marker) -> Result<Step, Error> {
    let present = |tx: &mut Write<'_>, id: &session::Id| {
        Ok::<_, Error>(tx.get::<SessionTable>(&key(id.as_lossless()))?.is_some())
    };
    if !present(tx, &marker.child)? || !present(tx, &marker.parent)? {
        remove_marker(tx, &marker)?;
        return Ok(Step::Done);
    }
    if !marker.settled && context_copied(tx, &marker)? {
        return Ok(Step::Settle);
    }
    if copy_batch(tx, &mut marker)? {
        put_marker(tx, &marker)?;
        return Ok(Step::More);
    }
    remove_marker(tx, &marker)?;
    Ok(Step::Done)
}

fn copy_batch(tx: &mut Write<'_>, marker: &mut Marker) -> Result<bool, Error> {
    let mut rows = 0;
    let mut bytes = 0;
    while rows < COPY_MESSAGES
        && bytes < COPY_BYTES
        && let Some((seq, message)) = message_before(tx, &marker.parent, marker.before)?
    {
        marker.before = seq;
        rows += 1;
        if marker.context == Some(seq) {
            continue;
        }
        if let Some(message) = message {
            bytes += stringify_json(&message.data).len();
            copy(tx, &marker.parent, &marker.child, marker.created, message)?;
        }
    }
    if !marker.settled && context_copied(tx, marker)? {
        match super::instruction_state::current(tx, &marker.child) {
            Ok(state) => {
                if let Some(state) = state {
                    tables::InstructionStateTable::put(tx, &state)?;
                }
                settle_notices(tx, &marker.child)?;
                marker.settled = true;
            }
            Err(error) if super::instruction_state::is_long(&error) => return Ok(true),
            Err(error) => return Err(error),
        }
    }
    Ok(message_before(tx, &marker.parent, marker.before)?.is_some())
}

fn context_copied(tx: &mut Write<'_>, marker: &Marker) -> Result<bool, Error> {
    Ok(marker.context.is_some_and(|seq| marker.before <= seq)
        || message_before(tx, &marker.parent, marker.before)?.is_none())
}

fn settle_notices(tx: &mut Write<'_>, child: &session::Id) -> Result<(), Error> {
    if super::transcript::prepare_notices(tx, child)? {
        return Ok(());
    }
    super::transcript::epoch(
        tx,
        child.as_lossless(),
        super::instruction_state::EMPTY_FORK_EPOCH,
    )
}

fn message_before(
    tx: &mut Write<'_>,
    session: &session::Id,
    before: i64,
) -> Result<Option<(i64, Option<Message>)>, Error> {
    let upper = tuple_key(&[KeyPart::String(session.as_lossless()), KeyPart::I64(before)]);
    let prefix = key(session.as_lossless());
    let Some((cursor, message)) = tx
        .index_range_each::<MessageTable>(
            "session_message_session_seq_idx",
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Excluded(&upper),
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
    else {
        return Ok(None);
    };
    let seq = super::transcript::sequence(&cursor.logical_key)
        .ok_or(Error::Incompatible("invalid message sequence index"))?;
    let message = message.inspect_err(|_| {
        crate::skip::report(
            "fork",
            &crate::skip::item(&cursor.primary_key),
            crate::skip::UNREADABLE,
        )
    });
    Ok(Some((seq, message.ok())))
}

fn copy(
    tx: &mut Write<'_>,
    parent: &session::Id,
    child: &session::Id,
    created: i64,
    mut message: Message,
) -> Result<Option<LosslessString>, Error> {
    if message.type_.as_str() == Some("compaction")
        && !matches!(
            super::read_json::field(&message.data, &["status"])
                .and_then(super::read_json::text)
                .and_then(LosslessString::as_str),
            Some("completed" | "failed")
        )
    {
        return Ok(None);
    }
    let old_id = message.id;
    let pending = tx.get::<PendingTable>(&key(&old_id))?;
    let new_id = session_message::Id::from_event(&random_event_id()?);
    message.id = new_id.as_lossless().clone();
    message.session_id = child.as_lossless().clone();
    MessageTable::insert(tx, &message)?;
    if message.type_.as_str() == Some("assistant") {
        let from = (parent.as_lossless(), &old_id);
        let to = (child.as_lossless(), &message.id);
        let revision = tx
            .get::<tables::ContextStateTable>(&key(child.as_lossless()))?
            .map_or(0, |state| state.revision);
        ycoding_store::resources::copy_state_links(tx, from, to, revision)?;
        ycoding_store::session::prepared::copy_accounts(tx, from, to)?;
    }
    if message.type_.as_str() == Some("skill") {
        let old_message_id = session_message::Id::new(old_id).map_err(record_error)?;
        let parent_key = super::skill::automatic_key(parent, &old_message_id);
        if let Some(origin) = tx.get::<KvTable>(&key(&parent_key))? {
            let child_key = super::skill::automatic_key(child, &new_id);
            set_kv(tx, &child_key, &origin.value, created)?;
        }
    }
    if let Some(mut pending) =
        pending.filter(|pending| pending.type_.as_str() != Some("compaction"))
    {
        pending.id = message.id.clone();
        pending.session_id = child.as_lossless().clone();
        PendingTable::insert(tx, &pending)?;
    }
    Ok(Some(message.id))
}

pub(crate) fn apply(
    tx: &mut Write<'_>,
    event: &Event,
    object: &ObjectDecoder<'_>,
) -> Result<(), Error> {
    let parent: session::Id = object.field("parentID").map_err(record_error)?;
    let from: Option<session_message::Id> = object.optional("from").map_err(record_error)?;
    let parent_seq: f64 = object.field("parentSeq").map_err(record_error)?;
    if tx.get::<KvTable>(&key(&marker_key(&parent)))?.is_some() {
        return Err(COPYING);
    }
    super::revert::reject_while_finishing(tx, parent.as_lossless())?;
    let mut row = tx
        .get::<SessionTable>(&key(parent.as_lossless()))?
        .ok_or(Error::Domain {
            kind: "not_found",
            message: "Fork parent Session not found",
        })?;
    let upper = match from.as_ref() {
        Some(id) => {
            let message = tx.get::<MessageTable>(&key(id.as_lossless()))?;
            let message = super::history_pruning::validate_target(&parent, message, || {
                super::history_pruning::pruned_in(tx, &parent)
            })?;
            Some(message.seq)
        }
        None => None,
    };
    let checkpoint =
        super::history_pruning::checkpoint_before(tx, &parent, upper.unwrap_or(i64::MAX))?;
    row.id = event.aggregate_id.clone();
    row.parent_id = None;
    row.fork_session_id = Some(parent.as_lossless().clone());
    row.fork_message_id = from.map(|id| id.as_lossless().clone());
    row.fork_seq = Some(parent_seq as i64);
    row.title = title(&row.title);
    row.permission = info::from_row(&row)?
        .permission_ceiling
        .as_ref()
        .map(tables::Document::from_domain)
        .transpose()?;
    row.daybreak = None;
    row.origin = None;
    row.profile_binding = None;
    row.revert = None;
    row.autonomy = None;
    row.autonomy_revision = 0;
    row.orchestration_revision = 0;
    row.cost = 0.0;
    row.tokens_input = 0;
    row.tokens_output = 0;
    row.tokens_reasoning = 0;
    row.tokens_cache_read = 0;
    row.tokens_cache_write = 0;
    row.time_created = event.created;
    row.time_updated = event.created;
    row.time_active = None;
    row.time_archived = None;
    row.time_removed = None;
    row.time_pinned = None;
    row.time_suspended = None;
    SessionTable::insert(tx, &row)?;
    let child = session::Id::new(event.aggregate_id.clone()).map_err(record_error)?;
    let boundary = match &checkpoint {
        Some(checkpoint) => match tx.get::<MessageTable>(&key(&checkpoint.boundary_id))? {
            Some(message) => copy(tx, &parent, &child, event.created, message)?,
            None => Some(checkpoint.boundary_id.clone()),
        },
        None => None,
    };
    tables::reserve_sequence(tx, &event.aggregate_id, parent_seq as i64)?;
    super::history_pruning::adopt(
        tx,
        &event.aggregate_id,
        event,
        0,
        checkpoint.as_ref().zip(boundary.as_ref()),
    )?;
    let mut marker = Marker {
        child,
        parent,
        before: upper.unwrap_or(i64::MAX),
        context: checkpoint.as_ref().map(|checkpoint| checkpoint.through),
        settled: false,
        created: event.created,
    };
    if copy_batch(tx, &mut marker)? {
        let child = JsonValue::String(marker.child.as_lossless().clone());
        set_kv(
            tx,
            &parent_key(&marker),
            &tables::Document::new(child)?,
            event.created,
        )?;
        put_marker(tx, &marker)?;
    }
    Ok(())
}

const UNREADABLE: &str = "forking here needs a message that can't be read (it is still stored); fork before an earlier message";

fn readable_to(
    client: &Client,
    parent: &session::Id,
    boundary: Option<&session_message::Id>,
) -> Result<(), Error> {
    let upper = match boundary {
        Some(id) => match client
            .snapshot()?
            .get::<MessageTable>(&key(id.as_lossless()))
        {
            Ok(Some(message)) => Bound::Excluded(message.seq),
            Ok(None) => return Ok(()),
            Err(error) if error.stops_start() => return Err(error),
            Err(_) => return Err(Error::Rejected(UNREADABLE)),
        },
        None => Bound::Unbounded,
    };
    if super::history::read_each(
        client,
        parent.as_lossless(),
        Bound::Unbounded,
        upper,
        |_, _| {},
    )? {
        return Ok(());
    }
    Err(Error::Rejected(UNREADABLE))
}

fn title(value: &LosslessString) -> LosslessString {
    if let Some(value) = value.as_str()
        && let Some((base, number)) = value
            .strip_suffix(')')
            .and_then(|value| value.rsplit_once(" (fork #"))
        && !base.is_empty()
        && !base.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        && !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(number) = number.parse::<u64>()
        && let Some(next) = number.checked_add(1)
    {
        return format!("{base} (fork #{next})").into();
    }
    LosslessString::from_utf16(
        value
            .code_units()
            .chain(" (fork #1)".encode_utf16())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;
    use ycoding_schema::parse_json;
    use ycoding_store::TableSpec;

    const PARENT: &str = "ses_one";

    fn id(value: &str) -> session::Id {
        session::Id::new(value).unwrap()
    }

    fn waiting(client: &Client, child: &str) -> Option<(i64, bool)> {
        client
            .snapshot()
            .unwrap()
            .get::<KvTable>(&key(&marker_key(&id(child))))
            .unwrap()
            .map(|row| marker(&row).unwrap())
            .map(|marker| (marker.before, marker.settled))
    }

    async fn child(client: &Client, name: &'static str, before: i64) {
        client
            .submit(move |tx| {
                let mut row = test_support::record(name);
                row.fork_session_id = Some(PARENT.into());
                row.fork_seq = Some(3);
                SessionTable::insert(tx, &row)?;
                let marker = Marker {
                    child: id(name),
                    parent: id(PARENT),
                    before,
                    context: Some(2),
                    settled: false,
                    created: 1,
                };
                put_marker(tx, &marker)?;
                let owner = JsonValue::String(name.into());
                set_kv(tx, &parent_key(&marker), &tables::Document::new(owner)?, 1)
            })
            .unwrap()
            .await
            .unwrap();
    }

    #[compio::test]
    async fn preparing_one_fork_never_marks_another_one_that_moved_ahead_of_it() {
        let store = test_support::store();
        let client = store.client();
        client
            .submit(|tx| {
                tables::reserve_sequence(tx, &PARENT.into(), 3)?;
                for seq in 1..=3 {
                    MessageTable::insert(
                        tx,
                        &Message {
                            id: format!("msg_{seq}").into(),
                            session_id: PARENT.into(),
                            type_: "user".into(),
                            seq,
                            time_created: 1,
                            time_updated: 1,
                            data: parse_json(r#"{"text":"hello","time":{"created":1}}"#).unwrap(),
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap()
            .await
            .unwrap();
        child(&client, "ses_later", 2).await;
        let Resumed::Settle(chosen) = client.submit(resume).unwrap().await.unwrap() else {
            panic!("the copied fork needs its instructions prepared");
        };
        assert_eq!(chosen, id("ses_later"));

        child(&client, "ses_early", i64::MAX).await;
        let marked = key(&marker_key(&chosen));
        let (enter, entered) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = std::sync::Mutex::new(Some(released));
        let observation = client.observe_projections(move |_, keys, _, _| {
            if keys
                .iter()
                .any(|(table, primary)| *table == KvTable::NAME && *primary == marked)
                && let Some(released) = released.lock().unwrap().take()
            {
                enter.send(()).unwrap();
                let _ = released.recv_timeout(std::time::Duration::from_secs(20));
            }
            true
        });
        let mut lost = Box::pin(settle(&client, &chosen));
        let started = std::time::Instant::now();
        while entered.try_recv().is_err() {
            assert!(futures_util::poll!(lost.as_mut()).is_pending());
            assert!(started.elapsed() < std::time::Duration::from_secs(20));
            crate::exec::sleep(std::time::Duration::from_millis(1)).await;
        }
        assert_eq!(waiting(&client, "ses_later"), Some((2, true)));
        drop(lost);
        release.send(()).unwrap();
        drop(observation);
        settle(&client, &chosen).await.unwrap();
        assert_eq!(waiting(&client, "ses_later"), Some((2, true)));
        assert_eq!(waiting(&client, "ses_early"), Some((i64::MAX, false)));

        settle(&client, &id("ses_early")).await.unwrap();
        assert_eq!(waiting(&client, "ses_early"), Some((i64::MAX, false)));
    }
}
