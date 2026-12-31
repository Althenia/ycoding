use super::{
    Message, MessageTable,
    codec::{key, table},
    diagnostics::{Skill, SkillTable, tool_activations},
};
use crate::{Error, KeyPart, TableDeclaration, TableSpec, Write, resources::Request, tuple_key};
use std::{collections::BTreeSet, ops::Bound};
use ycoding_schema::{DomainEncode, JsonValue, LosslessString, session_message::Info, skill};

pub const TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<WinnerTable>(),
    TableDeclaration::of::<BarrierTable>(),
    TableDeclaration::of::<AccountTable>(),
    TableDeclaration::of::<ResetTable>(),
];

table!(WinnerTable, Winner, "session_skill_winner", {
    owner: LosslessString, skill: LosslessString, first: i64, ordinal: i64,
    holder: LosslessString, name: LosslessString, content: LosslessString, source: LosslessString,
    declarations: Option<JsonValue>, changed: i64, inactive: Option<LosslessString>
}, r, winner_key(&r.owner, &r.skill), &[], index, {
    let _ = (index, r); Err(Error::UnregisteredIndex)
}, Ok::<_, Error>(()), tx, { let _ = tx; });

table!(BarrierTable, Barrier, "session_skill_barrier", {
    owner: LosslessString, seq: i64, kind: i64, boundary: i64, revision: Option<i64>, holder: LosslessString
}, r, tuple_key(&[KeyPart::String(&r.owner), KeyPart::I64(r.seq)]), &[], index, {
    let _ = (index, r); Err(Error::UnregisteredIndex)
}, Ok::<_, Error>(()), tx, { let _ = tx; });

table!(AccountTable, Account, "session_request_account", {
    owner: LosslessString, digest: LosslessString, assistant: LosslessString, count: i64
}, r, tuple_key(&[KeyPart::String(&r.owner), KeyPart::String(&r.digest), KeyPart::String(&r.assistant)]), &[], index, {
    let _ = (index, r); Err(Error::UnregisteredIndex)
}, super::codec::check(r.count > 0, "session_request_account_count"), tx, { let _ = tx; });

const INVALID: Error = Error::Incompatible("inconsistent skill status projection");

fn winner_key(owner: &LosslessString, skill: &LosslessString) -> Vec<u8> {
    tuple_key(&[KeyPart::String(owner), KeyPart::String(skill)])
}

pub(crate) fn prefix(
    owner: &LosslessString,
    kind: i64,
    skill: &LosslessString,
) -> (Vec<u8>, Vec<u8>) {
    let start = tuple_key(&[
        KeyPart::String(owner),
        KeyPart::I64(kind),
        KeyPart::String(skill),
    ]);
    let mut end = start.clone();
    end.push(u8::MAX);
    (start, end)
}

impl Winner {
    pub(crate) fn resolve(
        first: &Skill,
        last: &Skill,
        change: Option<Skill>,
        row: &Message,
    ) -> Result<Self, Error> {
        let id = last.skill.clone().ok_or(INVALID)?;
        if row.session_id != last.owner || row.seq != last.seq || row.id != last.holder {
            return Err(INVALID);
        }
        let (name, content, source, conflicts) = match row.info()? {
            Info::Skill(info) if info.skill == id => {
                (info.name, info.text, "reference", info.conflicts)
            }
            Info::Assistant(info) => {
                let active = info
                    .content
                    .iter()
                    .flat_map(tool_activations)
                    .rev()
                    .find(|a| !a.already_active && a.id == id)
                    .ok_or(INVALID)?;
                (active.name, active.output, "tool", active.conflicts)
            }
            _ => return Err(INVALID),
        };
        let mut winner = Self {
            owner: last.owner.clone(),
            skill: id,
            first: first.seq,
            ordinal: first.ordinal,
            holder: last.holder.clone(),
            name,
            content,
            source: source.into(),
            declarations: conflicts.map(|c: skill::Conflicts| c.encode()),
            changed: last.seq,
            inactive: None,
        };
        if let Some(change) = change
            && change.seq >= last.seq
        {
            winner.changed = change.seq;
            winner.inactive = Some(change.reason.ok_or(INVALID)?);
        }
        Ok(winner)
    }
}

impl Barrier {
    pub(crate) fn from_skill(row: &Skill) -> Option<Self> {
        row.skill.is_none().then(|| Self {
            owner: row.owner.clone(),
            seq: row.seq,
            kind: row.kind,
            boundary: row.boundary,
            revision: row.revision,
            holder: row.holder.clone(),
        })
    }
}

pub(super) fn changed(
    tx: &mut Write<'_>,
    before: &[Skill],
    after: &[Skill],
    new: Option<&Message>,
) -> Result<(), Error> {
    let prior = before.iter().find_map(Barrier::from_skill);
    let next = after.iter().find_map(Barrier::from_skill);
    if prior != next {
        if let Some(prior) = prior {
            tx.delete::<BarrierTable>(&BarrierTable::primary_key(&prior))?;
        }
        if let Some(next) = next {
            BarrierTable::put(tx, &next)?;
        }
    }
    let affected = before
        .iter()
        .chain(after)
        .filter_map(|row| row.skill.as_ref().map(|id| (&row.owner, id)))
        .collect::<BTreeSet<_>>();
    for (owner, id) in affected {
        let (start, end) = prefix(owner, Skill::ACTIVATION, id);
        let Some(first) = tx
            .scan::<SkillTable>(Bound::Included(&start), Bound::Excluded(&end), 1)?
            .pop()
        else {
            tx.delete::<WinnerTable>(&winner_key(owner, id))?;
            continue;
        };
        let last = tx.last::<SkillTable>(&start, &end)?.ok_or(INVALID)?;
        let (start, end) = prefix(owner, Skill::DEACTIVATION, id);
        let change = tx.last::<SkillTable>(&start, &end)?;
        let previous;
        let row = match new {
            Some(row) if row.id == last.holder => row,
            _ => {
                previous = tx.get::<MessageTable>(&key(&last.holder))?.ok_or(INVALID)?;
                &previous
            }
        };
        let winner = Winner::resolve(&first, &last, change, row)?;
        if tx
            .get::<WinnerTable>(&WinnerTable::primary_key(&winner))?
            .as_ref()
            != Some(&winner)
        {
            WinnerTable::put(tx, &winner)?;
        }
    }
    Ok(())
}

impl Account {
    pub(crate) fn from_request(row: &Request) -> Option<Self> {
        Some(Self {
            owner: row.session_id.clone(),
            digest: row.connection_identity_digest.clone()?,
            assistant: row.assistant_message_id.clone()?,
            count: 1,
        })
    }
}

pub(crate) fn accounts(
    tx: &mut Write<'_>,
    old: Option<&Request>,
    new: Option<&Request>,
) -> Result<(), Error> {
    let old = old.and_then(Account::from_request);
    let new = new.and_then(Account::from_request);
    if old == new {
        return Ok(());
    }
    if let Some(row) = old {
        let key = AccountTable::primary_key(&row);
        let mut prev = tx
            .get::<AccountTable>(&key)?
            .ok_or(Error::Incompatible("missing provider account reference"))?;
        prev.count -= 1;
        if prev.count == 0 {
            tx.delete::<AccountTable>(&key)?;
        } else {
            AccountTable::put(tx, &prev)?;
        }
    }
    if let Some(mut row) = new {
        if let Some(prior) = tx.get::<AccountTable>(&AccountTable::primary_key(&row))? {
            row.count = prior
                .count
                .checked_add(1)
                .ok_or(Error::Incompatible("provider account count overflow"))?;
        }
        AccountTable::put(tx, &row)?;
    }
    Ok(())
}

pub fn copy_accounts(
    tx: &mut Write<'_>,
    source: (&LosslessString, &LosslessString),
    target: (&LosslessString, &LosslessString),
) -> Result<(), Error> {
    if !tx.registered::<AccountTable>() {
        return Ok(());
    }
    let prefix = tuple_key(&[KeyPart::String(source.0)]);
    let mut end = prefix.clone();
    end.push(u8::MAX);
    let mut lower = prefix;
    while let Some(row) = tx
        .scan::<AccountTable>(
            std::ops::Bound::Included(lower.as_slice()),
            std::ops::Bound::Excluded(end.as_slice()),
            1,
        )?
        .pop()
    {
        let copied = tuple_key(&[
            KeyPart::String(source.0),
            KeyPart::String(&row.digest),
            KeyPart::String(source.1),
        ]);
        if tx.get::<AccountTable>(&copied)?.is_some() {
            AccountTable::put(
                tx,
                &Account {
                    owner: target.0.clone(),
                    digest: row.digest.clone(),
                    assistant: target.1.clone(),
                    count: 1,
                },
            )?;
        }
        lower = tuple_key(&[KeyPart::String(source.0), KeyPart::String(&row.digest)]);
        lower.push(u8::MAX);
    }
    Ok(())
}

const COMPACTION_REQUEST: i64 = 0;
const ENDED_JOB: i64 = 1;
const EVENT_V1: i64 = 2;
const EVENT_V2: i64 = 3;

table!(ResetTable, Reset, "session_request_reset", {
    owner: LosslessString, kind: i64, id: LosslessString, position: i64
}, r, if r.kind >= EVENT_V1 {
    tuple_key(&[KeyPart::String(&r.owner), KeyPart::I64(r.kind), KeyPart::String(&r.id), KeyPart::I64(r.position)])
} else {
    tuple_key(&[KeyPart::String(&r.owner), KeyPart::I64(r.kind), KeyPart::I64(r.position), KeyPart::String(&r.id)])
}, &[], index, { let _ = (index, r); Err(Error::UnregisteredIndex) }, Ok::<_, Error>(()), tx, { let _ = tx; });

impl Reset {
    pub(crate) fn project<T: TableSpec>(row: &T::Record) -> Option<Self> {
        let value = row as &dyn std::any::Any;
        if let Some(request) = value.downcast_ref::<Request>() {
            return (request.source.as_str() == Some("compaction")).then(|| Self {
                owner: request.session_id.clone(),
                kind: COMPACTION_REQUEST,
                id: request.id.clone(),
                position: request.request,
            });
        }
        if let Some(job) = value.downcast_ref::<super::Job>() {
            if job.status.as_str() != Some("ended") || job.lease_expires_at.is_some() {
                return None;
            }
            return Some(Self {
                owner: job.session_id.clone(),
                kind: ENDED_JOB,
                id: job.id.clone(),
                position: job.time_ended?,
            });
        }
        let event = value.downcast_ref::<super::Event>()?;
        let kind = match event.type_.as_str()? {
            "session.provider.request.recorded.1" => EVENT_V1,
            "session.provider.request.recorded.2" | "session.provider.request.recorded.3" => {
                EVENT_V2
            }
            _ => return None,
        };
        let JsonValue::Object(fields) = &event.data else {
            return None;
        };
        let JsonValue::String(id) = fields.get(&"id".into())? else {
            return None;
        };
        Some(Self {
            owner: event.aggregate_id.clone(),
            kind,
            id: id.clone(),
            position: event.seq,
        })
    }

    fn latest(
        tx: &mut Write<'_>,
        owner: &LosslessString,
        kind: i64,
        id: Option<&LosslessString>,
    ) -> Result<Option<i64>, Error> {
        let mut start = tuple_key(&[KeyPart::String(owner), KeyPart::I64(kind)]);
        if let Some(id) = id {
            start.extend(key(id));
        }
        let mut end = start.clone();
        end.push(u8::MAX);
        Ok(tx.last::<ResetTable>(&start, &end)?.map(|r| r.position))
    }

    pub fn compacted_since(tx: &mut Write<'_>, previous: &Request) -> Result<bool, Error> {
        Ok(
            Self::latest(tx, &previous.session_id, COMPACTION_REQUEST, None)?
                .is_some_and(|n| n > previous.request)
                || Self::latest(tx, &previous.session_id, ENDED_JOB, None)?
                    .is_some_and(|t| t > previous.time_created),
        )
    }

    pub fn event_position(tx: &mut Write<'_>, previous: &Request) -> Result<Option<i64>, Error> {
        Self::latest(
            tx,
            &previous.session_id,
            if previous.usage_reported.is_some() {
                EVENT_V2
            } else {
                EVENT_V1
            },
            Some(&previous.id),
        )
    }
}

pub(crate) fn reset_changed<T: TableSpec>(
    tx: &mut Write<'_>,
    old: Option<&T::Record>,
    new: Option<&T::Record>,
) -> Result<(), Error> {
    if !matches!(
        T::NAME,
        super::EventTable::NAME | super::JobTable::NAME | crate::resources::RequestTable::NAME
    ) || !tx.registered::<ResetTable>()
    {
        return Ok(());
    }
    let before = old.and_then(Reset::project::<T>);
    let after = new.and_then(Reset::project::<T>);
    if before != after {
        if let Some(row) = before {
            tx.delete::<ResetTable>(&ResetTable::primary_key(&row))?;
        }
        if let Some(row) = after {
            ResetTable::put(tx, &row)?;
        }
    }
    Ok(())
}
