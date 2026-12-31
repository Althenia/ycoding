use super::{
    key,
    projector::{append, random_event_id},
    store::Service,
};
use ycoding_schema::{LosslessString, ObjectEncoder, session};
use ycoding_store::{
    Error,
    session::{NewEvent, SessionTable},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Archive,
    RemoveFromWorkspace,
    Unarchive,
    Pin,
    Unpin,
    Rename(LosslessString),
    Daybreak(Option<ycoding_schema::model::Daybreak>),
}

pub const TITLE_MAX_CHARS: usize = 120;

pub fn untitled(title: &LosslessString) -> bool {
    title.code_units().next().is_none()
        || title
            .as_str()
            .and_then(|title| title.strip_prefix("New session - "))
            .is_some_and(|stamp| {
                let shape = b"dddd-dd-ddTdd:dd:dd.dddZ";
                stamp.len() == shape.len()
                    && stamp
                        .bytes()
                        .zip(shape)
                        .all(|(found, &expected)| match expected {
                            b'd' => found.is_ascii_digit(),
                            _ => found == expected,
                        })
            })
}

pub fn valid_title(title: &LosslessString) -> bool {
    let units = title.code_units().collect::<Vec<_>>();
    let edge = |unit: Option<&u16>| {
        unit.is_none_or(|unit| crate::process::guardrails::is_whitespace(*unit))
    };
    !units
        .iter()
        .any(|unit| matches!(unit, 0x00..=0x1f | 0x7f..=0x9f | 0x202a..=0x202e | 0x2066..=0x2069))
        && !edge(units.first())
        && !edge(units.last())
        && char::decode_utf16(units).count() <= TITLE_MAX_CHARS
}

pub(crate) fn control_fields(
    snapshot: &ycoding_store::Snapshot,
    id: &session::Id,
    row: &ycoding_store::session::Session,
) -> Result<ObjectEncoder, super::autonomy::Error> {
    let modes = super::autonomy::effective_in(snapshot, id)?;
    let (reviews, _) = super::review_fold::family_open(snapshot, id.as_lossless())?;
    let pending = ycoding_store::session::collection::pending_kind(snapshot, id.as_lossless())?;
    Ok(ObjectEncoder::new()
        .field("sessionID", id)
        .field("title", &row.title)
        .field("pinned", &row.time_pinned.is_some())
        .field("archived", &row.time_archived.is_some())
        .optional("archivedAt", &row.time_archived.map(|at| at as f64))
        .field("suspended", &row.time_suspended.is_some())
        .field("revert", &row.revert.is_some())
        .field("pendingInput", &pending.is_some())
        .field("openReviews", &(reviews as f64))
        .optional("agent", &row.agent)
        .field("permissions", modes.permissions.as_str())
        .field("guardrails", modes.guardrails.as_str())
        .field("answers", modes.answers.as_str())
        .field("execution", modes.execution.as_str())
        .field("defer", &modes.deferred))
}

pub(super) fn workspace_removal(
    id: &session::Id,
    event_id: LosslessString,
    created: i64,
) -> NewEvent {
    NewEvent {
        id: event_id,
        aggregate_id: id.as_lossless().clone(),
        created,
        type_: "session.archived.2".into(),
        data: ObjectEncoder::new()
            .field("sessionID", id)
            .field("removed", &true)
            .finish(),
    }
}

impl Service {
    pub async fn change(&self, id: &session::Id, change: Change) -> Result<bool, Error> {
        self.change_when(id, change, |_| true).await
    }

    pub(crate) async fn change_current(
        &self,
        id: &session::Id,
        change: Change,
        expected_title: Option<LosslessString>,
        expected_pin: Option<i64>,
        cancellation: crate::tools::code_mode::Cancellation,
    ) -> Result<bool, Error> {
        self.change_when(id, change, move |row| {
            !cancellation.is_cancelled()
                && row.parent_id.is_none()
                && row.time_archived.is_none()
                && match expected_title {
                    Some(title) => title == row.title,
                    None => expected_pin == row.time_pinned,
                }
        })
        .await
    }

    async fn change_when(
        &self,
        id: &session::Id,
        change: Change,
        current: impl FnOnce(&ycoding_store::session::Session) -> bool + Send + 'static,
    ) -> Result<bool, Error> {
        const DUPLICATE_PIN: &str = "Session already pinned";
        let event_id = random_event_id()?.as_lossless().clone();
        let created = chrono::Utc::now().timestamp_millis();
        let id = id.clone();
        let result = self
            .client
            .submit(move |tx| {
                let Some(row) = tx.get::<SessionTable>(&key(id.as_lossless()))? else {
                    return Ok(false);
                };
                if !current(&row) {
                    return Ok(false);
                }
                let (type_, data) = match &change {
                    Change::Archive if row.time_archived.is_none() => ("session.archived.2", None),
                    Change::RemoveFromWorkspace if row.time_removed.is_none() => {
                        append(tx, &workspace_removal(&id, event_id, created))?;
                        return Ok(true);
                    }
                    Change::Unarchive
                        if row.time_archived.is_some() || row.time_removed.is_some() =>
                    {
                        ("session.unarchived.2", None)
                    }
                    Change::Pin if row.time_pinned.is_some() => {
                        return Err(Error::Rejected(DUPLICATE_PIN));
                    }
                    Change::Pin => ("session.pinned.1", None),
                    Change::Unpin if row.time_pinned.is_some() => ("session.unpinned.1", None),
                    Change::Rename(title) => ("session.renamed.1", Some(title)),
                    Change::Daybreak(_) => ("session.daybreak.set.1", None),
                    _ => return Ok(true),
                };
                let encoder = ObjectEncoder::new().field("sessionID", &id);
                append(
                    tx,
                    &NewEvent {
                        id: event_id,
                        aggregate_id: id.as_lossless().clone(),
                        created,
                        type_: type_.into(),
                        data: match data {
                            Some(title) => encoder.field("title", title).finish(),
                            None => match &change {
                                Change::Daybreak(daybreak) => {
                                    encoder.optional("daybreak", daybreak).finish()
                                }
                                _ => encoder.finish(),
                            },
                        },
                    },
                )?;
                Ok(true)
            })?
            .await;
        match result {
            Err(Error::Rejected(DUPLICATE_PIN)) => Ok(true),
            result => result,
        }
    }
}
