use super::{PROJECT_INDEX, SESSIONS_INDEX};
use crate::{
    KeyPart,
    session::codec::{check, key, table, text},
    tuple_key,
};
use ycoding_schema::LosslessString;

table!(ViewTable, View, "workspace_view", {
    id: LosslessString, project_id: LosslessString, directory: LosslessString,
    workspace_id: Option<LosslessString>, name: Option<LosslessString>, sessions: i64, declared: i64
}, r, key(&r.id), &[
    crate::IndexDefinition::secondary(PROJECT_INDEX), crate::IndexDefinition::secondary(SESSIONS_INDEX)
], index, match index.name {
    PROJECT_INDEX => Ok(Some(key(&r.project_id))),
    SESSIONS_INDEX => Ok((r.sessions > 0).then(|| tuple_key(&[
        KeyPart::String(&r.project_id), KeyPart::String(&r.directory), text(&r.workspace_id)
    ]))),
    _ => Err(crate::Error::UnregisteredIndex)
}, {
    check(r.sessions >= 0 && r.declared >= 0 && r.sessions + r.declared > 0, "workspace_view_count_check")
}, tx, { let _ = tx; });

table!(SourceTable, Source, "workspace_view_source", {
    kind: LosslessString, identity: LosslessString, view_id: LosslessString, project_id: LosslessString,
    directory: LosslessString, workspace_id: Option<LosslessString>
}, r, tuple_key(&[KeyPart::String(&r.kind), KeyPart::String(&r.identity)]), &[], index, {
    let _ = (index, r); Err(crate::Error::UnregisteredIndex)
}, Ok::<_, crate::Error>(()), tx, { let _ = tx; });
