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
    Ok(whole_session(recorded, &groups))
}

fn whole_session(recorded: Vec<FileChange>, groups: &[Group]) -> Vec<FileChange> {
    let mut captured = Vec::<Option<FileChange>>::new();
    let mut positions = BTreeMap::<String, usize>::new();
    for change in groups.iter().flat_map(changes) {
        match positions.get(&change.path) {
            Some(&position) => {
                if let Some(file) = &mut captured[position] {
                    append(&mut file.patch, &change.patch);
                    file.additions += change.additions;
                    file.deletions += change.deletions;
                    file.latest_only |= change.latest_only;
                }
            }
            None => {
                positions.insert(change.path.clone(), captured.len());
                captured.push(Some(change));
            }
        }
    }
    for row in &recorded {
        let Some(file) = positions
            .get(&row.path)
            .and_then(|&position| captured[position].as_mut())
        else {
            continue;
        };
        let shown_already = {
            let shown = changed_lines(&file.patch).collect::<BTreeSet<_>>();
            changed_lines(&row.patch).all(|line| shown.contains(line))
        };
        if shown_already {
            continue;
        }
        append(&mut file.patch, &row.patch);
        if !file.latest_only {
            file.additions += row.additions;
            file.deletions += row.deletions;
            file.latest_only = true;
        }
    }
    let mut files = Vec::new();
    for mut file in recorded {
        match positions.get(&file.path) {
            Some(&position) => files.extend(captured[position].take()),
            None => {
                file.latest_only = true;
                files.push(file);
            }
        }
    }
    files.extend(captured.into_iter().flatten());
    files
}

fn append(patch: &mut String, part: &str) {
    if !patch.is_empty() && !patch.ends_with('\n') {
        patch.push('\n');
    }
    patch.push_str(part);
}

fn changed_lines(patch: &str) -> impl Iterator<Item = &str> {
    patch.lines().filter(|line| {
        line.starts_with('+') && !line.starts_with("+++ ")
            || line.starts_with('-') && !line.starts_with("--- ")
    })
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
            let mut latest_only = false;
            for file in group.files.iter().filter(|file| file.path == path) {
                match &file.patch {
                    Some(part) => append(&mut patch, part),
                    None => latest_only = true,
                }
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
                latest_only,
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
    fn a_file_the_prompts_do_not_wholly_cover_is_marked_and_keeps_every_line_read() {
        let turn = |path: &str, file: serde_json::Value| {
            json!({"placementMessageID":"msg_first", "path":path, "status":"modified",
                "additions":1, "deletions":0, "files":[file]})
        };
        let groups = page(
            &json!({"data": [
                turn("shared.md", json!({"path":"shared.md", "diff":"@@ -0,0 +1 @@\n+mine"})),
                turn("lost.md", json!({"path":"lost.md", "unavailable":true})),
                turn("own.md", json!({"path":"own.md", "diff":"@@ -0,0 +1 @@\n+own"})),
            ]}),
            None,
        )
        .unwrap();
        let row = |path: &str, patch: &str| FileChange {
            path: path.into(),
            patch: patch.into(),
            additions: 1,
            deletions: 0,
            latest_only: false,
        };
        let recorded = vec![
            row("shared.md", "@@ -0,0 +1 @@\n+mine"),
            row("shared.md", "@@ -1 +1,2 @@\n+a subagent's"),
            row("lost.md", "+latest"),
            row("own.md", "@@ -0,0 +1 @@\n+own"),
            row("../outside.md", "+latest outside"),
        ];
        let shown = whole_session(recorded, &groups)
            .into_iter()
            .map(|file| (file.path, file.patch, file.additions, file.latest_only))
            .collect::<Vec<_>>();
        let expected = [
            (
                "shared.md",
                "@@ -0,0 +1 @@\n+mine\n@@ -1 +1,2 @@\n+a subagent's",
                2,
                true,
            ),
            ("lost.md", "+latest", 1, true),
            ("own.md", "@@ -0,0 +1 @@\n+own", 1, false),
            ("../outside.md", "+latest outside", 1, true),
        ]
        .map(|(path, patch, additions, latest)| {
            (path.to_owned(), patch.to_owned(), additions, latest)
        });
        assert_eq!(shown, expected);
    }

    #[test]
    fn a_file_changed_in_several_turns_shows_every_turn_with_summed_counts() {
        let turn = |message: &str, path: &str, diff: &str, additions: u64, deletions: u64| {
            json!({"placementMessageID":message, "path":path, "status":"modified",
                "additions":additions, "deletions":deletions,
                "files":[{"path":path, "diff":diff}]})
        };
        let groups = page(
            &json!({"data": [
                turn("msg_first", "CHANGELOG.md", "@@ -0,0 +1 @@\n+first entry", 1, 0),
                turn("msg_first", "README.md", "@@ -1 +1 @@\n-old\n+new", 1, 1),
                turn("msg_second", "CHANGELOG.md", "@@ -1 +1,2 @@\n first entry\n+second entry", 1, 0),
            ]}),
            None,
        )
        .unwrap();
        let file = |path: &str, patch: &str, additions: u64, deletions: u64| FileChange {
            path: path.into(),
            patch: patch.into(),
            additions,
            deletions,
            latest_only: false,
        };
        let recorded = vec![
            file("CHANGELOG.md", "latest only", 2, 0),
            file("CHANGELOG.md", "another Session's row", 1, 0),
            file("notes.md", "+kept", 1, 0),
        ];

        assert_eq!(
            whole_session(recorded, &groups),
            vec![
                file(
                    "CHANGELOG.md",
                    "@@ -0,0 +1 @@\n+first entry\n@@ -1 +1,2 @@\n first entry\n+second entry",
                    2,
                    0,
                ),
                FileChange {
                    latest_only: true,
                    ..file("notes.md", "+kept", 1, 0)
                },
                file("README.md", "@@ -1 +1 @@\n-old\n+new", 1, 1),
            ]
        );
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
