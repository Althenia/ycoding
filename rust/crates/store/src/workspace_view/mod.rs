mod tables;
pub use tables::*;

use crate::session::codec;

use crate::{
    Client, Error, IndexOrder, IndexQuery, Snapshot, TableDeclaration, TableSpec, Write,
    analytics::facts::{self, Change, Fact, Position},
    digest::Digest,
    project::{Directory, DirectoryTable, Project, ProjectTable},
    session::{Session, SessionTable, codec::key},
};
use std::{
    ops::Bound,
    path::{Component, Path, PathBuf},
};
use ycoding_schema::{DomainEncode, JsonValue, LosslessString, stringify_json};

pub(crate) const PROJECT_INDEX: &str = "workspace_view_project_idx";
pub(crate) const SESSIONS_INDEX: &str = "workspace_view_sessions_idx";
pub const CONSUMER: &str = "workspace_view";
const BATCH: usize = 64;
const PAGE: usize = 256;

pub const TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<ViewTable>(),
    TableDeclaration::of::<SourceTable>(),
];

pub fn view_id(
    project: &LosslessString,
    directory: &LosslessString,
    workspace: Option<&LosslessString>,
) -> LosslessString {
    let tuple = JsonValue::Array(vec![
        project.encode(),
        directory.encode(),
        workspace.map_or(JsonValue::Null, DomainEncode::encode),
    ]);
    let mut digest = Digest::new();
    digest.update(format!("ycoding.remote.workspace.v1\0{}", stringify_json(&tuple)).as_bytes());
    format!("wsp_{}", digest.finish()).into()
}

pub fn normalize(directory: &LosslessString) -> Option<LosslessString> {
    let scalar = directory.to_utf8().ok()?;
    let absolute = std::path::absolute(scalar).ok()?;
    let mut path = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            part => path.push(part.as_os_str()),
        }
    }
    path.to_str().map(LosslessString::from)
}

fn label(project: Option<&Project>, directory: &LosslessString) -> Option<LosslessString> {
    project
        .and_then(|project| project.name.clone())
        .or_else(|| {
            directory.to_utf8().ok().map(|directory| {
                Path::new(&directory)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("")
                    .into()
            })
        })
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Place {
    project: LosslessString,
    directory: LosslessString,
    workspace: Option<LosslessString>,
}

fn session_place(row: &Session) -> Option<Place> {
    Some(Place {
        project: row.project_id.clone(),
        directory: normalize(&row.directory)?,
        workspace: row.workspace_id.clone(),
    })
}

fn project_place(row: &Project) -> Option<Place> {
    if row.id.as_str() == Some("global") || row.worktree.as_str() == Some("/") {
        return None;
    }
    Some(Place {
        project: row.id.clone(),
        directory: normalize(&row.worktree)?,
        workspace: None,
    })
}

fn directory_place(row: &Directory) -> Option<Place> {
    Some(Place {
        project: row.project_id.clone(),
        directory: normalize(&row.directory)?,
        workspace: None,
    })
}

fn adjust(tx: &mut Write<'_>, place: &Place, sessions: i64, declared: i64) -> Result<(), Error> {
    let id = view_id(&place.project, &place.directory, place.workspace.as_ref());
    let mut row = match tx.get::<ViewTable>(&key(&id))? {
        Some(row) => row,
        None => {
            let project = tx.get::<ProjectTable>(&key(&place.project))?;
            View {
                id: id.clone(),
                project_id: place.project.clone(),
                directory: place.directory.clone(),
                workspace_id: place.workspace.clone(),
                name: label(project.as_ref(), &place.directory),
                sessions: 0,
                declared: 0,
            }
        }
    };
    row.sessions += sessions;
    row.declared += declared;
    if row.sessions + row.declared <= 0 {
        tx.delete::<ViewTable>(&key(&id))?;
        return Ok(());
    }
    tx.put::<ViewTable>(&row)
}

fn rename(tx: &mut Write<'_>, project: &Project) -> Result<bool, Error> {
    let prefix = key(&project.id);
    let mut after = None;
    let mut changed = false;
    loop {
        let page = tx.index_range::<ViewTable>(
            PROJECT_INDEX,
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: Some(&prefix),
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: PAGE,
            },
        )?;
        let Some(last) = page.last() else {
            return Ok(changed);
        };
        after = Some(last.cursor.clone());
        for entry in page {
            let name = label(Some(project), &entry.record.directory);
            if entry.record.name != name {
                changed = true;
                tx.put::<ViewTable>(&View {
                    name,
                    ..entry.record
                })?;
            }
        }
    }
}

fn hex(bytes: &[u8]) -> LosslessString {
    bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        .into()
}

fn settle(
    tx: &mut Write<'_>,
    kind: &str,
    identity: &[u8],
    place: Option<Place>,
    sessions: i64,
    declared: i64,
) -> Result<bool, Error> {
    let kind = LosslessString::from(kind);
    let identity = hex(identity);
    let shadow = crate::tuple_key(&[
        crate::KeyPart::String(&kind),
        crate::KeyPart::String(&identity),
    ]);
    let old = tx.get::<SourceTable>(&shadow)?;
    let previous = old.as_ref().map(|row| Place {
        project: row.project_id.clone(),
        directory: row.directory.clone(),
        workspace: row.workspace_id.clone(),
    });
    if previous == place {
        return Ok(false);
    }
    if let Some(previous) = &previous {
        adjust(tx, previous, -sessions, -declared)?;
    }
    match place {
        Some(place) => {
            adjust(tx, &place, sessions, declared)?;
            tx.put::<SourceTable>(&Source {
                kind,
                identity,
                view_id: view_id(&place.project, &place.directory, place.workspace.as_ref()),
                project_id: place.project,
                directory: place.directory,
                workspace_id: place.workspace,
            })?;
        }
        None => {
            tx.delete::<SourceTable>(&shadow)?;
        }
    }
    Ok(true)
}

fn apply(tx: &mut Write<'_>, fact: &Fact) -> Result<bool, Error> {
    let removed = fact.change != Change::Put;
    match fact.kind.as_str() {
        Some("session") => {
            let place = if removed {
                None
            } else {
                tx.get::<SessionTable>(&fact.identity)?
                    .as_ref()
                    .and_then(session_place)
            };
            settle(tx, "session", &fact.identity, place, 1, 0)
        }
        Some("project") => {
            let project = if removed {
                None
            } else {
                tx.get::<ProjectTable>(&fact.identity)?
            };
            let placed = settle(
                tx,
                "project",
                &fact.identity,
                project.as_ref().and_then(project_place),
                0,
                1,
            )?;
            let renamed = match project {
                Some(project) => rename(tx, &project)?,
                None => false,
            };
            Ok(placed || renamed)
        }
        Some("project_directory") => {
            let place = if removed {
                None
            } else {
                tx.get::<DirectoryTable>(&fact.identity)?
                    .as_ref()
                    .and_then(directory_place)
            };
            settle(tx, "project_directory", &fact.identity, place, 0, 1)
        }
        _ => Ok(false),
    }
}

pub fn consume(client: &Client) -> Result<facts::Consumed, Error> {
    facts::consume(client, CONSUMER, BATCH, apply)
}

pub fn position(snapshot: &Snapshot) -> Result<Position, Error> {
    facts::position(snapshot, CONSUMER)
}

pub fn list(snapshot: &Snapshot, sessions_only: bool) -> Result<Vec<View>, Error> {
    if !sessions_only {
        return snapshot.scan::<ViewTable>(Bound::Unbounded, Bound::Unbounded, usize::MAX);
    }
    let mut rows = Vec::new();
    let mut after = None;
    loop {
        let page = snapshot.index_range::<ViewTable>(
            SESSIONS_INDEX,
            IndexQuery {
                lower: Bound::Unbounded,
                upper: Bound::Unbounded,
                prefix: None,
                order: IndexOrder::Ascending,
                after: after.as_ref(),
                limit: 1024,
            },
        )?;
        let Some(last) = page.last() else {
            return Ok(rows);
        };
        after = Some(last.cursor.clone());
        rows.extend(page.into_iter().map(|entry| entry.record));
    }
}

pub fn get(snapshot: &Snapshot, id: &LosslessString) -> Result<Option<View>, Error> {
    snapshot.get::<ViewTable>(&key(id))
}

pub fn reset(client: &Client) -> Result<(), Error> {
    loop {
        let drained = client
            .submit(|tx| {
                let views = tx.scan::<ViewTable>(Bound::Unbounded, Bound::Unbounded, PAGE)?;
                let sources = tx.scan::<SourceTable>(Bound::Unbounded, Bound::Unbounded, PAGE)?;
                for row in &views {
                    tx.delete::<ViewTable>(&ViewTable::primary_key(row))?;
                }
                for row in &sources {
                    tx.delete::<SourceTable>(&SourceTable::primary_key(row))?;
                }
                if views.is_empty() && sources.is_empty() {
                    facts::rewind(tx, CONSUMER)?;
                    return Ok(true);
                }
                Ok(false)
            })?
            .wait()?;
        if drained {
            return Ok(());
        }
    }
}
