use super::{
    Message, MessageTable, Pending, PendingTable,
    codec::{Document, check, digest, table},
};
use crate::{Error, KeyPart, Snapshot, TableSpec, Write, tuple_key};
use std::{any::Any, collections::BTreeMap, ops::Bound};
use ycoding_schema::{
    DomainDecode, JsonObject, JsonPath, JsonValue, LosslessString, ObjectDecoder,
    prompt::FileAttachment,
    schema::PositiveInt,
    session_message::{AssistantContent, Info, ToolState},
    tool_invocation::{Settled, Status},
};

const GENERATED: i64 = -1;
const MESSAGE: i64 = 0;
const PENDING: i64 = 1;
const IMAGE_PROVIDERS: &[&str] = &["gpt_image", "nano_banana"];
const INVALID: Error = Error::Incompatible("invalid attachment reference");

table!(ReferenceTable, Reference, "session_attachment_reference", {
    owner: LosslessString, hash: LosslessString, kind: i64, position: i64, input: LosslessString, file: Document<FileAttachment>
}, r, reference_key(&r.owner, &r.hash, r.kind, r.position), &[], index, {
    let _ = (index, r);
    Err(Error::UnregisteredIndex)
}, check(
    (matches!(r.kind, MESSAGE | PENDING)
        || r.kind == GENERATED && r.input.as_str().is_some_and(|p| IMAGE_PROVIDERS.contains(&p)))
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
        if row.type_.as_str() == Some("assistant") {
            return generated_references(row);
        }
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

fn field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    let JsonValue::Object(fields) = value else {
        return None;
    };
    fields.get(&key.into())
}

fn image_call(value: &JsonValue) -> bool {
    matches!(field(value, "name"), Some(JsonValue::String(name)) if name.as_str() == Some("image_gen"))
}

fn image_candidate(part: &JsonValue) -> bool {
    if image_call(part) {
        return true;
    }
    let calls = field(part, "state")
        .and_then(|state| field(state, "structured"))
        .and_then(|structured| field(structured, "toolCalls"));
    matches!(calls, Some(JsonValue::Array(calls)) if calls.iter().any(image_call))
}

fn image_reference(row: &Message, structured: &JsonObject) -> Option<Reference> {
    if structured.get(&"error".into()) == Some(&JsonValue::Bool(true)) {
        return None;
    }
    let value = structured.get(&"image".into())?;
    let path = JsonPath::default();
    let image = ObjectDecoder::new(value, &path).ok()?;
    let provider = image.tag("provider", IMAGE_PROVIDERS).ok()?;
    image.tag("operation", &["generate", "edit"]).ok()?;
    image.field::<PositiveInt>("width").ok()?;
    image.field::<PositiveInt>("height").ok()?;
    image.field::<bool>("transparent").ok()?;
    let file = image.field::<FileAttachment>("file").ok()?;
    let digest = file.content.digest.0.as_str()?;
    let uri = image.field::<LosslessString>("uri").ok()?;
    if !matches!(
        file.mime.as_str(),
        Some("image/png" | "image/jpeg" | "image/webp")
    ) || !(1..=20 * 1024 * 1024).contains(&file.content.bytes.get())
        || uri.as_str()?.strip_prefix("ycoding-attachment://sha256/") != Some(digest)
        || file.content.path.as_str()? != format!("attachments/sha256/{}/{digest}", &digest[..2])
    {
        return None;
    }
    Some(Reference {
        owner: row.session_id.clone(),
        hash: file.content.digest.0,
        kind: GENERATED,
        position: row.seq,
        input: provider,
        file: Document::new(field(value, "file")?.clone()).ok()?,
    })
}

fn generated_references(row: &Message) -> Vec<Reference> {
    if !matches!(field(&row.data, "content"), Some(JsonValue::Array(parts)) if parts.iter().any(image_candidate))
    {
        return Vec::new();
    }
    let Ok(Info::Assistant(assistant)) = row.info() else {
        return Vec::new();
    };
    let mut by_hash = BTreeMap::new();
    let mut record = |structured: &JsonObject| {
        if let Some(reference) = image_reference(row, structured) {
            by_hash.entry(reference.hash.clone()).or_insert(reference);
        }
    };
    for part in assistant.content {
        let AssistantContent::Tool(tool) = part else {
            continue;
        };
        if tool.executed != Some(false) || tool.id.is_empty() {
            continue;
        }
        let structured = match (tool.name.as_str(), &tool.state) {
            (Some("image_gen"), ToolState::Completed(state)) => {
                record(&state.structured);
                continue;
            }
            (Some("execute"), ToolState::Running(state)) => &state.structured,
            (Some("execute"), ToolState::Completed(state)) => &state.structured,
            (Some("execute"), ToolState::Error(state)) => &state.structured,
            _ => continue,
        };
        let Some(JsonValue::Array(calls)) = structured.get(&"toolCalls".into()) else {
            continue;
        };
        for call in calls {
            if image_call(call)
                && matches!(field(call, "executed"), None | Some(JsonValue::Bool(false)))
                && let Ok(invocation) = Settled::decode(call)
                && invocation.tool.as_str() == Some("image_gen")
                && !invocation.id.is_empty()
                && invocation.status == Status::Completed
                && let Some(JsonValue::Object(result)) = invocation.structured
            {
                record(&result);
            }
        }
    }
    by_hash.into_values().collect()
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
    Ok(lookup(snapshot, owner, hash, PENDING)?.map(|(file, _)| file))
}

pub fn generated(
    snapshot: &Snapshot,
    owner: &LosslessString,
    hash: &LosslessString,
) -> Result<Option<(FileAttachment, LosslessString)>, Error> {
    lookup(snapshot, owner, hash, GENERATED)
}

fn lookup(
    snapshot: &Snapshot,
    owner: &LosslessString,
    hash: &LosslessString,
    last_kind: i64,
) -> Result<Option<(FileAttachment, LosslessString)>, Error> {
    let start = reference_key(owner, hash, GENERATED, i64::MIN);
    let end = reference_key(owner, hash, last_kind, i64::MAX);
    let Some(reference) = snapshot
        .scan::<ReferenceTable>(Bound::Included(&start), Bound::Included(&end), 1)?
        .pop()
    else {
        return Ok(None);
    };
    let file = reference.file.domain().map_err(|_| INVALID)?;
    if reference.owner != *owner || file.content.digest.0 != *hash {
        return Err(INVALID);
    }
    Ok(Some((file, reference.input)))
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
    fn replay_restores_only_settled_image_children_after_execute_failed() {
        let digest = "c".repeat(64);
        let data = r#"{
            "agent":"build", "model":{"providerID":"local","id":"fixture"}, "time":{"created":1},
            "content":[{
                "type":"tool", "id":"outer", "name":"execute", "executed":false,
                "time":{"created":1,"ran":2,"completed":3},
                "state":{"status":"error", "error":{"type":"unknown","message":"later failure"},
                    "input":{}, "content":[], "structured":{"toolCalls":[{
                        "id":"inner", "index":0, "name":"image_gen", "tool":"image_gen",
                        "status":"completed", "structured":{"image":{
                            "uri":"ycoding-attachment://sha256/HASH", "provider":"nano_banana",
                            "operation":"edit", "width":1, "height":1, "transparent":false,
                            "file":{"mime":"image/webp","name":"edited.webp","content":{
                                "type":"managed","digest":"HASH","bytes":36,"path":"attachments/sha256/cc/HASH"
                            }}
                        }}
                    }]}
                }
            }]
        }"#;
        let db = redb::Database::builder()
            .create_with_backend(redb::backends::InMemoryBackend::new())
            .unwrap();
        let tx = db.begin_write().unwrap();
        let open = |name| tx.open_table(crate::catalog::definition(name));
        for (seq, status) in [(1, "completed"), (2, "error")] {
            let row = Message {
                id: format!("msg_image_{seq}").into(),
                session_id: s("ses_owner"),
                seq,
                type_: s("assistant"),
                time_created: 1,
                time_updated: 3,
                data: parse_json(&data.replace("HASH", &digest).replace(
                    "\"status\":\"completed\"",
                    &format!("\"status\":\"{status}\""),
                ))
                .unwrap(),
            };
            row.info().unwrap();
            open(MessageTable::NAME)
                .unwrap()
                .insert(
                    MessageTable::primary_key(&row).as_slice(),
                    MessageTable::encode(&row).unwrap().as_slice(),
                )
                .unwrap();
        }
        let count = replay(open, |key, bytes| {
            let reference = ReferenceTable::decode(bytes)?;
            assert_eq!(key, ReferenceTable::primary_key(&reference));
            assert_eq!(reference.owner, s("ses_owner"));
            assert_eq!(reference.hash, s(&digest));
            assert_eq!(reference.kind, GENERATED);
            assert_eq!(reference.position, 1);
            assert_eq!(reference.input, s("nano_banana"));
            assert_eq!(reference.file.domain()?.name, Some(s("edited.webp")));
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 1);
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
