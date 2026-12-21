use super::{
    Message, MessageTable, Pending, PendingTable,
    codec::{Document, check, digest, table},
};
use crate::{Error, KeyPart, Snapshot, TableSpec, Write, tuple_key};
use std::{any::Any, collections::BTreeMap, ops::Bound};
use ycoding_schema::{DomainDecode, JsonValue, LosslessString, prompt::FileAttachment};

const MESSAGE: i64 = 0;
const PENDING: i64 = 1;
const INVALID: Error = Error::Incompatible("invalid attachment reference");

table!(ReferenceTable, Reference, "session_attachment_reference", {
    owner: LosslessString, hash: LosslessString, kind: i64, position: i64, input: LosslessString, file: Document<FileAttachment>
}, r, reference_key(&r.owner, &r.hash, r.kind, r.position), &[], index, {
    let _ = (index, r);
    Err(Error::UnregisteredIndex)
}, check(
    matches!(r.kind, MESSAGE | PENDING)
        && digest(&r.hash)
        && r.file.domain().is_ok_and(|file| file.content.digest.0 == r.hash),
    "session_attachment_reference_check"
), tx, { let _ = tx; });

fn reference_key(
    owner: &LosslessString,
    hash: &LosslessString,
    kind: i64,
    position: i64,
) -> Vec<u8> {
    tuple_key(&[
        KeyPart::String(owner),
        KeyPart::String(hash),
        KeyPart::I64(kind),
        KeyPart::I64(position),
    ])
}

fn references(row: &dyn Any) -> Vec<Reference> {
    let (owner, input, kind, position, ty, data) = if let Some(row) = row.downcast_ref::<Message>()
    {
        (
            &row.session_id,
            &row.id,
            MESSAGE,
            row.seq,
            &row.type_,
            &row.data,
        )
    } else if let Some(row) = row.downcast_ref::<Pending>() {
        (
            &row.session_id,
            &row.id,
            PENDING,
            row.admitted_seq,
            &row.type_,
            &row.data,
        )
    } else {
        return Vec::new();
    };
    if ty.as_str() != Some("user") {
        return Vec::new();
    }
    let JsonValue::Object(data) = data else {
        return Vec::new();
    };
    let Some(JsonValue::Array(files)) = data.get(&"files".into()) else {
        return Vec::new();
    };
    let mut by_hash = BTreeMap::new();
    for file in files {
        let Ok(parsed) = FileAttachment::decode(file) else {
            continue;
        };
        let hash = parsed.content.digest.0.clone();
        if let Ok(doc) = Document::new(file.clone()) {
            by_hash.entry(hash).or_insert(doc);
        }
    }
    by_hash
        .into_iter()
        .map(|(hash, file)| Reference {
            owner: owner.clone(),
            hash,
            kind,
            position,
            input: input.clone(),
            file,
        })
        .collect()
}

pub(crate) fn changed<T: TableSpec>(
    tx: &mut Write<'_>,
    old: Option<&T::Record>,
    new: Option<&T::Record>,
) -> Result<(), Error>
where
    T::Record: 'static,
{
    if !tx.registered::<ReferenceTable>() {
        return Ok(());
    }
    let before = old.map(|row| references(row)).unwrap_or_default();
    let after = new.map(|row| references(row)).unwrap_or_default();
    if before == after {
        return Ok(());
    }
    for row in before {
        tx.delete::<ReferenceTable>(&ReferenceTable::primary_key(&row))?;
    }
    for row in after {
        ReferenceTable::insert(tx, &row)?;
    }
    Ok(())
}

pub(crate) fn replay<T: redb::ReadableTable<&'static [u8], &'static [u8]>>(
    open: impl Fn(&'static str) -> Result<T, redb::TableError>,
    mut emit: impl FnMut(&[u8], &[u8]) -> Result<(), Error>,
) -> Result<u64, Error> {
    let mut count = 0;
    for name in [MessageTable::NAME, PendingTable::NAME] {
        for entry in open(name)?.iter()? {
            let (_, value) = entry?;
            let rows = if name == MessageTable::NAME {
                references(&MessageTable::decode(value.value())?)
            } else {
                references(&PendingTable::decode(value.value())?)
            };
            for row in rows {
                emit(
                    &ReferenceTable::primary_key(&row),
                    &ReferenceTable::encode(&row)?,
                )?;
                count += 1;
            }
        }
    }
    Ok(count)
}

pub fn find(
    snapshot: &Snapshot,
    owner: &LosslessString,
    hash: &LosslessString,
) -> Result<Option<FileAttachment>, Error> {
    let start = reference_key(owner, hash, MESSAGE, i64::MIN);
    let end = reference_key(owner, hash, PENDING, i64::MAX);
    let Some(reference) = snapshot
        .scan::<ReferenceTable>(Bound::Included(&start), Bound::Included(&end), 1)?
        .pop()
    else {
        return Ok(None);
    };
    let file = reference.file.domain().map_err(|_| INVALID)?;
    if file.content.digest.0 != *hash {
        return Err(INVALID);
    }
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Metadata, Options, Store, native, project,
        session::{Session, SessionTable},
    };
    use ycoding_schema::parse_json;

    fn s(value: &str) -> LosslessString {
        value.into()
    }

    #[test]
    fn find_reads_embedded_descriptor_without_touching_message_or_pending_tables() {
        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([12; 16], 1),
        )
        .unwrap();
        let digest = "b".repeat(64);
        let data = parse_json(&format!(
            r#"{{"text":"see file","files":[{{"mime":"text/plain","name":"note.txt","content":{{"type":"managed","digest":"{digest}","bytes":12,"path":"attachments/sha256/bb/{digest}"}}}}]}}"#
        ))
        .unwrap();
        store
            .submit(move |tx| {
                project::ProjectTable::insert(
                    tx,
                    &project::Project {
                        id: s("prj_att"),
                        worktree: s("/synthetic"),
                        vcs: None,
                        name: None,
                        icon_url: None,
                        icon_url_override: None,
                        icon_color: None,
                        commands: None,
                        time_created: 1,
                        time_updated: 1,
                        time_initialized: None,
                        sandboxes: Vec::new(),
                    },
                )?;
                SessionTable::insert(
                    tx,
                    &Session {
                        id: s("ses_att"),
                        project_id: s("prj_att"),
                        workspace_id: None,
                        parent_id: None,
                        fork_session_id: None,
                        fork_message_id: None,
                        fork_seq: None,
                        directory: s("/synthetic"),
                        path: None,
                        title: s("ses_att"),
                        cost: 0.0,
                        tokens_input: 0,
                        tokens_output: 0,
                        tokens_reasoning: 0,
                        tokens_cache_read: 0,
                        tokens_cache_write: 0,
                        revert: None,
                        permission: None,
                        autonomy: None,
                        autonomy_revision: 0,
                        orchestration_revision: 0,
                        agent: Some(s("build")),
                        model: None,
                        profile_binding: None,
                        daybreak: None,
                        time_created: 1,
                        time_updated: 1,
                        time_archived: None,
                        time_removed: None,
                        time_active: None,
                        time_pinned: None,
                        time_suspended: None,
                        usage_pruned_through: None,
                        origin: None,
                        scope: s("bound"),
                    },
                )?;
                MessageTable::insert(
                    tx,
                    &Message {
                        id: s("msg_att"),
                        session_id: s("ses_att"),
                        seq: 1,
                        type_: s("user"),
                        time_created: 1,
                        time_updated: 1,
                        data,
                    },
                )
            })
            .unwrap()
            .wait()
            .unwrap();

        let stmt = store.client().read_statement(16);
        let snap = stmt.client().snapshot().unwrap();
        let found = find(&snap, &s("ses_att"), &s(&digest)).unwrap().unwrap();
        assert_eq!(found.mime, s("text/plain"));
        assert_eq!(found.name, Some(s("note.txt")));
        let usage = stmt.usage();
        assert!(usage.tables.contains_key(ReferenceTable::NAME));
        assert!(!usage.tables.contains_key(MessageTable::NAME));
        assert!(!usage.tables.contains_key(PendingTable::NAME));
        drop(snap);
        store.shutdown().unwrap();
    }
}
