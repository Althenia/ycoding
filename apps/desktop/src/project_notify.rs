use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::preferences::{read_bounded, write_atomic};
use crate::ui::ProjectGroup;

const UNREADABLE: &str =
    "Saved notification choices for projects could not be read. All sessions notify.";
const UNSAVED: &str = "The notification choice could not be saved, so it was not changed.";
const PARENT_LIMIT: usize = 16;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    All,
    Coordinators,
    Selected,
}

impl Scope {
    pub const ALL: [Self; 3] = [Self::All, Self::Coordinators, Self::Selected];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All sessions",
            Self::Coordinators => "All masters",
            Self::Selected => "Selected masters",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    scope: Scope,
    selected: Vec<String>,
    master: String,
    members: Vec<String>,
}

impl Choice {
    fn holds(&self, session: &str) -> bool {
        self.master == session || self.members.iter().any(|member| member == session)
    }

    fn allows(&self, session: &str) -> bool {
        match self.scope {
            Scope::All => true,
            Scope::Coordinators => self.master == session,
            Scope::Selected => {
                self.master == session && self.selected.iter().any(|id| id == session)
            }
        }
    }
}

pub struct Store {
    path: PathBuf,
    projects: BTreeMap<String, Choice>,
    notice: Option<&'static str>,
}

#[cfg(target_os = "macos")]
impl gpui::Global for Store {}

impl Store {
    pub fn load(path: PathBuf) -> Self {
        let (projects, notice) = match Self::read(&path) {
            Ok(projects) => (projects, None),
            Err(notice) => (BTreeMap::new(), Some(notice)),
        };
        Self {
            path,
            projects,
            notice,
        }
    }

    fn read(path: &Path) -> Result<BTreeMap<String, Choice>, &'static str> {
        match read_bounded(path).map_err(|()| UNREADABLE)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| UNREADABLE),
            None => Ok(BTreeMap::new()),
        }
    }

    pub fn notice(&self) -> Option<&'static str> {
        self.notice
    }

    pub fn scope(&self, project: &str) -> Scope {
        self.projects
            .get(project)
            .map_or(Scope::All, |choice| choice.scope)
    }

    pub fn selects(&self, project: &str, session: &str) -> bool {
        self.projects
            .get(project)
            .is_some_and(|choice| choice.selected.iter().any(|id| id == session))
    }

    pub fn set_scope(&mut self, project: &ProjectGroup, scope: Scope) -> Result<(), &'static str> {
        let selected = self
            .projects
            .get(&project.id)
            .filter(|choice| scope == Scope::Selected && choice.scope == Scope::Selected)
            .map_or_else(Vec::new, |choice| choice.selected.clone());
        self.store(project, scope, selected)
    }

    pub fn toggle_master(&mut self, project: &ProjectGroup) -> Result<(), &'static str> {
        let master = &project.master.session_id;
        let selected = if self.selects(&project.id, master) {
            Vec::new()
        } else {
            vec![master.clone()]
        };
        self.store(project, Scope::Selected, selected)
    }

    fn store(
        &mut self,
        project: &ProjectGroup,
        scope: Scope,
        selected: Vec<String>,
    ) -> Result<(), &'static str> {
        let mut projects = self.projects.clone();
        if scope == Scope::All {
            projects.remove(&project.id);
        } else {
            projects.insert(
                project.id.clone(),
                Choice {
                    scope,
                    selected,
                    master: project.master.session_id.clone(),
                    members: members(project),
                },
            );
        }
        self.write(projects)
    }

    fn write(&mut self, projects: BTreeMap<String, Choice>) -> Result<(), &'static str> {
        let mut bytes = serde_json::to_vec(&projects).map_err(|_| UNSAVED)?;
        bytes.push(b'\n');
        write_atomic(&self.path, &bytes, "project-notify").map_err(|()| UNSAVED)?;
        self.projects = projects;
        self.notice = None;
        Ok(())
    }

    pub fn stale(&self, groups: &[ProjectGroup]) -> bool {
        groups.iter().any(|group| {
            self.projects.get(&group.id).is_some_and(|choice| {
                choice.master != group.master.session_id || choice.members != members(group)
            })
        })
    }

    pub fn follow(&mut self, groups: &[ProjectGroup]) {
        let mut projects = self.projects.clone();
        for group in groups {
            if let Some(choice) = projects.get_mut(&group.id) {
                choice.master = group.master.session_id.clone();
                choice.members = members(group);
            }
        }
        if let Err(notice) = self.write(projects.clone()) {
            self.projects = projects;
            self.notice = Some(notice);
        }
    }

    pub fn delivers(&self, session: &str, parent: impl Fn(&str) -> Option<String>) -> bool {
        let mut top = session.to_owned();
        for _ in 0..PARENT_LIMIT {
            match parent(&top) {
                Some(next) => top = next,
                None => break,
            }
        }
        self.projects
            .values()
            .find(|choice| choice.holds(&top))
            .is_none_or(|choice| choice.allows(&top))
    }
}

fn members(project: &ProjectGroup) -> Vec<String> {
    project
        .members
        .iter()
        .map(|member| member.session_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Participant;

    fn project(id: &str, master: &str, member: &str) -> ProjectGroup {
        let participant = |session: &str| Participant {
            session_id: session.into(),
            title: session.into(),
            directory: "/synthetic".into(),
            state: "idle".into(),
        };
        ProjectGroup {
            id: id.into(),
            name: id.into(),
            outcome: None,
            revision: 1,
            active: true,
            master: participant(master),
            members: vec![participant(member)],
        }
    }

    fn path(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-project-notify-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory.join("project-notify.json")
    }

    fn child_of_member(session: &str) -> Option<String> {
        (session == "ses_child").then(|| "ses_member".to_owned())
    }

    #[test]
    fn a_project_choice_is_kept_after_a_restart() {
        let path = path("restart");
        let group = project("group", "ses_master", "ses_member");
        let mut store = Store::load(path.clone());
        assert_eq!(store.scope("group"), Scope::All);
        store.set_scope(&group, Scope::Coordinators).unwrap();
        let restarted = Store::load(path.clone());
        assert_eq!(restarted.scope("group"), Scope::Coordinators);
        assert!(!restarted.delivers("ses_member", child_of_member));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn each_choice_lets_through_and_holds_back_the_right_session() {
        let path = path("choices");
        let group = project("group", "ses_master", "ses_member");
        let mut store = Store::load(path.clone());
        let delivered = |store: &Store| {
            ["ses_master", "ses_member", "ses_child"]
                .map(|session| store.delivers(session, child_of_member))
        };
        assert_eq!(delivered(&store), [true, true, true]);
        store.set_scope(&group, Scope::Coordinators).unwrap();
        assert_eq!(delivered(&store), [true, false, false]);
        store.set_scope(&group, Scope::Selected).unwrap();
        assert_eq!(delivered(&store), [false, false, false]);
        store.toggle_master(&group).unwrap();
        assert_eq!(delivered(&store), [true, false, false]);
        store.set_scope(&group, Scope::All).unwrap();
        assert_eq!(delivered(&store), [true, true, true]);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_subagent_counts_as_its_topmost_parent() {
        let path = path("subagents");
        let group = project("group", "ses_master", "ses_member");
        let mut store = Store::load(path.clone());
        let parent = |session: &str| match session {
            "ses_grandchild" => Some("ses_child_of_master".to_owned()),
            "ses_child_of_master" => Some("ses_master".to_owned()),
            "ses_child_of_member" => Some("ses_member".to_owned()),
            _ => None,
        };
        let delivered = |store: &Store| {
            [
                "ses_child_of_master",
                "ses_grandchild",
                "ses_child_of_member",
            ]
            .map(|session| store.delivers(session, parent))
        };
        assert_eq!(store.scope("group"), Scope::All);
        assert_eq!(delivered(&store), [true, true, true]);
        store.set_scope(&group, Scope::Coordinators).unwrap();
        assert_eq!(delivered(&store), [true, true, false]);
        store.set_scope(&group, Scope::Selected).unwrap();
        assert_eq!(delivered(&store), [false, false, false]);
        store.toggle_master(&group).unwrap();
        assert_eq!(delivered(&store), [true, true, false]);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn another_project_and_unrelated_sessions_are_unaffected() {
        let path = path("others");
        let mut store = Store::load(path.clone());
        store
            .set_scope(&project("quiet", "ses_a", "ses_b"), Scope::Selected)
            .unwrap();
        assert!(!store.delivers("ses_a", |_| None));
        assert!(store.delivers("ses_other_master", |_| None));
        assert!(store.delivers("ses_other_member", |_| None));
        assert!(store.delivers("", |_| None));
        assert_eq!(store.scope("other"), Scope::All);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
