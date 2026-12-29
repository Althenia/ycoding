use crate::{
    chrome::ACTIVE,
    confirm::Confirm,
    project_form::{Edit, Row, Style},
    project_members::{self, Mode, Pane},
    projects::{
        Canvas, Confirmation, DELEGATED_CATEGORIES, ERROR, INFO, Master, NOTIFICATION_KINDS,
        Outcome, Project, Projects, QUIET, SELECTED, SELECTED_TEXT, TEXT, Target, WARNING, Write,
        created_label, delegation_summary, middle, narrowing_error, parse_concurrency,
        parse_expiry, parse_list, parse_outcome, picker_rows, recent_directories, wrap,
    },
    terminal::Key,
};
use serde_json::{Value, json};
use unicode_width::UnicodeWidthStr;

pub(crate) const SECTIONS: [&str; 4] = ["General", "Members", "Delegation", "Notifications"];
const NOTIFICATIONS: &str = "all Sessions";
const CHOICES_SHOWN: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    List,
    Home,
    New,
    Settings,
    Members,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Route,
    Pane,
}

pub(crate) struct Recovery {
    pub message: String,
    pub session: Option<String>,
}

#[derive(Default)]
pub(crate) struct Draft {
    pub name: String,
    pub outcome: String,
    pub fresh: bool,
    pub master: Option<String>,
    pub search: String,
    pub directory: String,
    pub title: String,
}

impl Projects {
    fn count(&self) -> usize {
        self.items.as_ref().map_or(0, Vec::len)
    }

    fn pane_active(&self) -> bool {
        self.view == View::Members || (self.view == View::Settings && self.section == 1)
    }

    fn sync_pane(&mut self) {
        if !self.pane_active() {
            self.pane = None;
            return;
        }
        if self.pane.is_some() {
            return;
        }
        let mode = if self.view == View::Members {
            self.entry
        } else {
            Mode::Members
        };
        self.pane = self
            .project_ref()
            .map(|project| Pane::new(project, self.current.as_deref(), mode));
    }

    pub(crate) fn project_ref(&self) -> Option<&Project> {
        self.items.as_ref()?.get(self.cursor_index())
    }

    pub fn rows(&self) -> Vec<Row> {
        match self.view {
            View::New => self.new_rows(),
            View::Settings => self.settings_rows(),
            _ => Vec::new(),
        }
    }

    fn new_rows(&self) -> Vec<Row> {
        let draft = &self.draft;
        let busy = self.busy.is_some();
        let locked = self.recovery.is_some();
        let retry = self
            .recovery
            .as_ref()
            .is_none_or(|recovery| recovery.session.is_some());
        let mut rows = vec![
            Row::item("name", "Name")
                .edit(draft.name.clone())
                .value(draft.name.clone())
                .disabled(locked),
            Row::info("name:help", "required · shown in Projects and chat headers"),
            Row::item("source", "Master source")
                .value(if draft.fresh {
                    "‹ new Session in a directory ›"
                } else {
                    "‹ existing Session ›"
                })
                .disabled(locked),
        ];
        if draft.fresh {
            rows.push(
                Row::item("directory", "Directory")
                    .edit(draft.directory.clone())
                    .value(if draft.directory.is_empty() {
                        "Enter to edit a path".to_owned()
                    } else {
                        draft.directory.clone()
                    })
                    .disabled(locked),
            );
            rows.push(Row::info(
                "directory:help",
                "Absolute path or ~/… · ←/→ recent directories",
            ));
            rows.push(
                Row::item("title", "Title")
                    .edit(draft.title.clone())
                    .value(draft.title.clone())
                    .disabled(locked),
            );
            rows.push(Row::info(
                "title:help",
                "optional; defaults to the Project name",
            ));
        } else {
            let mut choices =
                picker_rows(&self.choices, &draft.search, false, draft.master.as_deref());
            let found = choices.split_off(1);
            rows.extend(choices);
            let anchor = [self.form.at(), draft.master.as_deref()]
                .into_iter()
                .flatten()
                .find_map(|key| found.iter().position(|row| row.key == key))
                .unwrap_or(0);
            let start = anchor
                .saturating_sub(1)
                .min(found.len().saturating_sub(CHOICES_SHOWN));
            let after = found.len().saturating_sub(start + CHOICES_SHOWN);
            if start > 0 {
                rows.push(Row::info("choices:before", format!("↑ {start} more")));
            }
            rows.extend(found.into_iter().skip(start).take(CHOICES_SHOWN));
            if after > 0 {
                rows.push(Row::info(
                    "choices:after",
                    format!("↓ {after} more · Find narrows the list"),
                ));
            }
        }
        rows.push(
            Row::item("outcome", "Outcome")
                .edit(draft.outcome.clone())
                .value(draft.outcome.clone())
                .disabled(locked),
        );
        rows.push(Row::info(
            "outcome:help",
            "optional · shown on Project Home (up to 2000 UTF-16 units)",
        ));
        let label = if self
            .recovery
            .as_ref()
            .is_some_and(|recovery| recovery.session.is_some())
        {
            "Retry Project creation"
        } else {
            "Create project"
        };
        rows.push(Row::item("create", label).shortcut("c", !busy && retry));
        rows.push(Row::item("cancel", "Cancel").shortcut("esc", true));
        rows
    }

    fn settings_rows(&self) -> Vec<Row> {
        let Some(project) = self.project_ref() else {
            return Vec::new();
        };
        match self.section {
            0 => vec![
                Row::item("name", "Name")
                    .edit(project.name.clone())
                    .value(project.name.clone()),
                Row::item("master", "Master").value(format!("‹ {} › MASTER", project.master.title)),
                Row::info(
                    "master:help",
                    format!(
                        "Choosing another master moves {} to the members.",
                        project.master.title
                    ),
                ),
                {
                    let value = project
                        .concurrency
                        .map_or_else(|| "no limit".to_owned(), |value| value.to_string());
                    Row::item("concurrency", "Concurrent members")
                        .edit(value.clone())
                        .value(value)
                },
                Row::info("concurrency:help", "whole number ≥ 1, or no limit"),
                Row::info("status", "Status").value(format!(
                    "{}{}",
                    if project.active {
                        "● active"
                    } else {
                        "○ paused"
                    },
                    match project.paused_reason.as_deref() {
                        Some("restart") => " · after restart",
                        Some(_) => " · interrupted",
                        None => "",
                    }
                )),
                Row::info("running", "Running now").value(project.meter()),
                Row::info("created", "Created").value(created_label(project.created)),
                Row::info(
                    "save:help",
                    "Edits save on Enter. Status and Running now are read-only.",
                ),
            ],
            2 => {
                let mut rows = vec![Row::item("delegation:mode", "Delegated decisions").value(
                    delegation_summary(project.delegated.as_ref(), self.global.as_ref()),
                )];
                let (Some(global), Some(value)) =
                    (self.global.as_ref(), project.delegated.as_ref())
                else {
                    return rows;
                };
                if global["enabled"] != true {
                    return rows;
                }
                let allowed = strings(&global["categories"]);
                let chosen = strings(&value["categories"]);
                for category in DELEGATED_CATEGORIES {
                    let state = if !allowed.iter().any(|item| item == category) {
                        "not allowed globally"
                    } else if chosen.iter().any(|item| item == category) {
                        "on"
                    } else {
                        "off"
                    };
                    rows.push(
                        Row::item(format!("allow:{category}"), format!("Allow {category}"))
                            .value(state),
                    );
                }
                for (field, label) in [("actions", "Actions"), ("resources", "Resources")] {
                    let text = strings(&value[field]).join(", ");
                    rows.push(Row::item(field, label).edit(text.clone()).value(text));
                }
                rows.push(Row::item("expiry", "Expires").edit("").value(""));
                rows.push(Row::info(
                    "narrow",
                    "Narrows only; never widens the global policy",
                ));
                rows
            }
            3 => {
                let Some(value) = self.recipients_ref() else {
                    return vec![Row::info("scope", "Notifications unavailable")];
                };
                let switch = |on: bool| if on { "on" } else { "off" };
                let mut rows = vec![
                    Row::item("scope", "Notify").value(if value["scope"] == "master" {
                        "Master only"
                    } else {
                        NOTIFICATIONS
                    }),
                    Row::item("machine", "This machine").value(switch(value["machine"] == true)),
                    Row::item("master", "Master").value(switch(value["master"] == true)),
                ];
                for kind in NOTIFICATION_KINDS
                    .into_iter()
                    .filter(|kind| *kind != "review")
                {
                    rows.push(
                        Row::item(format!("kind:{kind}"), format!("Category: {kind}")).value(
                            switch(
                                strings(&value["categories"])
                                    .iter()
                                    .any(|item| item == kind),
                            ),
                        ),
                    );
                }
                rows.push(Row::info("waiting", "Waiting decisions still notify here"));
                rows
            }
            _ => Vec::new(),
        }
    }

    pub fn start_new(&mut self) {
        if self.busy.is_some() {
            return;
        }
        self.view = View::New;
        self.sync_pane();
        if self.recovery.is_some() {
            return;
        }
        self.draft = super::project_views::Draft::default();
        self.failure = None;
        let rows = self.rows();
        self.form.focus(&rows, "name");
        self.form.start_edit(&rows, "name");
    }

    fn back(&mut self) -> Outcome {
        if self.view != View::List {
            self.home = Default::default();
            self.view = View::List;
            self.failure = None;
            self.sync_pane();
            return Outcome::None;
        }
        Outcome::Back
    }

    pub(crate) fn open_home(&mut self) {
        if self.view != View::List || self.confirm.is_some() || self.project_ref().is_none() {
            return;
        }
        self.select_index(self.cursor_index());
        self.view = View::Home;
        self.home = Default::default();
    }

    pub(crate) fn open_members(&mut self, mode: Mode) {
        if self.project_ref().is_none() {
            return;
        }
        self.entry = mode;
        self.view = View::Members;
        self.sync_pane();
    }

    fn run(&mut self, write: Write) -> Outcome {
        if self.busy.is_some() {
            return Outcome::None;
        }
        self.busy = Some(Origin::Route);
        self.failure = None;
        Outcome::Write(write)
    }

    fn update(&mut self, change: Value, action: &'static str) -> Outcome {
        let Some(project) = self.project_ref() else {
            return Outcome::None;
        };
        let write = Write::Update {
            project: project.id.clone(),
            revision: project.revision,
            change,
            action,
        };
        self.run(write)
    }

    fn recipients_ref(&self) -> Option<&Value> {
        self.recipients.get(&self.project_ref()?.id)
    }

    fn save_recipients(&mut self, key: &str) -> Outcome {
        let Some(project) = self.project_ref().map(|project| project.id.clone()) else {
            return Outcome::None;
        };
        let Some(mut value) = self.recipients.get(&project).cloned() else {
            return Outcome::None;
        };
        if key == "scope" {
            value["scope"] = json!(if value["scope"] == "master" {
                "all"
            } else {
                "master"
            });
        } else if let Some(kind) = key.strip_prefix("kind:") {
            let mut kinds = strings(&value["categories"]);
            if let Some(index) = kinds.iter().position(|item| item == kind) {
                kinds.remove(index);
            } else {
                kinds.push(kind.into());
            }
            value["categories"] = json!(kinds);
        } else {
            value[key] = json!(value[key] != true);
        }
        self.run(Write::Recipients { project, value })
    }

    fn settings_value(project: &Project, delegated: Option<Value>) -> Value {
        let mut settings = json!({"concurrency":project.concurrency});
        if let Some(delegated) = delegated {
            settings["delegatedDecisions"] = delegated;
        }
        settings
    }

    fn set_delegation(&mut self, next: Value) -> Outcome {
        let (Some(project), Some(global)) = (self.project_ref(), self.global.as_ref()) else {
            return Outcome::None;
        };
        if let Some(error) = narrowing_error(&next, global) {
            self.failure = Some(error);
            return Outcome::None;
        }
        let settings = Self::settings_value(project, Some(next));
        self.update(json!({"settings":settings}), "update delegation")
    }

    fn create(&mut self) -> Outcome {
        let created = match &self.recovery {
            Some(Recovery { session: None, .. }) => return Outcome::None,
            Some(Recovery { session, .. }) => session.clone(),
            None => None,
        };
        let rows = self.rows();
        let name = self.draft.name.trim().to_owned();
        if name.is_empty() {
            self.failure = Some("Project name is required".into());
            self.form.focus(&rows, "name");
            return Outcome::None;
        }
        let outcome = match parse_outcome(&self.draft.outcome) {
            Ok(outcome) => outcome,
            Err(error) => {
                self.failure = Some(error);
                self.form.focus(&rows, "outcome");
                return Outcome::None;
            }
        };
        let master = if self.draft.fresh {
            if self.draft.directory.trim().is_empty() {
                self.failure = Some("Choose a directory".into());
                self.form.focus(&rows, "directory");
                return Outcome::None;
            }
            match created {
                Some(session) => Master::Created(session),
                None => Master::Directory(
                    self.draft.directory.trim().to_owned(),
                    Some(self.draft.title.trim().to_owned()).filter(|title| !title.is_empty()),
                ),
            }
        } else {
            let Some(master) = self.draft.master.clone() else {
                self.failure = Some("Choose a master Session".into());
                return Outcome::None;
            };
            if !self
                .choices
                .iter()
                .any(|choice| choice.session == master && choice.project.is_none())
            {
                self.draft.master = None;
                self.failure =
                    Some("The selected Session is unavailable. Choose a master Session.".into());
                self.form.focus(&rows, "find");
                return Outcome::None;
            }
            Master::Session(master)
        };
        self.run(Write::Create {
            name,
            master,
            outcome,
        })
    }

    fn remove_project(&mut self) {
        let Some(project) = self.project_ref() else {
            return;
        };
        self.confirm = Some((
            Confirm::new(
                format!("Delete {}?", project.name),
                "Delete",
                "The Sessions keep running and keep their histories.",
            ),
            Confirmation::Write(Write::DeleteProject {
                project: project.id.clone(),
            }),
        ));
    }

    fn commit(&mut self, key: &str, text: String) -> Outcome {
        let rows = self.rows();
        if self.view == View::New {
            match key {
                "name" => {
                    self.draft.name = text;
                    let rows = self.rows();
                    self.form.focus(&rows, "source");
                }
                "find" => self.draft.search = text,
                "directory" => self.draft.directory = text,
                "title" => self.draft.title = text,
                "outcome" => {
                    self.draft.outcome = text;
                    self.failure = parse_outcome(&self.draft.outcome).err();
                }
                _ => {}
            }
            let _ = rows;
            return Outcome::None;
        }
        let Some(project) = self.project_ref().cloned() else {
            return Outcome::None;
        };
        match key {
            "name" if text.trim().is_empty() => {
                self.failure = Some("Project name is required".into());
                Outcome::None
            }
            "name" => self.update(json!({"name":text.trim()}), "rename project"),
            "concurrency" => match parse_concurrency(&text) {
                Err(error) => {
                    self.failure = Some(error);
                    Outcome::None
                }
                Ok(value) => {
                    let mut settings = json!({"concurrency":value});
                    if let Some(delegated) = &project.delegated {
                        settings["delegatedDecisions"] = delegated.clone();
                    }
                    self.update(json!({"settings":settings}), "update concurrency")
                }
            },
            "actions" | "resources" | "expiry" => {
                let Some(mut value) = project.delegated.clone() else {
                    return Outcome::None;
                };
                let parsed = if key == "expiry" {
                    parse_expiry(&text, crate::session::epoch_millis())
                        .map(|value| value.map(|at| json!(at)))
                } else {
                    parse_list(&text, key).map(|value| value.map(|items| json!(items)))
                };
                let field = if key == "expiry" { "expiresAt" } else { key };
                match parsed {
                    Err(error) => {
                        self.failure = Some(error);
                        Outcome::None
                    }
                    Ok(parsed) => {
                        if let Some(object) = value.as_object_mut() {
                            match parsed {
                                Some(parsed) => {
                                    object.insert(field.to_owned(), parsed);
                                }
                                None => {
                                    object.remove(field);
                                }
                            }
                        }
                        self.set_delegation(value)
                    }
                }
            }
            _ => Outcome::None,
        }
    }

    fn activate(&mut self) -> Outcome {
        let rows = self.rows();
        let Some(row) = self.form.cursor(&rows).cloned() else {
            return Outcome::None;
        };
        let busy = self.busy.is_some();
        if row.disabled || (busy && row.key != "cancel") {
            return Outcome::None;
        }
        if row.edit.is_some() {
            self.form.start_edit(&rows, &row.key);
            return Outcome::None;
        }
        match (self.view, row.key.as_str()) {
            (View::New, "source") => {
                self.draft.fresh = !self.draft.fresh;
                Outcome::None
            }
            (View::New, "create") => self.create(),
            (View::New, "cancel") => self.back(),
            (View::New, session) => {
                if self.choices.iter().any(|choice| choice.session == session) {
                    self.draft.master = Some(session.to_owned());
                }
                Outcome::None
            }
            (View::Settings, "delegation:mode") => {
                let Some(global) = self
                    .global
                    .clone()
                    .filter(|global| global["enabled"] == true)
                else {
                    self.failure = Some(if self.global.is_some() {
                        "Delegated decisions are disabled by the global policy".into()
                    } else {
                        "The global delegation policy is unavailable".into()
                    });
                    return Outcome::None;
                };
                let Some(project) = self.project_ref() else {
                    return Outcome::None;
                };
                let next = match project.delegated {
                    Some(_) => None,
                    None => Some(json!({"categories":global["categories"].clone()})),
                };
                let settings = Self::settings_value(project, next);
                self.update(json!({"settings":settings}), "update delegation")
            }
            (View::Settings, key) if key.starts_with("allow:") => {
                let Some(mut value) = self
                    .project_ref()
                    .and_then(|project| project.delegated.clone())
                else {
                    return Outcome::None;
                };
                let category = &key["allow:".len()..];
                let current = strings(&value["categories"]);
                let next = DELEGATED_CATEGORIES
                    .iter()
                    .filter(|item| {
                        let on = current.iter().any(|value| value == *item);
                        if **item == category { !on } else { on }
                    })
                    .collect::<Vec<_>>();
                value["categories"] = json!(next);
                self.set_delegation(value)
            }
            (View::Settings, key)
                if self.section == 3
                    && (matches!(key, "scope" | "machine" | "master")
                        || key.starts_with("kind:")) =>
            {
                self.save_recipients(key)
            }
            _ => Outcome::None,
        }
    }

    fn step(&mut self, direction: isize) -> Outcome {
        let rows = self.rows();
        let Some(key) = self.form.cursor_key(&rows) else {
            return Outcome::None;
        };
        match (self.view, key.as_str()) {
            (View::New, "source") => self.draft.fresh = !self.draft.fresh,
            (View::New, "directory") => {
                let recent = recent_directories(&self.choices);
                let count = recent.len() as isize;
                self.draft.directory = if count == 0 {
                    String::new()
                } else {
                    let index = recent
                        .iter()
                        .position(|item| item == &self.draft.directory)
                        .map_or(-1, |at| at as isize);
                    recent[((index + direction + count) % count) as usize].clone()
                };
            }
            (View::Settings, "master") if self.section == 0 => {
                let Some(project) = self.project_ref() else {
                    return Outcome::None;
                };
                let candidates = project
                    .roster()
                    .map(|(_, member)| member.session.clone())
                    .collect::<Vec<_>>();
                let count = candidates.len() as isize;
                let next = candidates[((direction + count) % count) as usize].clone();
                if next != project.master.session {
                    let members = std::iter::once(project.master.session.clone())
                        .chain(
                            project
                                .members
                                .iter()
                                .map(|member| member.session.clone())
                                .filter(|id| id != &next),
                        )
                        .collect::<Vec<_>>();
                    return self.update(
                        json!({"masterSessionID":next,"memberSessionIDs":members}),
                        "change master",
                    );
                }
            }
            (View::Settings, "scope") => return self.save_recipients("scope"),
            _ => {}
        }
        Outcome::None
    }

    fn select_section(&mut self, index: usize) {
        if self.section != index {
            self.section = index;
            let rows = self.rows();
            self.form.move_to(&rows, 0);
            self.sync_pane();
        }
    }

    fn click(&mut self, target: Target) -> Outcome {
        if matches!(&target, Target::Field(id, _) if id == "cancel") {
            return self.key(&Key::Escape);
        }
        if self.form.editing.is_some()
            || self
                .pane
                .as_ref()
                .is_some_and(|pane| pane.form.editing.is_some())
        {
            return Outcome::None;
        }
        match target {
            Target::Home => self.open_home(),
            Target::Project(id, revision) => {
                if let Some(index) = self
                    .items
                    .iter()
                    .flatten()
                    .position(|p| p.id == id && p.revision == revision)
                {
                    self.select_index(index);
                }
            }
            Target::Open(id) => {
                if self
                    .project_ref()
                    .is_some_and(|project| project.roster().any(|(_, m)| m.session == id))
                {
                    return Outcome::Open(id);
                }
            }
            Target::Member(id) => {
                let index = self
                    .project_ref()
                    .and_then(|project| project.roster().position(|(_, m)| m.session == id));
                if let (Some(index), Some(pane)) = (index, self.pane.as_mut()) {
                    pane.index = index;
                }
            }
            Target::Section(index) => self.select_section(index),
            Target::Field(id, key) => {
                if self.pane_active() {
                    let Some(project) = self.project_ref() else {
                        return Outcome::None;
                    };
                    let Some(pane) = self.pane.as_ref() else {
                        return Outcome::None;
                    };
                    let rows = pane.rows(&project_members::View {
                        project,
                        current: self.current.as_deref(),
                        choices: &self.choices,
                        busy: self.busy.is_some(),
                    });
                    if let Some(pane) = self.pane.as_mut()
                        && pane.form.pick(&rows, &id)
                    {
                        return self.pane_key(&key);
                    }
                } else {
                    let rows = self.rows();
                    if self.form.pick(&rows, &id) {
                        return self.key(&key);
                    }
                }
            }
            Target::Key(key) => return self.key(&key),
        }
        Outcome::None
    }

    pub fn key(&mut self, key: &Key) -> Outcome {
        let size = self.page_size();
        if let Some((confirm, _)) = &mut self.confirm {
            return match confirm.key_at(key, size) {
                Some(true) => {
                    let (_, intent) = self.confirm.take().unwrap_or_else(|| unreachable!());
                    if self.busy.is_some() {
                        return Outcome::None;
                    }
                    let write = match intent {
                        Confirmation::Write(write) => write,
                        Confirmation::DeleteSession {
                            project,
                            revision,
                            session,
                            title,
                            directory,
                        } => {
                            if self.error.is_none()
                                && self.project_ref().is_some_and(|group| {
                                    group.id == project
                                        && group.revision == revision
                                        && group.members.iter().any(|member| {
                                            member.session == session
                                                && member.title == title
                                                && member.directory == directory
                                        })
                                })
                            {
                                return Outcome::DeleteSession(session);
                            }
                            let message =
                                "Project or Session changed. Choose the member again.".to_owned();
                            if let Some(pane) = self.pane.as_mut() {
                                pane.failure = Some(message);
                            } else {
                                self.failure = Some(message);
                            }
                            return Outcome::None;
                        }
                    };
                    let pane = matches!(write, Write::Detach { .. });
                    self.busy = Some(if pane { Origin::Pane } else { Origin::Route });
                    if pane {
                        if let Some(pane) = &mut self.pane {
                            pane.failure = None;
                        }
                    } else {
                        self.failure = None;
                    }
                    Outcome::Write(write)
                }
                Some(false) => {
                    self.confirm = None;
                    Outcome::None
                }
                None => Outcome::None,
            };
        }
        if self.view != View::Home {
            if let Key::Click { row, col } = *key {
                let Some(target) = self.target(row, col) else {
                    return Outcome::None;
                };
                self.clear_targets();
                return self.click(target);
            }
            if let Key::Wheel { row, col, up } = *key {
                return if self.scrollable(row, col) {
                    self.key(if up { &Key::Up } else { &Key::Down })
                } else {
                    Outcome::None
                };
            }
        }
        self.clear_targets();
        let editing = self.form.editing.is_some()
            || self
                .pane
                .as_ref()
                .is_some_and(|pane| pane.form.editing.is_some());
        if self.view == View::Settings && !editing && matches!(key, Key::Tab | Key::BackTab) {
            self.select_section(
                (self.section + if *key == Key::Tab { 1 } else { 3 }) % SECTIONS.len(),
            );
            return Outcome::None;
        }
        if self.pane_active() {
            return self.pane_key(key);
        }
        if self.form.editing.is_some() {
            match self.form.edit_key(key.clone()) {
                Edit::Commit(field, text) => return self.commit(&field, text),
                Edit::Input(field, text) if field == "find" => self.draft.search = text,
                Edit::Cancel(field, initial, true) if field == "find" => {
                    self.draft.search = initial
                }
                _ => {}
            }
            return Outcome::None;
        }
        if self.view == View::Home {
            match key {
                Key::Escape => return self.back(),
                _ if self.revalidating && self.error.is_none() => return Outcome::None,
                Key::Char('r') => return Outcome::Refresh,
                Key::Char('m' | 's') if self.error.is_none() => {
                    self.back();
                    return self.key(key);
                }
                _ => {
                    let Some(project) = self
                        .items
                        .as_ref()
                        .and_then(|items| items.get(self.cursor_index()))
                    else {
                        return self.back();
                    };
                    return self.home.key(key, project, self.error.is_some());
                }
            }
        }
        let list = self.view == View::List;
        let rows = self.rows();
        let count = self.count();
        match key {
            Key::Up if list => self.select_index(self.cursor_index().saturating_sub(1)),
            Key::Down if list => self.select_index((self.cursor_index() + 1).min(count)),
            Key::PageUp if list => {
                self.select_index(self.cursor_index().saturating_sub(self.page_step()))
            }
            Key::PageDown if list => {
                self.select_index((self.cursor_index() + self.page_step()).min(count))
            }
            Key::Home if list => self.select_index(0),
            Key::End if list => self.select_index(count),
            Key::Up => self.form.move_by(&rows, -1),
            Key::Down => self.form.move_by(&rows, 1),
            Key::PageUp | Key::PageDown => self.form.page(&rows, *key == Key::PageUp),
            Key::Home => self.form.move_to(&rows, 0),
            Key::End => self.form.last(&rows),
            Key::Enter if list => {
                if self.cursor_index() >= count {
                    self.start_new();
                } else if let Some(project) = self.project_ref() {
                    return Outcome::Open(project.master.session.clone());
                }
            }
            Key::Enter | Key::Char(' ') if !list => return self.activate(),
            Key::Left if !list && self.busy.is_none() && self.recovery.is_none() => {
                return self.step(-1);
            }
            Key::Right if !list && self.busy.is_none() && self.recovery.is_none() => {
                return self.step(1);
            }
            Key::Char('n') if list => self.start_new(),
            Key::Char('a') if list => self.open_members(Mode::Add),
            Key::Char('m') if list => self.open_members(Mode::Members),
            Key::Char('c') if self.view == View::New => return self.create(),
            Key::Char('D') if list => self.remove_project(),
            Key::Char('r') if list => return Outcome::Refresh,
            Key::Char('s') if list && self.project_ref().is_some() => {
                self.view = View::Settings;
                self.sync_pane();
            }
            Key::Escape => return self.back(),
            _ => {}
        }
        Outcome::None
    }

    fn pane_key(&mut self, key: &Key) -> Outcome {
        let cursor = self.cursor_index();
        let (Some(pane), Some(items)) = (self.pane.as_mut(), self.items.as_ref()) else {
            return self.back();
        };
        let Some(project) = items.get(cursor) else {
            return self.back();
        };
        let view = project_members::View {
            project,
            choices: &self.choices,
            current: self.current.as_deref(),
            busy: self.busy.is_some(),
        };
        match pane.key(key, &view) {
            project_members::Outcome::None => Outcome::None,
            project_members::Outcome::Back => self.back(),
            project_members::Outcome::Open(id) => Outcome::Open(id),
            project_members::Outcome::Write(write) => {
                if self.busy.is_some() {
                    return Outcome::None;
                }
                pane.failure = None;
                self.busy = Some(Origin::Pane);
                Outcome::Write(write)
            }
            project_members::Outcome::Confirm(confirm, write) => {
                self.confirm = Some((confirm, write));
                Outcome::None
            }
        }
    }

    pub fn settle(
        &mut self,
        write: &Write,
        result: Result<Option<String>, String>,
    ) -> Option<String> {
        self.clear_targets();
        let origin = self.busy.take();
        if let Write::Create { master, .. } = write {
            self.recovery = match (&result, master) {
                (Err(error), Master::Created(session)) => Some(Recovery {
                    message: format!(
                        "Session created: {session}. Project membership not confirmed: {error}. Retry reuses this Session."
                    ),
                    session: Some(session.clone()),
                }),
                (Err(_), Master::Unconfirmed) => Some(Recovery {
                    message: crate::projects::UNCONFIRMED.into(),
                    session: None,
                }),
                _ => None,
            };
            if self.recovery.is_some() {
                return None;
            }
        }
        match result {
            Err(error) => {
                if let Write::Detach {
                    project,
                    session,
                    stop: false,
                } = write
                    && error.contains("Stop and remove")
                {
                    let mut confirm =
                        Confirm::new("Stop and remove Session?", "Stop and remove", &error);
                    confirm.confirm = false;
                    self.confirm = Some((
                        confirm,
                        Confirmation::Write(Write::Detach {
                            project: project.clone(),
                            session: session.clone(),
                            stop: true,
                        }),
                    ));
                }
                let message = format!("Failed to {}: {error}", write.action());
                match (origin, self.pane.as_mut()) {
                    (Some(Origin::Pane), Some(pane)) => pane.failure = Some(message),
                    _ => self.failure = Some(message),
                }
                None
            }
            Ok(open) => match write {
                Write::Create { .. } => open.filter(|_| self.view == View::New),
                Write::Attach { .. } | Write::NewMember { .. } => {
                    if let Some(pane) = &mut self.pane {
                        pane.mode = Mode::Members;
                    }
                    None
                }
                _ => open,
            },
        }
    }

    pub fn hint(&self) -> String {
        if self.form.editing.is_some() {
            let rows = self.rows();
            return match self.form.cursor(&rows) {
                Some(row) if self.view == View::New && row.key == "name" => {
                    "enter next field · esc cancel".into()
                }
                row => format!(
                    "editing {} · enter save · esc cancel",
                    row.map(|row| row.label.as_str()).unwrap_or_default()
                ),
            };
        }
        match self.view {
            View::List => {
                "↑↓ project · enter open · D delete · a add · m members · n new · esc back".into()
            }
            View::Members => "↑↓ member · enter/o open · a add · n new session · esc back".into(),
            View::Home => self.home.hint(self.error.is_some()),
            View::New => {
                "↑↓ field · ←→ master source · enter pick / edit · c create · esc cancel".into()
            }
            View::Settings => {
                "↑↓ field · enter edit · ←→ change choice · space toggle · tab section · esc back"
                    .into()
            }
        }
    }

    pub(crate) fn render_detail(
        &self,
        canvas: &mut Canvas,
        size: (usize, usize),
        clock: u64,
        home: &str,
        tick: usize,
    ) -> Option<(u16, u16)> {
        let (width, height) = size;
        let mut tail: Vec<Vec<(String, crate::style::Color)>> = Vec::new();
        let other = self.view == View::Settings && height >= 24 && self.project_ref().is_some();
        if other && let Some(project) = self.project_ref() {
            let members = project
                .members
                .iter()
                .map(|member| member.title.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            tail.push(vec![
                (
                    format!("Members MASTER {} · {members}", project.master.title),
                    TEXT,
                ),
                (
                    " [a] Add [n] New session [x] Remove [D] Delete".into(),
                    TEXT,
                ),
                (
                    format!(
                        "Delegation {}",
                        delegation_summary(project.delegated.as_ref(), self.global.as_ref())
                    ),
                    TEXT,
                ),
                (
                    format!(
                        "Notifications {}",
                        match self
                            .recipients_ref()
                            .and_then(|value| value["scope"].as_str())
                        {
                            Some("master") => "Master only",
                            _ => NOTIFICATIONS,
                        }
                    ),
                    TEXT,
                ),
                (" question · permission · failure · completion".into(), TEXT),
            ]);
        }
        if self.busy == Some(Origin::Route) {
            tail.push(vec![("Saving…".into(), TEXT)]);
        }
        if let Some(failure) = &self.failure {
            tail.push(
                wrap(failure, width.saturating_sub(6))
                    .into_iter()
                    .map(|line| (line, ERROR))
                    .collect(),
            );
        }
        if let (View::New, Some(recovery)) = (self.view, &self.recovery) {
            tail.push(
                wrap(&recovery.message, width.saturating_sub(6))
                    .into_iter()
                    .map(|line| (line, WARNING))
                    .collect(),
            );
        }
        let content = height.saturating_sub(4);
        let fixed = tail
            .iter()
            .enumerate()
            .map(|(index, lines)| if index == 0 && other { 8 } else { lines.len() } + 2)
            .sum::<usize>();
        let main = content.saturating_sub(fixed);
        let mut row = 3 + main;
        for (index, lines) in tail.iter().enumerate() {
            row += 2;
            if index == 0 && other {
                canvas.sheet((3, row, width - 6, 8), ("OTHER SECTIONS", QUIET));
                for (offset, (text, color)) in lines.iter().enumerate() {
                    canvas.text(5, row + 1 + offset, width - 5, text, *color, false);
                }
                row += 8;
                continue;
            }
            for (text, color) in lines {
                canvas.text(3, row, width - 3, text, *color, false);
                row += 1;
            }
        }
        let side = width >= 100 && self.view != View::Members;
        let (x, w) = if side {
            (37, width - 40)
        } else {
            (3, width - 6)
        };
        if side {
            if self.view == View::New {
                self.narrow_list(canvas, (3, 3, 32, main));
            } else {
                canvas.sheet((3, 3, 32, 9), ("SECTIONS", QUIET));
                for (index, label) in SECTIONS.iter().enumerate() {
                    let selected = index == self.section;
                    if selected {
                        canvas.band(5, 4 + index, 28, SELECTED);
                        canvas.text(5, 4 + index, 33, "▸", ACTIVE, false);
                    }
                    canvas.text(7, 4 + index, 33, label, TEXT, false);
                    canvas.hit(4 + index, 5..33, Target::Section(index));
                }
                canvas.text(5, 8, 33, "tab switch section", TEXT, false);
            }
        }
        let title = match self.view {
            View::New => "NEW PROJECT".to_owned(),
            View::Members => "MEMBERS".to_owned(),
            _ => SECTIONS[self.section].to_uppercase(),
        };
        canvas.sheet((x, 3, w, main), (&format!("▸ {title}"), ACTIVE));
        let inner = (x + 2, 4, w.saturating_sub(4), main.saturating_sub(2));
        if self.pane_active() {
            let (Some(pane), Some(project)) = (&self.pane, self.project_ref()) else {
                return None;
            };
            let view = project_members::View {
                project,
                choices: &self.choices,
                current: self.current.as_deref(),
                busy: self.busy == Some(Origin::Pane),
            };
            return pane.render(canvas, inner, &view, (clock, self.loaded_at), home, tick);
        }
        let rows = self.rows();
        let detail = if self.view == View::New && !self.draft.fresh {
            self.form
                .cursor_key(&rows)
                .and_then(|key| self.choices.iter().find(|choice| choice.session == key))
                .map(|choice| project_members::picker_detail(choice, inner.2.saturating_sub(4)))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let details = detail.len().min(inner.3.saturating_sub(2));
        let rows_height = inner.3 - details;
        let caret = self.form.render(
            canvas,
            (inner.0, inner.1, inner.2, rows_height),
            &rows,
            Style {
                active: true,
                label: if self.view == View::New { 20 } else { 24 },
                content: width
                    .saturating_sub(if width >= 100 { 40 } else { 6 })
                    .max(20)
                    - 4,
            },
        );
        for (offset, (text, color)) in detail.iter().take(details).enumerate() {
            canvas.text(
                inner.0 + 2,
                inner.1 + rows_height + offset,
                inner.0 + inner.2 - 2,
                text,
                *color,
                false,
            );
        }
        caret
    }

    fn narrow_list(&self, canvas: &mut Canvas, area: (usize, usize, usize, usize)) {
        let (x, y, w, h) = area;
        if h < 3 {
            return;
        }
        canvas.sheet(area, (&format!("PROJECTS {}", self.count()), QUIET));
        let inner = x + 2;
        let limit = x + w - 2;
        canvas.text(
            inner,
            y + 1,
            limit,
            &format!("  {} MEMBERS", cell17("PROJECT")),
            QUIET,
            false,
        );
        let cursor = self.cursor_index();
        let window = self.list_rows(canvas, (x, y + 2, w, h - 3), false);
        let limit = window.limit;
        for (offset, index) in window.projects.enumerate() {
            let project = &self.items.as_deref().unwrap_or_default()[index];
            let row = window.first_row + offset;
            let selected = index == cursor;
            if selected {
                canvas.band(inner, row, limit - inner, SELECTED);
                canvas.text(inner, row, limit, "▸", ACTIVE, false);
            }
            let text = format!("{} {}", cell17(&project.name), project.members.len());
            canvas.text(
                inner + 2,
                row,
                limit,
                &middle(&text, limit - inner - 2),
                if selected { SELECTED_TEXT } else { TEXT },
                false,
            );
        }
        if let Some(row) = window.new_row {
            let selected = cursor == self.count();
            if selected {
                canvas.band(inner, row, limit - inner, SELECTED);
                canvas.text(inner, row, limit, "▸", ACTIVE, false);
            }
            canvas.text(inner + 2, row, limit, "[n] + New project", INFO, false);
        }
    }
}

fn cell17(text: &str) -> String {
    let fitted = crate::projects::truncate(text, 17);
    let pad = 17usize.saturating_sub(fitted.width());
    format!("{fitted}{}", " ".repeat(pad))
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}
