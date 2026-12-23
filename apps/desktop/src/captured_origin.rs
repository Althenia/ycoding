use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

#[cfg(any(target_os = "macos", test))]
use crate::ui::{Read, State};

use crate::{
    companion::Owner,
    workspace::{
        FileChange, INVALID_DATA, Lease, Workspace, WorkspaceError, array, field, integer,
        session_scope, text,
    },
};

#[derive(Clone, Debug, PartialEq)]
pub struct CapturedOrigins {
    pub owner: Owner,
    pub groups: Vec<Group>,
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub message: String,
    pub path: String,
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
    pub files: Vec<File>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub path: String,
    pub patch: Option<String>,
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn current(state: &State) -> Option<&CapturedOrigins> {
    let Read::Ready(data) = &state.chat.captured_origins else {
        return None;
    };
    let live_or_reconnecting = matches!(
        state.connection.phase,
        crate::ui::ConnectionPhase::Ready { .. } | crate::ui::ConnectionPhase::Reconnecting
    );
    (state.page == crate::ui::Page::Chat
        && live_or_reconnecting
        && state.chat.selected_session.as_ref() == Some(&data.owner.session)
        && state
            .chat
            .session
            .as_ref()
            .is_some_and(|session| session.id == data.owner.session))
    .then_some(data.as_ref())
}

pub(crate) async fn read(
    workspace: &Workspace,
    owner: Owner,
    directory: Option<&str>,
) -> Result<CapturedOrigins, WorkspaceError> {
    let lease = workspace.lease(Some(owner.revision), false)?;
    let (groups, partial) = groups(workspace, &lease, &owner.session, directory, Some(3)).await?;
    Ok(CapturedOrigins {
        owner,
        groups,
        partial,
    })
}

async fn groups(
    workspace: &Workspace,
    lease: &Lease,
    session: &str,
    directory: Option<&str>,
    pages: Option<usize>,
) -> Result<(Vec<Group>, bool), WorkspaceError> {
    let mut groups = Vec::new();
    let mut payload = json!({});
    let mut seen = BTreeSet::new();
    loop {
        let response = workspace
            .read(
                lease,
                "session.capturedChanges.list",
                session_scope(session),
                json!({ "payload": payload }),
            )
            .await?;
        groups.extend(page(&response, directory)?);
        let Some(cursor) = response
            .pointer("/cursor/next")
            .filter(|value| !value.is_null())
        else {
            return Ok((groups, false));
        };
        let cursor = cursor
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or(INVALID_DATA)?;
        if !seen.insert(cursor.to_owned()) {
            return Err(INVALID_DATA);
        }
        if pages.is_some_and(|limit| seen.len() >= limit) {
            return Ok((groups, true));
        }
        payload = json!({ "cursor": cursor });
    }
}

pub(crate) async fn session_files(
    workspace: &Workspace,
    lease: &Lease,
    session: &str,
    directory: Option<&str>,
    recorded: Vec<FileChange>,
) -> Result<Vec<FileChange>, WorkspaceError> {
    let (groups, _) = groups(workspace, lease, session, directory, None).await?;
    let mut files = recorded;
    let mut positions = files
        .iter()
        .enumerate()
        .map(|(position, file)| (file.path.clone(), position))
        .collect::<BTreeMap<_, _>>();
    for change in groups.iter().flat_map(changes) {
        match positions.get(&change.path) {
            Some(&position) => files[position] = change,
            None => {
                positions.insert(change.path.clone(), files.len());
                files.push(change);
            }
        }
    }
    Ok(files)
}

fn changes(group: &Group) -> Vec<FileChange> {
    let mut paths = Vec::<&str>::new();
    for file in &group.files {
        if !paths.contains(&file.path.as_str()) {
            paths.push(&file.path);
        }
    }
    if paths.is_empty() {
        paths.push(&group.path);
    }
    let single = paths.len() == 1;
    paths
        .into_iter()
        .map(|path| {
            let mut patch = String::new();
            for part in group
                .files
                .iter()
                .filter(|file| file.path == path)
                .filter_map(|file| file.patch.as_deref())
            {
                if !patch.is_empty() && !patch.ends_with('\n') {
                    patch.push('\n');
                }
                patch.push_str(part);
            }
            let lines = |sign: char, header: &str| {
                patch
                    .lines()
                    .filter(|line| line.starts_with(sign) && !line.starts_with(header))
                    .count() as u64
            };
            let (additions, deletions) = if single {
                (group.additions, group.deletions)
            } else {
                (lines('+', "+++ "), lines('-', "--- "))
            };
            FileChange {
                path: path.into(),
                patch,
                additions,
                deletions,
            }
        })
        .collect()
}

pub(crate) fn page(
    response: &Value,
    directory: Option<&str>,
) -> Result<Vec<Group>, WorkspaceError> {
    let mut groups = Vec::new();
    for group in array(field(response, "data")?)? {
        let Some(path) = inside(text(group, "path")?, directory) else {
            continue;
        };
        let mut files = Vec::new();
        for file in array(field(group, "files")?)? {
            let Some(file_path) = inside(text(file, "path")?, directory) else {
                continue;
            };
            files.push(File {
                path: file_path,
                patch: if file["unavailable"].as_bool() == Some(true) {
                    None
                } else {
                    Some(text(file, "diff")?.into())
                },
            });
        }
        groups.push(Group {
            message: text(group, "placementMessageID")?.into(),
            path,
            status: text(group, "status")?.into(),
            additions: integer(group, "additions")?,
            deletions: integer(group, "deletions")?,
            files,
        });
    }
    Ok(groups)
}

fn inside(path: &str, directory: Option<&str>) -> Option<String> {
    let path = std::path::Path::new(path);
    let relative = if path.is_absolute() {
        path.strip_prefix(directory?).ok()?
    } else {
        path
    };
    let mut depth = 0usize;
    for component in relative.components() {
        match component {
            std::path::Component::Normal(_) => depth += 1,
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => depth = depth.checked_sub(1)?,
            _ => return None,
        }
    }
    (depth > 0).then(|| relative.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_origin_projection_requires_the_live_generation_and_selected_session() {
        let mut state = State {
            page: crate::ui::Page::Chat,
            ..State::default()
        };
        state.connection.phase = crate::ui::ConnectionPhase::Ready {
            revision: 2,
            version: "test".into(),
            pid: 1,
        };
        state.connection.generation = 9;
        state.chat.selected_session = Some("ses_origin".into());
        state.chat.session = Some(crate::ui::SessionRow {
            id: "ses_origin".into(),
            title: "Origin".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 0,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: false,
            waiting: false,
        });
        state.chat.captured_origins = Read::Ready(std::sync::Arc::new(CapturedOrigins {
            owner: Owner::current(&state).unwrap(),
            groups: vec![],
            partial: false,
        }));
        assert!(current(&state).is_some());
        state.chat.selected_session = Some("ses_other".into());
        assert!(current(&state).is_none());
        state.chat.selected_session = Some("ses_origin".into());
        state.connection.generation += 1;
        state.connection.phase = crate::ui::ConnectionPhase::Reconnecting;
        assert!(current(&state).is_some());
        state.connection.phase = crate::ui::ConnectionPhase::Ready {
            revision: 3,
            version: "test".into(),
            pid: 1,
        };
        assert!(current(&state).is_some());
        state.connection.phase = crate::ui::ConnectionPhase::Connecting;
        assert!(current(&state).is_none());
    }

    #[test]
    fn captured_origin_uses_reported_counts_and_respects_unavailable_patches() {
        let data = page(
            &json!({"data": [{
                "placementMessageID":"msg_exact", "path":"src/lib.rs", "status":"modified",
                "additions":7, "deletions":3, "files":[
                    {"path":"src/lib.rs", "diff":"+a"},
                    {"path":"src/lib.rs", "diff":"", "unavailable":true}
                ]
            }]}),
            None,
        )
        .unwrap();
        let group = &data[0];
        assert_eq!(group.message, "msg_exact");
        assert_eq!(group.status, "modified");
        assert_eq!((group.additions, group.deletions), (7, 3));
        assert_eq!(group.files[0].patch.as_deref(), Some("+a"));
        assert_eq!(group.files[1].patch, None);
    }

    #[test]
    fn captured_origin_keeps_only_changes_inside_the_session_repository() {
        let group = |path: &str| {
            json!({"placementMessageID":"msg_edit", "path":path, "status":"modified",
                "additions":1, "deletions":0, "files":[{"path":path, "diff":"+a"}]})
        };
        let response = json!({"data": [
            group("src/lib.rs"),
            group("/Users/me/.ycoding/data/tasks/ses_1/ledger.md"),
            group("/work/repo/apps/web/main.ts"),
            group("/work/repository-copy/notes.md"),
            group("../outside.rs"),
            group("src/../../escape.rs"),
        ]});
        let paths = |directory| {
            page(&response, directory)
                .unwrap()
                .into_iter()
                .map(|group| {
                    assert_eq!(group.files.len(), 1);
                    assert_eq!(group.files[0].path, group.path);
                    group.path
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            paths(Some("/work/repo")),
            ["src/lib.rs", "apps/web/main.ts"]
        );
        assert_eq!(
            paths(Some("/work/repo/")),
            ["src/lib.rs", "apps/web/main.ts"]
        );
        assert_eq!(paths(None), ["src/lib.rs"]);
    }
}
