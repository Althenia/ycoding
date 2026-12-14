use crate::session::codec;
mod tables;
pub use tables::*;

use crate::{
    Error, IndexOrder, IndexQuery, KeyPart, Snapshot, TableDeclaration, TableSpec, Write,
    engine::index_storage_key, tuple_key,
};
use std::{any::Any, collections::BTreeMap, ops::Bound};
use ycoding_schema::LosslessString;

pub const TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<IncidentTable>(),
    TableDeclaration::of::<GuidanceClearTable>(),
];
pub const PROJECTION_TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<RollupTable>(),
    TableDeclaration::of::<BucketTable>(),
    TableDeclaration::of::<PointTable>(),
    TableDeclaration::of::<GuidanceRequestTable>(),
];
pub const CLEANUP_ROWS: usize = 1_000;
pub const BUCKET_MILLIS: i64 = 3_600_000;
pub const TIME_INDEX: &str = "model_incident_time_created_id_idx";
pub const MODEL_INDEX: &str = "model_incident_model_time_idx";
pub const MODEL_AGENT_INDEX: &str = "model_incident_model_agent_time_idx";
pub const GUIDANCE_INDEX: &str = "model_incident_guidance_idx";
pub const REQUEST_INDEX: &str = "model_incident_request_idx";
pub const POINT_GROUP_INDEX: &str = "model_incident_point_group_time_idx";
pub const POINT_MODEL_INDEX: &str = "model_incident_point_model_time_idx";

pub const KIND_FALLBACK: i64 = 0;
pub const KIND_ESCALATED: i64 = 1;
pub const KIND_REJECTED: i64 = 2;

pub const GUIDANCE_RULES: [&str; 6] = [
    "standard.review.outside-repo",
    "standard.review.git-destructive",
    "standard.review.force-push",
    "standard.review.project-deletion",
    "standard.review.home-child",
    "standard.review.database-destructive",
];
pub const GUIDANCE_CUSTOM_BIT: u32 = 6;

const INVALID_PROJECTION: Error = Error::Incompatible("invalid model incident projection");

pub fn incident_kind(kind: &LosslessString) -> i64 {
    match kind.as_str() {
        Some("fallback") => KIND_FALLBACK,
        Some("guardrail-escalated") => KIND_ESCALATED,
        _ => KIND_REJECTED,
    }
}

pub fn guidance_rule_mask(rules: &[LosslessString]) -> i64 {
    let mut mask = 0_i64;
    for rule in rules {
        let bit = GUIDANCE_RULES
            .iter()
            .position(|id| rule.as_str() == Some(*id))
            .map_or(GUIDANCE_CUSTOM_BIT, |index| index as u32);
        mask |= 1_i64 << bit;
    }
    mask
}

fn point_from(row: &Incident) -> Point {
    Point {
        time_created: row.time_created,
        id: row.id.clone(),
        kind: incident_kind(&row.kind),
        provider_id: row.provider_id.clone(),
        model_id: row.model_id.clone(),
        agent: row.agent.clone(),
    }
}

fn guidance_request_from(row: &Incident) -> Result<Option<GuidanceRequest>, Error> {
    if row.kind.as_str() == Some("fallback") {
        return Ok(None);
    }
    let Some(request_id) = &row.request_id else {
        return Ok(None);
    };
    let rules = row.rule_ids.domain()?;
    Ok(Some(GuidanceRequest {
        provider_id: row.provider_id.clone(),
        model_id: row.model_id.clone(),
        time_created: row.time_created,
        id: row.id.clone(),
        request_id: request_id.clone(),
        rule_mask: guidance_rule_mask(&rules),
    }))
}

fn projections_registered(tx: &Write<'_>) -> bool {
    tx.registered::<RollupTable>()
        && tx.registered::<BucketTable>()
        && tx.registered::<PointTable>()
        && tx.registered::<GuidanceRequestTable>()
}

fn apply_delta(
    fallbacks: &mut i64,
    escalated: &mut i64,
    rejected: &mut i64,
    kind: i64,
    delta: i64,
) -> Result<i64, Error> {
    let slot = match kind {
        KIND_FALLBACK => &mut *fallbacks,
        KIND_ESCALATED => &mut *escalated,
        _ => &mut *rejected,
    };
    *slot = slot.checked_add(delta).ok_or(INVALID_PROJECTION)?;
    if *slot < 0 {
        return Err(INVALID_PROJECTION);
    }
    Ok(*fallbacks + *escalated + *rejected)
}

fn latest_point_in_bucket(
    tx: &mut Write<'_>,
    bucket: i64,
    provider_id: &LosslessString,
    model_id: &LosslessString,
    agent: &LosslessString,
) -> Result<Option<i64>, Error> {
    let start = bucket.saturating_mul(BUCKET_MILLIS);
    let end = bucket.saturating_add(1).saturating_mul(BUCKET_MILLIS);
    let prefix = tuple_key(&[
        KeyPart::String(provider_id),
        KeyPart::String(model_id),
        KeyPart::String(agent),
    ]);
    let lower = tuple_key(&[
        KeyPart::String(provider_id),
        KeyPart::String(model_id),
        KeyPart::String(agent),
        KeyPart::I64(start),
    ]);
    let upper = tuple_key(&[
        KeyPart::String(provider_id),
        KeyPart::String(model_id),
        KeyPart::String(agent),
        KeyPart::I64(end),
    ]);
    Ok(tx
        .index_range::<PointTable>(
            POINT_GROUP_INDEX,
            IndexQuery {
                lower: Bound::Included(&lower),
                upper: Bound::Excluded(&upper),
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
        .map(|entry| entry.record.time_created))
}

fn latest_point_for_rollup(
    tx: &mut Write<'_>,
    by_agent: i64,
    provider_id: &LosslessString,
    model_id: &LosslessString,
    agent: &LosslessString,
) -> Result<Option<i64>, Error> {
    let (index, prefix) = if by_agent == 1 {
        (
            POINT_GROUP_INDEX,
            tuple_key(&[
                KeyPart::String(provider_id),
                KeyPart::String(model_id),
                KeyPart::String(agent),
            ]),
        )
    } else {
        (
            POINT_MODEL_INDEX,
            tuple_key(&[KeyPart::String(provider_id), KeyPart::String(model_id)]),
        )
    };
    Ok(tx
        .index_range::<PointTable>(
            index,
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Descending,
                after: None,
                limit: 1,
            },
        )?
        .pop()
        .map(|entry| entry.record.time_created))
}

fn remove_from_bucket(tx: &mut Write<'_>, old: &Incident) -> Result<(), Error> {
    let bucket = old.time_created.div_euclid(BUCKET_MILLIS);
    let key = bucket_key(bucket, &old.provider_id, &old.model_id, &old.agent);
    let Some(mut row) = tx.get::<BucketTable>(&key)? else {
        return Ok(());
    };
    let total = apply_delta(
        &mut row.fallbacks,
        &mut row.escalated,
        &mut row.rejected,
        incident_kind(&old.kind),
        -1,
    )?;
    if total == 0 {
        tx.delete::<BucketTable>(&key)?;
        return Ok(());
    }
    if row.last == old.time_created
        && let Some(last) =
            latest_point_in_bucket(tx, bucket, &old.provider_id, &old.model_id, &old.agent)?
    {
        row.last = last;
    }
    BucketTable::put(tx, &row)
}

fn add_to_bucket(tx: &mut Write<'_>, new: &Incident) -> Result<(), Error> {
    let bucket = new.time_created.div_euclid(BUCKET_MILLIS);
    let key = bucket_key(bucket, &new.provider_id, &new.model_id, &new.agent);
    let mut row = tx.get::<BucketTable>(&key)?.unwrap_or_else(|| Bucket {
        bucket,
        provider_id: new.provider_id.clone(),
        model_id: new.model_id.clone(),
        agent: new.agent.clone(),
        fallbacks: 0,
        escalated: 0,
        rejected: 0,
        last: new.time_created,
    });
    apply_delta(
        &mut row.fallbacks,
        &mut row.escalated,
        &mut row.rejected,
        incident_kind(&new.kind),
        1,
    )?;
    row.last = row.last.max(new.time_created);
    BucketTable::put(tx, &row)
}

fn remove_from_rollup(tx: &mut Write<'_>, old: &Incident, by_agent: i64) -> Result<(), Error> {
    let agent = if by_agent == 1 {
        old.agent.clone()
    } else {
        LosslessString::default()
    };
    let key = rollup_key(by_agent, &old.provider_id, &old.model_id, &agent);
    let Some(mut row) = tx.get::<RollupTable>(&key)? else {
        return Ok(());
    };
    let total = apply_delta(
        &mut row.fallbacks,
        &mut row.escalated,
        &mut row.rejected,
        incident_kind(&old.kind),
        -1,
    )?;
    if total == 0 {
        tx.delete::<RollupTable>(&key)?;
        return Ok(());
    }
    if row.last == old.time_created
        && let Some(last) =
            latest_point_for_rollup(tx, by_agent, &old.provider_id, &old.model_id, &agent)?
    {
        row.last = last;
    }
    RollupTable::put(tx, &row)
}

fn add_to_rollup(tx: &mut Write<'_>, new: &Incident, by_agent: i64) -> Result<(), Error> {
    let agent = if by_agent == 1 {
        new.agent.clone()
    } else {
        LosslessString::default()
    };
    let key = rollup_key(by_agent, &new.provider_id, &new.model_id, &agent);
    let mut row = tx.get::<RollupTable>(&key)?.unwrap_or_else(|| Rollup {
        by_agent,
        provider_id: new.provider_id.clone(),
        model_id: new.model_id.clone(),
        agent,
        fallbacks: 0,
        escalated: 0,
        rejected: 0,
        last: new.time_created,
    });
    apply_delta(
        &mut row.fallbacks,
        &mut row.escalated,
        &mut row.rejected,
        incident_kind(&new.kind),
        1,
    )?;
    row.last = row.last.max(new.time_created);
    RollupTable::put(tx, &row)
}

pub(crate) fn changed<T: TableSpec>(
    tx: &mut Write<'_>,
    old: Option<&T::Record>,
    new: Option<&T::Record>,
) -> Result<(), Error>
where
    T::Record: 'static,
{
    if T::NAME != IncidentTable::NAME || !projections_registered(tx) {
        return Ok(());
    }
    let old = old.and_then(|row| (row as &dyn Any).downcast_ref::<Incident>());
    let new = new.and_then(|row| (row as &dyn Any).downcast_ref::<Incident>());
    if old == new {
        return Ok(());
    }
    let old_point = old.map(point_from);
    let new_point = new.map(point_from);
    let new_guidance = new.map(guidance_request_from).transpose()?.flatten();
    let old_present = match old {
        Some(old) => {
            tx.get::<PointTable>(&point_key(old.time_created, &old.id))?
                .as_ref()
                == old_point.as_ref()
        }
        None => false,
    };
    let new_present = match new {
        Some(new) => {
            tx.get::<PointTable>(&point_key(new.time_created, &new.id))?
                .as_ref()
                == new_point.as_ref()
        }
        None => false,
    };
    let point_changed = old_point != new_point;
    let apply_point = if point_changed {
        (old.is_some() && old_present) || (new.is_some() && !new_present)
    } else {
        new.is_some() && !new_present
    };
    if apply_point {
        if let Some(old) = old
            && old_present
        {
            tx.delete::<PointTable>(&point_key(old.time_created, &old.id))?;
            remove_from_bucket(tx, old)?;
            remove_from_rollup(tx, old, 1)?;
            remove_from_rollup(tx, old, 0)?;
        }
        if let Some(new) = new
            && let Some(point) = &new_point
            && (!new_present || point_changed)
        {
            PointTable::put(tx, point)?;
            add_to_bucket(tx, new)?;
            add_to_rollup(tx, new, 1)?;
            add_to_rollup(tx, new, 0)?;
        }
    }
    if let Some(old) = old
        && old.kind.as_str() != Some("fallback")
        && old.request_id.is_some()
    {
        let old_key =
            guidance_request_key(&old.provider_id, &old.model_id, old.time_created, &old.id);
        let same_key = new_guidance
            .as_ref()
            .is_some_and(|row| GuidanceRequestTable::primary_key(row) == old_key);
        if !same_key {
            tx.delete::<GuidanceRequestTable>(&old_key)?;
        }
    }
    if let Some(row) = new_guidance {
        let key = GuidanceRequestTable::primary_key(&row);
        if tx.get::<GuidanceRequestTable>(&key)?.as_ref() != Some(&row) {
            GuidanceRequestTable::put(tx, &row)?;
        }
    }
    Ok(())
}

pub(crate) fn replay<T: redb::ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, redb::TableError>,
    mut visit: impl FnMut(usize, &[u8], &[u8]) -> Result<(), Error>,
) -> Result<[u64; 6], Error> {
    let group_index = PointTable::INDEXES
        .iter()
        .find(|index| index.name == POINT_GROUP_INDEX)
        .ok_or(Error::UnregisteredIndex)?;
    let model_index = PointTable::INDEXES
        .iter()
        .find(|index| index.name == POINT_MODEL_INDEX)
        .ok_or(Error::UnregisteredIndex)?;
    let mut rollups = BTreeMap::<Vec<u8>, Rollup>::new();
    let mut buckets = BTreeMap::<Vec<u8>, Bucket>::new();
    let mut counts = [0_u64; 6];
    let empty_agent = LosslessString::default();
    for entry in open(IncidentTable::NAME)?.iter()? {
        let (primary, value) = entry?;
        let row = IncidentTable::decode(value.value())?;
        if IncidentTable::primary_key(&row) != primary.value() {
            return Err(INVALID_PROJECTION);
        }
        let kind = incident_kind(&row.kind);
        let point = point_from(&row);
        let point_pk = PointTable::primary_key(&point);
        visit(2, &point_pk, &PointTable::encode(&point)?)?;
        counts[2] += 1;
        if let Some(logical) = PointTable::index_key(group_index, &point)? {
            visit(
                3,
                &index_storage_key(group_index, &logical, &point_pk),
                &point_pk,
            )?;
            counts[3] += 1;
        }
        if let Some(logical) = PointTable::index_key(model_index, &point)? {
            visit(
                4,
                &index_storage_key(model_index, &logical, &point_pk),
                &point_pk,
            )?;
            counts[4] += 1;
        }
        if let Some(guidance) = guidance_request_from(&row)? {
            visit(
                5,
                &GuidanceRequestTable::primary_key(&guidance),
                &GuidanceRequestTable::encode(&guidance)?,
            )?;
            counts[5] += 1;
        }
        let bucket_id = row.time_created.div_euclid(BUCKET_MILLIS);
        let bkey = bucket_key(bucket_id, &row.provider_id, &row.model_id, &row.agent);
        let bucket = buckets.entry(bkey).or_insert_with(|| Bucket {
            bucket: bucket_id,
            provider_id: row.provider_id.clone(),
            model_id: row.model_id.clone(),
            agent: row.agent.clone(),
            fallbacks: 0,
            escalated: 0,
            rejected: 0,
            last: row.time_created,
        });
        apply_delta(
            &mut bucket.fallbacks,
            &mut bucket.escalated,
            &mut bucket.rejected,
            kind,
            1,
        )?;
        bucket.last = bucket.last.max(row.time_created);
        for (by_agent, agent) in [(0_i64, &empty_agent), (1_i64, &row.agent)] {
            let rkey = rollup_key(by_agent, &row.provider_id, &row.model_id, agent);
            let rollup = rollups.entry(rkey).or_insert_with(|| Rollup {
                by_agent,
                provider_id: row.provider_id.clone(),
                model_id: row.model_id.clone(),
                agent: agent.clone(),
                fallbacks: 0,
                escalated: 0,
                rejected: 0,
                last: row.time_created,
            });
            apply_delta(
                &mut rollup.fallbacks,
                &mut rollup.escalated,
                &mut rollup.rejected,
                kind,
                1,
            )?;
            rollup.last = rollup.last.max(row.time_created);
        }
    }
    for (key, rollup) in rollups {
        visit(0, &key, &RollupTable::encode(&rollup)?)?;
        counts[0] += 1;
    }
    for (key, bucket) in buckets {
        visit(1, &key, &BucketTable::encode(&bucket)?)?;
        counts[1] += 1;
    }
    Ok(counts)
}

pub fn delete_expired(tx: &mut Write<'_>, cutoff: i64) -> Result<usize, Error> {
    let upper = tuple_key(&[KeyPart::I64(cutoff)]);
    let rows = tx.index_range::<IncidentTable>(TIME_INDEX, expired(&upper, CLEANUP_ROWS))?;
    for row in &rows {
        if tx.delete::<IncidentTable>(&IncidentTable::primary_key(&row.record))? {
            changed::<IncidentTable>(tx, Some(&row.record), None)?;
        }
    }
    Ok(rows.len())
}

pub fn has_expired(snapshot: &Snapshot, cutoff: i64) -> Result<bool, Error> {
    let upper = tuple_key(&[KeyPart::I64(cutoff)]);
    Ok(!snapshot
        .index_range::<IncidentTable>(TIME_INDEX, expired(&upper, 1))?
        .is_empty())
}

fn expired(upper: &[u8], limit: usize) -> IndexQuery<'_> {
    IndexQuery {
        lower: Bound::Unbounded,
        upper: Bound::Excluded(upper),
        prefix: None,
        order: IndexOrder::Ascending,
        after: None,
        limit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Metadata, Options, Store, native, session::Document};
    use ycoding_schema::parse_json;

    fn s(value: &str) -> LosslessString {
        value.into()
    }

    fn incident(id: &str, time: i64, kind: &str, agent: &str, rules: &str) -> Incident {
        let fallback = kind == "fallback";
        Incident {
            id: s(id),
            time_created: time,
            kind: s(kind),
            provider_id: s("openai"),
            model_id: s("gpt-5"),
            variant: None,
            profile: None,
            agent: s(agent),
            project_id: s("prj_1"),
            session_id: s("ses_1"),
            request_id: (!fallback).then(|| s("grq_1")),
            category: s(if fallback { "rate_limit" } else { "ordinary" }),
            rule_ids: Document::new(parse_json(rules).unwrap()).unwrap(),
            target: fallback.then(|| {
                Document::new(parse_json(r#"{"providerID":"openai","id":"gpt-5-mini"}"#).unwrap())
                    .unwrap()
            }),
            decided_by: (kind == "guardrail-rejected").then(|| s("client")),
        }
    }

    #[test]
    fn changed_maintains_rollups_buckets_points_and_guidance_on_insert_replace_delete() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([9; 16], 1),
        )
        .unwrap();
        let first = incident("inc_1", 7_200_000, "fallback", "build", "[]");
        let second = incident(
            "inc_2",
            7_200_500,
            "guardrail-rejected",
            "build",
            r#"["standard.review.force-push","custom.rule"]"#,
        );
        let replacement = incident(
            "inc_2",
            7_200_250,
            "guardrail-escalated",
            "build",
            r#"["standard.review.git-destructive"]"#,
        );
        let f = first.clone();
        let sec = second.clone();
        store
            .submit(move |tx| {
                IncidentTable::insert(tx, &f)?;
                if tx
                    .get::<PointTable>(&point_key(f.time_created, &f.id))?
                    .is_none()
                {
                    changed::<IncidentTable>(tx, None, Some(&f))?;
                }
                IncidentTable::insert(tx, &sec)?;
                if tx
                    .get::<PointTable>(&point_key(sec.time_created, &sec.id))?
                    .is_none()
                {
                    changed::<IncidentTable>(tx, None, Some(&sec))?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let snap = store.snapshot().unwrap();
        let model_rollup = snap
            .get::<RollupTable>(&rollup_key(0, &s("openai"), &s("gpt-5"), &s("")))
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                model_rollup.fallbacks,
                model_rollup.escalated,
                model_rollup.rejected,
                model_rollup.last
            ),
            (1, 0, 1, 7_200_500)
        );
        let guidance = snap
            .get::<GuidanceRequestTable>(&guidance_request_key(
                &s("openai"),
                &s("gpt-5"),
                7_200_500,
                &s("inc_2"),
            ))
            .unwrap()
            .unwrap();
        assert_eq!(guidance.rule_mask, (1 << 2) | (1 << GUIDANCE_CUSTOM_BIT));
        drop(snap);

        let old = second.clone();
        let rep = replacement.clone();
        store
            .submit(move |tx| {
                IncidentTable::put(tx, &rep)?;
                if tx
                    .get::<PointTable>(&point_key(rep.time_created, &rep.id))?
                    .is_none()
                {
                    changed::<IncidentTable>(tx, Some(&old), Some(&rep))?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let snap = store.snapshot().unwrap();
        let model_rollup = snap
            .get::<RollupTable>(&rollup_key(0, &s("openai"), &s("gpt-5"), &s("")))
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                model_rollup.fallbacks,
                model_rollup.escalated,
                model_rollup.rejected,
                model_rollup.last
            ),
            (1, 1, 0, 7_200_250)
        );
        let bucket = snap
            .get::<BucketTable>(&bucket_key(2, &s("openai"), &s("gpt-5"), &s("build")))
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                bucket.fallbacks,
                bucket.escalated,
                bucket.rejected,
                bucket.last
            ),
            (1, 1, 0, 7_200_250)
        );
        drop(snap);

        let rep = replacement.clone();
        store
            .submit(move |tx| {
                tx.delete::<IncidentTable>(&IncidentTable::primary_key(&rep))?;
                if tx
                    .get::<PointTable>(&point_key(rep.time_created, &rep.id))?
                    .is_some()
                {
                    changed::<IncidentTable>(tx, Some(&rep), None)?;
                }
                Ok(())
            })
            .unwrap()
            .wait()
            .unwrap();
        let snap = store.snapshot().unwrap();
        let model_rollup = snap
            .get::<RollupTable>(&rollup_key(0, &s("openai"), &s("gpt-5"), &s("")))
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                model_rollup.fallbacks,
                model_rollup.escalated,
                model_rollup.rejected,
                model_rollup.last
            ),
            (1, 0, 0, 7_200_000)
        );
        assert!(
            snap.scan::<GuidanceRequestTable>(Bound::Unbounded, Bound::Unbounded, 10)
                .unwrap()
                .is_empty()
        );
        drop(snap);
        store.shutdown().unwrap();
    }
}
