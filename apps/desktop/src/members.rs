use crate::ui::{MemberChange, Participant, ProjectGroup, SessionRow};
use serde_json::Value;

pub const NO_CANDIDATES: &str = "No loaded Session can be added.";
pub const FOLDER_HINT: &str =
    "Any folder works, Git repository or not. The Session uses the exact path.";

pub fn parse_group(value: &Value) -> Option<ProjectGroup> {
    let participant = |value: &Value| {
        Some(Participant {
            session_id: value.get("sessionID")?.as_str()?.into(),
            title: value.get("title")?.as_str()?.into(),
            directory: value.get("directory")?.as_str()?.into(),
            state: value.get("state")?.as_str()?.into(),
        })
    };
    Some(ProjectGroup {
        id: value.get("id")?.as_str()?.into(),
        name: value.get("name")?.as_str()?.into(),
        revision: value.get("revision")?.as_u64()?,
        active: value.get("active")?.as_bool()?,
        master: participant(value.get("master")?)?,
        members: value
            .get("members")?
            .as_array()?
            .iter()
            .map(participant)
            .collect::<Option<_>>()?,
    })
}

pub fn roster(group: &ProjectGroup) -> Vec<(&Participant, &'static str)> {
    std::iter::once((&group.master, "Master"))
        .chain(group.members.iter().map(|member| (member, "Member")))
        .collect()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemberAction {
    Add(String),
    Remove(String),
    Delete(String),
    New { directory: String, title: String },
}

pub fn candidates<'a>(group: &ProjectGroup, sessions: &'a [SessionRow]) -> Vec<&'a SessionRow> {
    sessions
        .iter()
        .filter(|item| {
            item.parent_id.is_none()
                && !item.archived
                && item.id != group.master.session_id
                && !group
                    .members
                    .iter()
                    .any(|member| member.session_id == item.id)
        })
        .collect()
}

pub fn eligible_note(group: &ProjectGroup, sessions: &[SessionRow]) -> String {
    format!(
        "Attach a running root Session from any directory without restarting it. {} eligible of {} Sessions loaded in the rail. Load more Sessions in the rail to add others.",
        crate::team::count(candidates(group, sessions).len() as u64),
        crate::team::count(sessions.len() as u64)
    )
}

pub fn new_directory_project_confirmation(name: &str, directory: &str) -> String {
    format!(
        "Create project {name} with a new Master Session in {directory}? A missing folder is created."
    )
}

pub fn session_directory(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with('~')
        || path.starts_with("\\\\")
        || bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
}

pub fn member_change(
    group: &ProjectGroup,
    sessions: &[SessionRow],
    disabled: bool,
    action: MemberAction,
) -> Option<Result<(MemberChange, String), &'static str>> {
    if disabled {
        return None;
    }
    let (id, remove) = match action {
        MemberAction::New { directory, title } => {
            return Some(new_member(group, &directory, &title));
        }
        MemberAction::Add(id) => {
            let Some(candidate) = candidates(group, sessions)
                .into_iter()
                .find(|item| item.id == id)
            else {
                return Some(Err(
                    "Choose a loaded Session that is not already in the project.",
                ));
            };
            return Some(Ok((
                MemberChange::Attach {
                    project: group.id.clone(),
                    session_id: candidate.id.clone(),
                },
                format!(
                    "Attach “{}” as a member of project “{}”? The Session keeps running and keeps its history; it is not restarted.",
                    candidate.title, group.name
                ),
            )));
        }
        MemberAction::Remove(id) => (id, true),
        MemberAction::Delete(id) => (id, false),
    };
    if id == group.master.session_id {
        return Some(Err(
            "The master Session cannot be removed or deleted here. Change the master in project settings first.",
        ));
    }
    let Some(member) = group.members.iter().find(|member| member.session_id == id) else {
        return Some(Err(
            "This Session is no longer a member of the project. Refresh projects.",
        ));
    };
    Some(Ok(if remove {
        (
            MemberChange::Detach {
                project: group.id.clone(),
                session_id: member.session_id.clone(),
            },
            format!(
                "Remove “{}” from project “{}”? The Session and its stored data stay available in Sessions.",
                member.title, group.name
            ),
        )
    } else {
        (
            MemberChange::Delete {
                project: group.id.clone(),
                project_revision: group.revision,
                session_id: member.session_id.clone(),
            },
            format!(
                "Delete member Session “{}”? This permanently deletes its stored Session data, including its transcript, and removes it from project “{}”.",
                member.title, group.name
            ),
        )
    }))
}

fn new_member(
    group: &ProjectGroup,
    directory: &str,
    title: &str,
) -> Result<(MemberChange, String), &'static str> {
    let directory = directory.trim();
    if directory.is_empty() {
        return Err("Choose a folder for the new member Session.");
    }
    if !session_directory(directory) {
        return Err(
            "Enter an absolute folder path on the backend machine (such as /srv/app, C:\\Work or \\\\server\\share\\dir), or one starting with ~.",
        );
    }
    let title = title.trim();
    let titled = if title.is_empty() {
        String::new()
    } else {
        format!(" titled “{title}”")
    };
    Ok((
        MemberChange::New {
            project: group.id.clone(),
            project_revision: group.revision,
            directory: directory.into(),
            title: (!title.is_empty()).then(|| title.into()),
        },
        format!(
            "Create a new Session{titled} in {directory} and add it as a member of project “{}”? A missing folder is created.",
            group.name
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn group() -> ProjectGroup {
        parse_group(&json!({
            "id": "grp_1",
            "name": "Launch",
            "revision": 7,
            "active": true,
            "master": {"sessionID": "ses_master", "title": "Lead", "directory": "/srv/app", "state": "running", "lastActivity": 1},
            "members": [{"sessionID": "ses_member", "title": "Docs", "directory": "/srv/docs", "state": "idle", "lastActivity": 2}],
            "settings": {},
        }))
        .unwrap()
    }

    fn row(id: &str, parent: Option<&str>, archived: bool) -> SessionRow {
        SessionRow {
            id: id.into(),
            title: format!("Title {id}"),
            directory: None,
            parent_id: parent.map(str::to_owned),
            origin: None,
            activity: 0,
            archived,
            pinned: false,
            ordinary: true,
            status_known: false,
            running: false,
            waiting: false,
        }
    }

    #[test]
    fn groups_parse_and_candidates_exclude_taken_children_and_archived() {
        let group = group();
        assert_eq!(
            roster(&group)
                .iter()
                .map(|(member, role)| (member.session_id.as_str(), *role))
                .collect::<Vec<_>>(),
            vec![("ses_master", "Master"), ("ses_member", "Member")]
        );
        assert!(parse_group(&json!({"id": "grp"})).is_none());
        let sessions = [
            row("ses_master", None, false),
            row("ses_member", None, false),
            row("ses_child", Some("ses_master"), false),
            row("ses_old", None, true),
            row("ses_free", None, false),
        ];
        let found: Vec<_> = candidates(&group, &sessions)
            .iter()
            .map(|item| item.id.as_str())
            .collect();
        assert_eq!(found, vec!["ses_free"]);
        assert_eq!(
            eligible_note(&group, &sessions),
            "Attach a running root Session from any directory without restarting it. 1 eligible of 5 Sessions loaded in the rail. Load more Sessions in the rail to add others."
        );
    }

    #[test]
    fn member_actions_confirm_with_bun_wording_and_reject_the_master() {
        let group = group();
        let sessions = [row("ses_free", None, false)];
        assert_eq!(
            member_change(
                &group,
                &sessions,
                true,
                MemberAction::Add("ses_free".into())
            ),
            None
        );
        assert_eq!(
            member_change(&group, &sessions, false, MemberAction::Add("ses_free".into())),
            Some(Ok((
                MemberChange::Attach {
                    project: "grp_1".into(),
                    session_id: "ses_free".into()
                },
                "Attach “Title ses_free” as a member of project “Launch”? The Session keeps running and keeps its history; it is not restarted.".into()
            )))
        );
        assert_eq!(
            member_change(
                &group,
                &sessions,
                false,
                MemberAction::Add("ses_member".into())
            ),
            Some(Err(
                "Choose a loaded Session that is not already in the project."
            ))
        );
        assert_eq!(
            member_change(
                &group,
                &sessions,
                false,
                MemberAction::Remove("ses_master".into())
            ),
            Some(Err(
                "The master Session cannot be removed or deleted here. Change the master in project settings first."
            ))
        );
        assert_eq!(
            member_change(
                &group,
                &sessions,
                false,
                MemberAction::Delete("ses_gone".into())
            ),
            Some(Err(
                "This Session is no longer a member of the project. Refresh projects."
            ))
        );
        assert_eq!(
            member_change(&group, &sessions, false, MemberAction::Remove("ses_member".into())),
            Some(Ok((
                MemberChange::Detach {
                    project: "grp_1".into(),
                    session_id: "ses_member".into()
                },
                "Remove “Docs” from project “Launch”? The Session and its stored data stay available in Sessions.".into()
            )))
        );
        assert_eq!(
            member_change(&group, &sessions, false, MemberAction::Delete("ses_member".into())),
            Some(Ok((
                MemberChange::Delete {
                    project: "grp_1".into(),
                    project_revision: 7,
                    session_id: "ses_member".into()
                },
                "Delete member Session “Docs”? This permanently deletes its stored Session data, including its transcript, and removes it from project “Launch”.".into()
            )))
        );
    }

    #[test]
    fn new_members_need_an_absolute_or_home_folder() {
        let group = group();
        let new = |directory: &str, title: &str| {
            member_change(
                &group,
                &[],
                false,
                MemberAction::New {
                    directory: directory.into(),
                    title: title.into(),
                },
            )
            .unwrap()
        };
        assert_eq!(
            new("  ", ""),
            Err("Choose a folder for the new member Session.")
        );
        assert!(new("relative/dir", "").is_err());
        assert_eq!(
            new(" /srv/new ", " Notes "),
            Ok((
                MemberChange::New {
                    project: "grp_1".into(),
                    project_revision: 7,
                    directory: "/srv/new".into(),
                    title: Some("Notes".into())
                },
                "Create a new Session titled “Notes” in /srv/new and add it as a member of project “Launch”? A missing folder is created.".into()
            ))
        );
        assert_eq!(
            new("~/work", "").unwrap().1,
            "Create a new Session in ~/work and add it as a member of project “Launch”? A missing folder is created."
        );
        for path in ["C:\\Work", "c:/work", "\\\\server\\share\\dir", "~"] {
            assert!(session_directory(path), "{path}");
        }
        assert!(!session_directory("C:"));
        assert_eq!(
            new_directory_project_confirmation("Launch", "/srv/app"),
            "Create project Launch with a new Master Session in /srv/app? A missing folder is created."
        );
    }
}
