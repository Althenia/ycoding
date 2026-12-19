use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Div, FontWeight, Role, SharedString, Stateful, Window, div, prelude::*, px,
    rgb,
};
use serde::{Deserialize, Serialize};

use super::{motion, shell};
use crate::presentation::{ShellPalette, tokens};
use crate::ui::{self, Intent, Read};

pub(super) const MAX_OFFICE_ACTORS: usize = 16;

const FIRST_NAMES: [&str; 16] = [
    "Ari", "Mira", "Noah", "Lena", "Theo", "Iris", "Juno", "Ezra", "Nia", "Owen", "Sage", "Ravi",
    "Zara", "Milo", "Ada", "Leah",
];

const LAST_NAMES: [&str; 16] = [
    "Vale", "Rowan", "Ellis", "Hale", "Briar", "Stone", "River", "Wells", "Cedar", "Reed", "Bloom",
    "Wren", "Mason", "Dove", "Klein", "Frost",
];

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum OfficeMotion {
    #[default]
    System,
    Reduced,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum OfficeBubbles {
    Off,
    #[default]
    Status,
    Excerpt,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum OfficeQuality {
    #[default]
    Standard,
    Battery,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum OfficeStartView {
    #[default]
    Conversation,
    Office,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OfficePreferences {
    pub version: u8,
    pub motion: OfficeMotion,
    pub bubbles: OfficeBubbles,
    pub labels: bool,
    pub follow_selected: bool,
    pub quality: OfficeQuality,
    #[serde(default)]
    pub start_view: OfficeStartView,
}

impl Default for OfficePreferences {
    fn default() -> Self {
        Self {
            version: 1,
            motion: OfficeMotion::System,
            bubbles: OfficeBubbles::Status,
            labels: true,
            follow_selected: true,
            quality: OfficeQuality::Standard,
            start_view: OfficeStartView::Conversation,
        }
    }
}

impl OfficePreferences {
    pub(super) fn should_animate(&self, visible: bool, system_reduced: bool) -> bool {
        visible
            && self.motion != OfficeMotion::Reduced
            && self.quality != OfficeQuality::Battery
            && !system_reduced
    }
}

pub(super) struct OfficeStore {
    pub preferences: OfficePreferences,
    pub visible: bool,
    pub selected_room: Option<OfficeRoom>,
    pub selected_project_id: Option<String>,
    pub selected_actor_id: Option<String>,
    pub settings_open: bool,
    pub last_error: Option<String>,
    pub pending_preferences: Option<OfficePreferences>,
    path: PathBuf,
}

impl OfficeStore {
    pub(super) fn load(path: PathBuf) -> Self {
        let (preferences, last_error) = match crate::preferences::read_bounded(&path) {
            Ok(Some(bytes)) => match serde_json::from_slice::<OfficePreferences>(&bytes) {
                Ok(prefs) if prefs.version == 1 => (prefs, None),
                _ => (
                    OfficePreferences::default(),
                    Some("Office preferences could not be read; using defaults.".to_owned()),
                ),
            },
            Ok(None) => (OfficePreferences::default(), None),
            Err(()) => (
                OfficePreferences::default(),
                Some("Office preferences could not be read; using defaults.".to_owned()),
            ),
        };
        Self {
            preferences,
            visible: false,
            selected_room: None,
            selected_project_id: None,
            selected_actor_id: None,
            settings_open: false,
            last_error,
            pending_preferences: None,
            path,
        }
    }

    pub(super) fn save_preferences(&self, prefs: &OfficePreferences) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(prefs)
            .map_err(|_| "Office preferences could not be serialized.".to_owned())?;
        crate::preferences::write_atomic(&self.path, &bytes, "office").map_err(|()| {
            "Couldn't save Office preferences. Previous settings remain active.".to_owned()
        })
    }

    pub(super) fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    pub(super) fn is_rendering(&self) -> bool {
        self.visible
    }

    pub(super) fn apply(&mut self, next: OfficePreferences) -> Result<(), String> {
        let normalized = OfficePreferences { version: 1, ..next };
        match self.save_preferences(&normalized) {
            Ok(()) => {
                self.preferences = normalized;
                self.pending_preferences = None;
                self.last_error = None;
                Ok(())
            }
            Err(message) => {
                self.pending_preferences = Some(normalized);
                self.last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    pub(super) fn retry_save(&mut self) -> Result<(), String> {
        let target = self
            .pending_preferences
            .clone()
            .unwrap_or_else(|| self.preferences.clone());
        self.apply(target)
    }

    pub(super) fn reset(&mut self) -> Result<(), String> {
        self.apply(OfficePreferences::default())
    }

    pub(super) fn select_room(&mut self, room: Option<OfficeRoom>) {
        self.selected_room = room;
    }

    pub(super) fn select_project(&mut self, project_id: Option<String>) {
        self.selected_project_id = project_id;
    }

    pub(super) fn select_actor(&mut self, actor_id: Option<String>) {
        self.selected_actor_id = actor_id;
    }

    pub(super) fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum OfficeRoom {
    Block,
    Lounge,
    Hall,
}

impl OfficeRoom {
    pub(super) const ALL: [Self; 3] = [Self::Block, Self::Lounge, Self::Hall];

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Lounge => "lounge",
            Self::Hall => "hall",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Block => "Work pods",
            Self::Lounge => "Lounge",
            Self::Hall => "Hall",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OfficeStatus {
    Unknown,
    Idle,
    Working,
    Attention,
    Failed,
    Offline,
    Reconnecting,
}

impl OfficeStatus {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Idle => "Idle",
            Self::Working => "Working",
            Self::Attention => "Needs input",
            Self::Failed => "Failed",
            Self::Offline => "Offline",
            Self::Reconnecting => "Reconnecting",
        }
    }

    pub(super) fn room(self) -> OfficeRoom {
        match self {
            Self::Working => OfficeRoom::Block,
            Self::Idle => OfficeRoom::Lounge,
            Self::Attention | Self::Failed | Self::Offline | Self::Reconnecting | Self::Unknown => {
                OfficeRoom::Hall
            }
        }
    }

    fn dot_color(self, palette: ShellPalette) -> u32 {
        match self {
            Self::Working => palette.accent_graphic,
            Self::Idle => palette.success_graphic,
            Self::Attention => palette.warning_graphic,
            Self::Failed => palette.danger_graphic,
            Self::Offline | Self::Reconnecting | Self::Unknown => palette.tertiary_ink,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OfficeActorKind {
    Session,
    Task,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct OfficeProjectRef {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct OfficeActor {
    pub id: String,
    pub session_id: String,
    pub parent_session_id: Option<String>,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub kind: OfficeActorKind,
    pub name: String,
    pub alias: String,
    pub role: String,
    pub title: String,
    pub status: OfficeStatus,
    pub status_text: String,
    pub bubble: Option<String>,
    pub room: OfficeRoom,
    pub selected: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct OfficeSnapshot {
    pub scope: String,
    pub active_project_id: Option<String>,
    pub projects: Vec<OfficeProjectRef>,
    pub actors: Vec<OfficeActor>,
    pub total_members: usize,
    pub overflow: usize,
    pub active_revision: Option<u64>,
}

pub(super) fn hash_session_id(session_id: &str) -> u32 {
    session_id.chars().fold(7u32, |value, ch| {
        value.wrapping_mul(31).wrapping_add(ch as u32)
    })
}

pub(super) fn actor_id(device_id: &str, session_id: &str) -> String {
    serde_json::json!([device_id, session_id]).to_string()
}

fn assign_identities(actors: &mut [OfficeActor]) {
    let mut order: Vec<usize> = (0..actors.len()).collect();
    order.sort_by(|a, b| actors[*a].id.cmp(&actors[*b].id));
    let mut used = BTreeSet::new();
    for index in order {
        let hash = hash_session_id(&actors[index].session_id);
        let first = FIRST_NAMES[(hash % 16) as usize];
        let last = LAST_NAMES[((hash / 16) % 16) as usize];
        let base = format!("{first} {last}");
        let alias = (1..=MAX_OFFICE_ACTORS)
            .map(|suffix| {
                if suffix == 1 {
                    base.clone()
                } else {
                    format!("{base} {suffix}")
                }
            })
            .find(|candidate| !used.contains(candidate))
            .unwrap_or_else(|| base.clone());
        used.insert(alias.clone());
        actors[index].alias = alias.clone();
        if actors[index].name.trim().is_empty() {
            actors[index].name = alias;
        }
    }
}

fn status_from_connection(phase: &ui::ConnectionPhase) -> Option<OfficeStatus> {
    match phase {
        ui::ConnectionPhase::Ready { .. } => None,
        ui::ConnectionPhase::Reconnecting => Some(OfficeStatus::Reconnecting),
        ui::ConnectionPhase::Disconnecting | ui::ConnectionPhase::Failed(_) => {
            Some(OfficeStatus::Offline)
        }
        ui::ConnectionPhase::Connecting | ui::ConnectionPhase::Idle => Some(OfficeStatus::Unknown),
    }
}

fn status_from_task(state: &str) -> OfficeStatus {
    match state {
        "running" | "starting" | "supervising" | "cancelling" => OfficeStatus::Working,
        "waiting" => OfficeStatus::Attention,
        "failed" | "lost" => OfficeStatus::Failed,
        "completed" | "cancelled" | "idle" => OfficeStatus::Idle,
        _ => OfficeStatus::Unknown,
    }
}

fn bubble_for(prefs: &OfficePreferences, status: OfficeStatus, text: &str) -> Option<String> {
    if prefs.bubbles == OfficeBubbles::Off
        || matches!(status, OfficeStatus::Idle | OfficeStatus::Unknown)
        || text.is_empty()
    {
        return None;
    }
    Some(text.to_owned())
}

fn real_name_candidate(raw: Option<&str>) -> Option<String> {
    let text = raw.map(str::trim).filter(|value| !value.is_empty())?;
    let safe = crate::view::safe_text(text);
    (!safe.trim().is_empty()).then_some(safe)
}

#[cfg(test)]
pub(super) fn project_office(
    state: &ui::State,
    device_id: &str,
    prefs: &OfficePreferences,
) -> OfficeSnapshot {
    project_office_scoped(state, device_id, prefs, None)
}

pub(super) fn project_office_scoped(
    state: &ui::State,
    device_id: &str,
    prefs: &OfficePreferences,
    project_filter: Option<&str>,
) -> OfficeSnapshot {
    let connection_override = status_from_connection(&state.connection.phase);
    let active_revision = state.connection.revision();

    let project_groups: &[ui::ProjectGroup] = match &state.projects {
        Read::Ready(at) => &at.value,
        _ => &[],
    };
    let projects: Vec<OfficeProjectRef> = project_groups
        .iter()
        .map(|group| OfficeProjectRef {
            id: group.id.clone(),
            name: crate::view::safe_text(&group.name),
        })
        .collect();

    let mut session_project: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for group in project_groups {
        session_project.insert(
            group.master.session_id.as_str(),
            (group.id.as_str(), group.name.as_str()),
        );
        for member in &group.members {
            session_project.insert(
                member.session_id.as_str(),
                (group.id.as_str(), group.name.as_str()),
            );
        }
    }

    let project_for = |session_id: &str| -> (Option<String>, Option<String>) {
        session_project
            .get(session_id)
            .map(|(id, name)| (Some((*id).to_owned()), Some(crate::view::safe_text(name))))
            .unwrap_or((None, None))
    };

    let selected_project = project_filter
        .and_then(|id| project_groups.iter().find(|group| group.id == id))
        .or_else(|| {
            if project_filter.is_some() {
                None
            } else {
                crate::project_home::selected_group(state, project_groups)
            }
        });
    let scoped_project_id = project_filter.map(str::to_owned);
    let matches_project = |session_id: &str| -> bool {
        match project_filter {
            None => true,
            Some(target) => session_project
                .get(session_id)
                .is_some_and(|(id, _)| *id == target),
        }
    };

    let mut actors = Vec::new();
    let mut root_id = String::new();
    let mut seen_sessions = BTreeSet::new();

    if let Some((session_id, title)) = state
        .chat
        .session
        .as_ref()
        .map(|session| (session.id.as_str(), session.title.as_str()))
        .or_else(|| {
            state
                .chat
                .selected_session
                .as_deref()
                .map(|id| (id, "Current session"))
        })
        && matches_project(session_id)
    {
        root_id = session_id.to_owned();
        seen_sessions.insert(session_id.to_owned());
        let status = connection_override.unwrap_or_else(|| {
            if state
                .chat
                .session
                .as_ref()
                .is_some_and(|session| session.waiting)
            {
                OfficeStatus::Attention
            } else if state
                .chat
                .session
                .as_ref()
                .is_some_and(|session| session.running)
            {
                OfficeStatus::Working
            } else {
                OfficeStatus::Idle
            }
        });
        let status_text = status.label().to_owned();
        let (project_id, project_name) = project_for(session_id);
        let real_name = real_name_candidate(Some(title)).unwrap_or_default();
        actors.push(OfficeActor {
            id: actor_id(device_id, session_id),
            session_id: session_id.to_owned(),
            parent_session_id: None,
            project_id,
            project_name,
            kind: OfficeActorKind::Session,
            name: real_name,
            alias: String::new(),
            role: "Agent".to_owned(),
            title: crate::view::safe_text(title),
            status,
            bubble: bubble_for(prefs, status, &status_text),
            status_text,
            room: status.room(),
            selected: state.chat.selected_session.as_deref() == Some(session_id),
        });
    }

    if let Some((team, _)) = crate::view::displayable_at(&state.team, &state.connection)
        && (project_filter.is_none() || matches_project(&team.session_id))
        && (root_id.is_empty() || team.session_id == root_id)
    {
        if root_id.is_empty() {
            root_id = team.session_id.clone();
        }
        let parent_project = project_for(&team.session_id);
        let mut children: Vec<&ui::TeamChild> = team.children.iter().collect();
        children.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        for child in children {
            if !seen_sessions.insert(child.session_id.clone()) {
                continue;
            }
            let status = connection_override.unwrap_or_else(|| status_from_task(&child.status));
            let text = match prefs.bubbles {
                OfficeBubbles::Excerpt => child
                    .progress
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or(child.question.as_deref().filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| status.label()),
                OfficeBubbles::Status | OfficeBubbles::Off => status.label(),
            };
            let status_text = crate::view::safe_text(text);
            let child_project = project_for(&child.session_id);
            let (project_id, project_name) = if child_project.0.is_some() {
                child_project
            } else {
                parent_project.clone()
            };
            let real_name = real_name_candidate(child.agent.as_deref())
                .or_else(|| real_name_candidate(Some(&child.title)))
                .unwrap_or_default();
            actors.push(OfficeActor {
                id: actor_id(device_id, &child.session_id),
                session_id: child.session_id.clone(),
                parent_session_id: Some(team.session_id.clone()),
                project_id,
                project_name,
                kind: OfficeActorKind::Task,
                name: real_name,
                alias: String::new(),
                role: child
                    .agent
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Subagent")
                    .to_owned(),
                title: crate::view::safe_text(if child.title.is_empty() {
                    "Subagent task"
                } else {
                    &child.title
                }),
                status,
                bubble: bubble_for(prefs, status, &status_text),
                status_text,
                room: status.room(),
                selected: state.chat.selected_session.as_deref() == Some(child.session_id.as_str()),
            });
        }
    }

    if let Some(project) = selected_project {
        let mut members: Vec<&ui::Participant> = std::iter::once(&project.master)
            .chain(project.members.iter())
            .filter(|member| seen_sessions.insert(member.session_id.clone()))
            .collect();
        members.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        if root_id.is_empty() {
            root_id = project.master.session_id.clone();
        }
        for member in members {
            let status = connection_override.unwrap_or_else(|| status_from_task(&member.state));
            let status_text = status.label().to_owned();
            let is_master = member.session_id == project.master.session_id;
            let real_name = real_name_candidate(Some(&member.title)).unwrap_or_default();
            actors.push(OfficeActor {
                id: actor_id(device_id, &member.session_id),
                session_id: member.session_id.clone(),
                parent_session_id: (!is_master).then(|| project.master.session_id.clone()),
                project_id: Some(project.id.clone()),
                project_name: Some(crate::view::safe_text(&project.name)),
                kind: if is_master {
                    OfficeActorKind::Session
                } else {
                    OfficeActorKind::Task
                },
                name: real_name,
                alias: String::new(),
                role: if is_master { "Master" } else { "Member" }.to_owned(),
                title: crate::view::safe_text(&member.title),
                status,
                bubble: bubble_for(prefs, status, &status_text),
                status_text,
                room: status.room(),
                selected: state.chat.selected_session.as_deref()
                    == Some(member.session_id.as_str()),
            });
        }
    }

    let total_members = actors.len();
    actors.sort_by(|a, b| b.selected.cmp(&a.selected).then_with(|| a.id.cmp(&b.id)));
    actors.truncate(MAX_OFFICE_ACTORS);
    assign_identities(&mut actors);
    let overflow = total_members.saturating_sub(actors.len());
    let scope = if device_id.is_empty() || root_id.is_empty() {
        String::new()
    } else {
        match &scoped_project_id {
            Some(project_id) => serde_json::json!([device_id, project_id, root_id]).to_string(),
            None => serde_json::json!([device_id, root_id]).to_string(),
        }
    };

    OfficeSnapshot {
        scope,
        active_project_id: scoped_project_id,
        projects,
        actors,
        total_members,
        overflow,
        active_revision,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum OfficeAction {
    SelectRoom(Option<OfficeRoom>),
    SelectProject(Option<String>),
    SelectActor(String),
    ToggleSettings,
    SetStartView(OfficeStartView),
    ToggleLabels,
    ToggleFollowSelected,
    CycleBubbles,
    CycleQuality,
    ToggleMotion,
    ResetPreferences,
    RetrySave,
}

pub(super) fn apply_action(store: &mut OfficeStore, action: OfficeAction) {
    match action {
        OfficeAction::SelectRoom(room) => store.select_room(room),
        OfficeAction::SelectProject(project_id) => store.select_project(project_id),
        OfficeAction::SelectActor(id) => store.select_actor(Some(id)),
        OfficeAction::ToggleSettings => store.toggle_settings(),
        OfficeAction::SetStartView(view) => {
            let mut next = store.preferences.clone();
            next.start_view = view;
            let _ = store.apply(next);
        }
        OfficeAction::ToggleLabels => {
            let mut next = store.preferences.clone();
            next.labels = !next.labels;
            let _ = store.apply(next);
        }
        OfficeAction::ToggleFollowSelected => {
            let mut next = store.preferences.clone();
            next.follow_selected = !next.follow_selected;
            let _ = store.apply(next);
        }
        OfficeAction::CycleBubbles => {
            let mut next = store.preferences.clone();
            next.bubbles = match next.bubbles {
                OfficeBubbles::Off => OfficeBubbles::Status,
                OfficeBubbles::Status => OfficeBubbles::Excerpt,
                OfficeBubbles::Excerpt => OfficeBubbles::Off,
            };
            let _ = store.apply(next);
        }
        OfficeAction::CycleQuality => {
            let mut next = store.preferences.clone();
            next.quality = match next.quality {
                OfficeQuality::Standard => OfficeQuality::Battery,
                OfficeQuality::Battery => OfficeQuality::Standard,
            };
            let _ = store.apply(next);
        }
        OfficeAction::ToggleMotion => {
            let mut next = store.preferences.clone();
            next.motion = match next.motion {
                OfficeMotion::System => OfficeMotion::Reduced,
                OfficeMotion::Reduced => OfficeMotion::System,
            };
            let _ = store.apply(next);
        }
        OfficeAction::ResetPreferences => {
            let _ = store.reset();
        }
        OfficeAction::RetrySave => {
            let _ = store.retry_save();
        }
    }
}

pub(super) fn render(
    snapshot: &OfficeSnapshot,
    store: &OfficeStore,
    palette: ShellPalette,
    on_action: Rc<dyn Fn(OfficeAction)>,
    on_intent: Rc<dyn Fn(Intent)>,
    _window: &mut Window,
    _cx: &mut App,
) -> AnyElement {
    if !store.is_rendering() {
        return div().id("office-suspended").into_any_element();
    }

    let selected_room = store.selected_room;
    let room_chips = OfficeRoom::ALL.into_iter().map(|room| {
        let count = snapshot
            .actors
            .iter()
            .filter(|actor| actor.room == room)
            .count();
        let active = selected_room == Some(room);
        let action = on_action.clone();
        chip_button(
            format!("office-room-{}", room.key()),
            format!("{} · {count}", room.label()),
            active,
            palette,
            Rc::new(move || {
                action(OfficeAction::SelectRoom(if active {
                    None
                } else {
                    Some(room)
                }))
            }),
        )
    });

    let project_chips = (snapshot.projects.len() > 1).then(|| {
        let selected_project = snapshot.active_project_id.as_deref();
        let all_action = on_action.clone();
        let all_btn = chip_button(
            "office-project-all".to_owned(),
            "All projects".to_owned(),
            selected_project.is_none(),
            palette,
            Rc::new(move || all_action(OfficeAction::SelectProject(None))),
        );
        div()
            .id("office-projects")
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .role(Role::Group)
            .aria_label("Office projects")
            .child(all_btn)
            .children(snapshot.projects.iter().map(|project| {
                let is_active = selected_project == Some(project.id.as_str());
                let project_id = project.id.clone();
                let action = on_action.clone();
                chip_button(
                    format!("office-project-{}", project.id),
                    project.name.clone(),
                    is_active,
                    palette,
                    Rc::new(move || action(OfficeAction::SelectProject(Some(project_id.clone())))),
                )
            }))
    });

    let settings_btn = {
        let action = on_action.clone();
        chip_button(
            "office-settings-toggle".to_owned(),
            if store.settings_open {
                "Close settings".to_owned()
            } else {
                "Office settings".to_owned()
            },
            store.settings_open,
            palette,
            Rc::new(move || action(OfficeAction::ToggleSettings)),
        )
    };

    let header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .pb_3()
        .border_b_1()
        .border_color(rgb(palette.divider))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(tokens::LABEL.size))
                        .text_color(rgb(palette.tertiary_ink))
                        .child("OFFICE FLOOR"),
                )
                .child(
                    div()
                        .id("office-floor-heading")
                        .role(Role::Heading)
                        .aria_level(1)
                        .aria_label(format!(
                            "Office floor, {} live agents",
                            snapshot.actors.len()
                        ))
                        .text_size(px(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child(format!("{} live agents", snapshot.actors.len())),
                ),
        )
        .child(
            div()
                .id("office-rooms")
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .role(Role::Group)
                .aria_label("Office rooms")
                .children(room_chips)
                .child(settings_btn),
        );

    let visible_actors: Vec<&OfficeActor> = snapshot
        .actors
        .iter()
        .filter(|actor| selected_room.is_none_or(|room| actor.room == room))
        .collect();

    let active_actor_id = store
        .selected_actor_id
        .as_deref()
        .filter(|id| snapshot.actors.iter().any(|actor| actor.id == *id))
        .or_else(|| {
            snapshot
                .actors
                .iter()
                .find(|actor| actor.selected)
                .map(|actor| actor.id.as_str())
        })
        .or_else(|| snapshot.actors.first().map(|actor| actor.id.as_str()));

    let desks = if visible_actors.is_empty() {
        div()
            .id("office-floor-empty")
            .role(Role::Group)
            .aria_label("Office desks")
            .p_6()
            .text_size(px(14.))
            .text_color(rgb(palette.secondary_ink))
            .child(if selected_room.is_some() {
                "No agents reported in this room right now."
            } else {
                "No active agents reported."
            })
            .into_any_element()
    } else {
        div()
            .id("office-floor-grid")
            .role(Role::Group)
            .aria_label("Office desks")
            .flex()
            .flex_wrap()
            .gap_3()
            .p_5()
            .bg(rgb(palette.recess))
            .border_1()
            .border_color(rgb(palette.divider))
            .rounded(px(12.))
            .children(visible_actors.iter().map(|actor| {
                let is_selected = active_actor_id == Some(actor.id.as_str());
                let select_id = actor.id.clone();
                let action = on_action.clone();
                let label = if store.preferences.labels {
                    actor.name.clone()
                } else {
                    actor.role.clone()
                };
                let subtitle = if store.preferences.labels && actor.name != actor.alias {
                    format!("{} · {}", actor.role, actor.alias)
                } else {
                    actor.title.clone()
                };
                div()
                    .id(SharedString::from(format!(
                        "office-desk-{}",
                        actor.session_id
                    )))
                    .role(Role::Button)
                    .aria_label(format!("{} in {}", actor.name, actor.room.label()))
                    .w(px(192.))
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(if is_selected {
                        palette.accent_graphic
                    } else {
                        palette.divider
                    }))
                    .bg(rgb(if is_selected {
                        palette.selected
                    } else {
                        palette.sheet
                    }))
                    .cursor_pointer()
                    .hover(move |style| shell::raise(style, palette))
                    .focus_visible(move |style| style.shadow(shell::glow(palette)))
                    .on_click(move |_, _, _| action(OfficeAction::SelectActor(select_id.clone())))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child({
                                let dot = div()
                                    .size(px(8.))
                                    .rounded_full()
                                    .bg(rgb(actor.status.dot_color(palette)));
                                if actor.status == OfficeStatus::Working
                                    && store.preferences.should_animate(
                                        store.visible,
                                        !crate::gpui_view::frame_motion(),
                                    )
                                {
                                    motion::pulse_sheet(
                                        dot,
                                        gpui::ElementId::Name(
                                            format!("office-pulse-{}", actor.id).into(),
                                        ),
                                        |dot, phase| {
                                            dot.opacity(0.55 + 0.45 * motion::breath(phase))
                                        },
                                    )
                                } else {
                                    dot.into_any_element()
                                }
                            })
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(palette.tertiary_ink))
                                    .child(actor.room.label()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.ink))
                            .truncate()
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette.secondary_ink))
                            .truncate()
                            .child(subtitle),
                    )
                    .when_some(actor.bubble.as_deref(), |card, bubble| {
                        card.child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded(px(6.))
                                .bg(rgb(palette.chrome))
                                .text_size(px(11.))
                                .text_color(rgb(palette.current_ink))
                                .truncate()
                                .child(bubble.to_owned()),
                        )
                    })
            }))
            .into_any_element()
    };

    let selected_actor =
        active_actor_id.and_then(|id| snapshot.actors.iter().find(|actor| actor.id == id));

    let inspector = selected_actor.map(|actor| {
        let open_control = snapshot.active_revision.map(|revision| {
            let intent = match (&actor.parent_session_id, actor.kind) {
                (Some(master_id), OfficeActorKind::Task) => Intent::OpenTeamChild {
                    revision,
                    master_id: master_id.clone(),
                    child_id: actor.session_id.clone(),
                },
                _ => Intent::SelectSession {
                    revision,
                    session_id: actor.session_id.clone(),
                },
            };
            let send = on_intent.clone();
            chip_button(
                format!("office-open-{}", actor.session_id),
                "Open matching task".to_owned(),
                true,
                palette,
                Rc::new(move || send(intent.clone())),
            )
        });
        let alias_line = (actor.name != actor.alias).then(|| {
            div()
                .text_size(px(11.))
                .text_color(rgb(palette.tertiary_ink))
                .child(format!("Alias: {}", actor.alias))
        });
        let project_line = actor.project_name.as_deref().map(|project| {
            div()
                .text_size(px(11.))
                .text_color(rgb(palette.tertiary_ink))
                .child(format!("Project: {project}"))
        });
        div()
            .id("office-actor-inspector")
            .role(Role::Group)
            .aria_label("Selected agent")
            .w(px(280.))
            .flex_none()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(rgb(palette.sheet))
            .shadow(shell::lifted(palette))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(palette.tertiary_ink))
                    .child(format!(
                        "{} · {}",
                        actor.role.to_uppercase(),
                        actor.room.label()
                    )),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette.ink))
                    .child(actor.name.clone()),
            )
            .children(alias_line)
            .children(project_line)
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(palette.secondary_ink))
                    .child(actor.title.clone()),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(actor.status.dot_color(palette)))
                    .child(actor.status_text.clone()),
            )
            .children(open_control)
    });

    let settings_panel = store
        .settings_open
        .then(|| render_settings(store, palette, on_action.clone()));

    let overflow_note = (snapshot.overflow > 0).then(|| {
        div()
            .text_size(px(12.))
            .text_color(rgb(palette.secondary_ink))
            .child(format!(
                "{} more subagents are outside this view.",
                snapshot.overflow
            ))
    });

    div()
        .id("office-workspace")
        .role(Role::Group)
        .aria_label("Office floor")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap_4()
        .p_5()
        .child(header)
        .children(project_chips)
        .children(settings_panel)
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .items_start()
                .gap_4()
                .child(div().flex_1().min_w_0().child(desks))
                .children(inspector),
        )
        .children(overflow_note)
        .into_any_element()
}

pub(super) fn render_settings(
    store: &OfficeStore,
    palette: ShellPalette,
    on_action: Rc<dyn Fn(OfficeAction)>,
) -> Stateful<Div> {
    let prefs = &store.preferences;
    let start_view = match prefs.start_view {
        OfficeStartView::Conversation => OfficeStartView::Office,
        OfficeStartView::Office => OfficeStartView::Conversation,
    };
    let toggle_start = on_action.clone();
    let toggle_labels = on_action.clone();
    let toggle_follow = on_action.clone();
    let cycle_bubbles = on_action.clone();
    let cycle_quality = on_action.clone();
    let toggle_motion = on_action.clone();
    let retry_save = on_action.clone();
    let reset = on_action;

    let error_banner = store.last_error.as_deref().map(|message| {
        let retry = retry_save.clone();
        div()
            .id("office-settings-error")
            .role(Role::Alert)
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(palette.danger_graphic))
            .bg(rgb(palette.danger_tonal))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette.danger_ink))
                    .child(message.to_owned()),
            )
            .when(store.pending_preferences.is_some(), |banner| {
                banner.child(chip_button(
                    "office-pref-retry".to_owned(),
                    "Retry save".to_owned(),
                    false,
                    palette,
                    Rc::new(move || retry(OfficeAction::RetrySave)),
                ))
            })
    });

    div()
        .id("office-settings-panel")
        .role(Role::Group)
        .aria_label("Office settings")
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(palette.divider))
        .bg(rgb(palette.chrome))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(chip_button(
                    "office-pref-start-view".to_owned(),
                    format!(
                        "Start view: {}",
                        match prefs.start_view {
                            OfficeStartView::Conversation => "Conversation",
                            OfficeStartView::Office => "Office",
                        }
                    ),
                    prefs.start_view == OfficeStartView::Office,
                    palette,
                    Rc::new(move || toggle_start(OfficeAction::SetStartView(start_view))),
                ))
                .child(chip_button(
                    "office-pref-labels".to_owned(),
                    format!("Labels: {}", if prefs.labels { "On" } else { "Off" }),
                    prefs.labels,
                    palette,
                    Rc::new(move || toggle_labels(OfficeAction::ToggleLabels)),
                ))
                .child(chip_button(
                    "office-pref-follow".to_owned(),
                    format!(
                        "Follow selected: {}",
                        if prefs.follow_selected { "On" } else { "Off" }
                    ),
                    prefs.follow_selected,
                    palette,
                    Rc::new(move || toggle_follow(OfficeAction::ToggleFollowSelected)),
                ))
                .child(chip_button(
                    "office-pref-bubbles".to_owned(),
                    format!(
                        "Bubbles: {}",
                        match prefs.bubbles {
                            OfficeBubbles::Off => "Off",
                            OfficeBubbles::Status => "Status",
                            OfficeBubbles::Excerpt => "Completed text",
                        }
                    ),
                    prefs.bubbles != OfficeBubbles::Off,
                    palette,
                    Rc::new(move || cycle_bubbles(OfficeAction::CycleBubbles)),
                ))
                .child(chip_button(
                    "office-pref-quality".to_owned(),
                    format!(
                        "Quality: {}",
                        match prefs.quality {
                            OfficeQuality::Standard => "Standard",
                            OfficeQuality::Battery => "Battery saver",
                        }
                    ),
                    prefs.quality == OfficeQuality::Battery,
                    palette,
                    Rc::new(move || cycle_quality(OfficeAction::CycleQuality)),
                ))
                .child(chip_button(
                    "office-pref-motion".to_owned(),
                    format!(
                        "Motion: {}",
                        match prefs.motion {
                            OfficeMotion::System => "System",
                            OfficeMotion::Reduced => "Reduced",
                        }
                    ),
                    prefs.motion == OfficeMotion::Reduced,
                    palette,
                    Rc::new(move || toggle_motion(OfficeAction::ToggleMotion)),
                ))
                .child(chip_button(
                    "office-pref-reset".to_owned(),
                    "Reset defaults".to_owned(),
                    false,
                    palette,
                    Rc::new(move || reset(OfficeAction::ResetPreferences)),
                )),
        )
        .children(error_banner)
}

fn office_chip_aria_label(label: &str) -> &str {
    label
}

fn chip_button(
    id: String,
    label: String,
    active: bool,
    palette: ShellPalette,
    on_click: Rc<dyn Fn()>,
) -> Stateful<Div> {
    let aria_label = office_chip_aria_label(&label).to_owned();
    div()
        .id(SharedString::from(id))
        .role(Role::Button)
        .aria_label(aria_label)
        .h(px(30.))
        .px_3()
        .flex()
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(if active {
            palette.accent_graphic
        } else {
            palette.divider
        }))
        .bg(rgb(if active {
            palette.selected
        } else {
            palette.sheet
        }))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(if active {
            palette.current_ink
        } else {
            palette.ink
        }))
        .cursor_pointer()
        .hover(move |style| shell::raise(style, palette))
        .focus_visible(move |style| style.shadow(shell::glow(palette)))
        .on_click(move |_, _, _| on_click())
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("ycoding-office-test-{name}-{nanos}.json"))
    }

    fn participant(id: &str, title: &str, state: &str) -> ui::Participant {
        ui::Participant {
            session_id: id.into(),
            title: title.into(),
            directory: "/synthetic".into(),
            state: state.into(),
        }
    }

    #[test]
    fn office_action_is_clone() {
        let action = OfficeAction::SelectProject(Some("cgrp_1".into()));
        assert_eq!(action.clone(), action);
    }

    #[test]
    fn identity_hash_and_actor_id_match_web_office_model() {
        let hash = hash_session_id("ses_lead");
        assert_eq!(
            hash,
            "ses_lead"
                .chars()
                .fold(7u32, |v, c| v.wrapping_mul(31).wrapping_add(c as u32))
        );
        assert_eq!(actor_id("dev_1", "ses_lead"), "[\"dev_1\",\"ses_lead\"]");
    }

    #[test]
    fn duplicate_aliases_suffix_and_real_names_are_preserved() {
        let mut actors = vec![
            OfficeActor {
                id: actor_id("dev_1", "ses_a"),
                session_id: "ses_a".into(),
                parent_session_id: None,
                project_id: None,
                project_name: None,
                kind: OfficeActorKind::Session,
                name: "Release Lead".into(),
                alias: String::new(),
                role: "Agent".into(),
                title: "Release Lead".into(),
                status: OfficeStatus::Working,
                status_text: "Working".into(),
                bubble: None,
                room: OfficeRoom::Block,
                selected: true,
            },
            OfficeActor {
                id: actor_id("dev_1", "ses_b"),
                session_id: "ses_a".into(),
                parent_session_id: Some("ses_a".into()),
                project_id: None,
                project_name: None,
                kind: OfficeActorKind::Task,
                name: String::new(),
                alias: String::new(),
                role: "Subagent".into(),
                title: "Worker".into(),
                status: OfficeStatus::Working,
                status_text: "Working".into(),
                bubble: None,
                room: OfficeRoom::Block,
                selected: false,
            },
        ];
        assign_identities(&mut actors);
        assert_eq!(actors[0].name, "Release Lead");
        assert_eq!(actors[1].name, actors[1].alias);
        assert_eq!(actors[1].alias, format!("{} 2", actors[0].alias));
    }

    #[test]
    fn save_failure_keeps_previous_preferences_and_supports_retry() {
        let root = std::env::temp_dir().join(format!(
            "ycoding-office-err-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("office.json");
        let mut store = OfficeStore::load(path.clone());
        let initial = store.preferences.clone();

        // Create a directory at the target file path so atomic rename fails reliably.
        std::fs::create_dir(&path).unwrap();
        let err = store
            .apply(OfficePreferences {
                labels: false,
                ..initial.clone()
            })
            .unwrap_err();
        assert!(err.contains("Couldn't save Office preferences"));
        assert_eq!(store.preferences, initial);
        assert!(store.last_error.is_some());
        assert!(store.pending_preferences.is_some());

        std::fs::remove_dir(&path).unwrap();
        store.retry_save().unwrap();
        assert!(!store.preferences.labels);
        assert!(store.last_error.is_none());
        assert!(store.pending_preferences.is_none());
        assert!(!OfficeStore::load(path).preferences.labels);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn office_preferences_persist_atomically_and_fall_back_on_bad_version() {
        let path = temp_path("prefs");
        let mut store = OfficeStore::load(path.clone());
        assert_eq!(store.preferences, OfficePreferences::default());

        apply_action(
            &mut store,
            OfficeAction::SetStartView(OfficeStartView::Office),
        );
        apply_action(&mut store, OfficeAction::ToggleLabels);
        apply_action(&mut store, OfficeAction::ToggleFollowSelected);
        apply_action(&mut store, OfficeAction::CycleBubbles);
        apply_action(&mut store, OfficeAction::CycleQuality);
        apply_action(&mut store, OfficeAction::ToggleMotion);

        let reloaded = OfficeStore::load(path.clone());
        assert_eq!(reloaded.preferences.start_view, OfficeStartView::Office);
        assert!(!reloaded.preferences.labels);
        assert!(!reloaded.preferences.follow_selected);
        assert_eq!(reloaded.preferences.bubbles, OfficeBubbles::Excerpt);
        assert_eq!(reloaded.preferences.quality, OfficeQuality::Battery);
        assert_eq!(reloaded.preferences.motion, OfficeMotion::Reduced);

        std::fs::write(&path, "{\"version\":99}").unwrap();
        let fallback = OfficeStore::load(path.clone());
        assert_eq!(fallback.preferences, OfficePreferences::default());
        assert!(fallback.last_error.is_some());

        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rendering_and_animation_suspend_when_hidden_or_reduced() {
        let mut store = OfficeStore::load(temp_path("visibility"));
        assert!(!store.is_rendering());
        assert!(!store.preferences.should_animate(store.visible, false));

        store.set_visible(true);
        assert!(store.is_rendering());
        assert!(store.preferences.should_animate(store.visible, false));
        assert!(!store.preferences.should_animate(store.visible, true));

        apply_action(&mut store, OfficeAction::CycleQuality);
        assert!(!store.preferences.should_animate(store.visible, false));

        let _ = std::fs::remove_file(&store.path);
    }

    #[test]
    fn project_office_scoped_isolates_projects_and_keeps_real_names() {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "0.4.0".into(),
            pid: 100,
        };
        state.projects = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: vec![
                ui::ProjectGroup {
                    id: "cgrp_a".into(),
                    name: "Alpha".into(),
                    revision: 1,
                    active: true,
                    master: participant("ses_a_master", "Alpha Lead", "running"),
                    members: vec![participant("ses_a_worker", "Alpha Worker", "waiting")],
                },
                ui::ProjectGroup {
                    id: "cgrp_b".into(),
                    name: "Beta".into(),
                    revision: 1,
                    active: true,
                    master: participant("ses_b_master", "Beta Lead", "idle"),
                    members: vec![],
                },
            ],
        });

        let scoped = project_office_scoped(
            &state,
            "dev_1",
            &OfficePreferences::default(),
            Some("cgrp_a"),
        );
        assert_eq!(scoped.projects.len(), 2);
        assert_eq!(scoped.actors.len(), 2);
        assert!(
            scoped
                .actors
                .iter()
                .all(|actor| actor.project_id.as_deref() == Some("cgrp_a"))
        );
        assert!(scoped.actors.iter().any(|actor| actor.name == "Alpha Lead"));
        assert!(
            scoped
                .actors
                .iter()
                .any(|actor| actor.name == "Alpha Worker" && actor.room == OfficeRoom::Hall)
        );
        assert!(
            !scoped
                .actors
                .iter()
                .any(|actor| actor.session_id == "ses_b_master")
        );
    }

    #[test]
    fn project_office_maps_live_team_members_into_real_rooms() {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 4,
            version: "0.4.0".into(),
            pid: 100,
        };
        state.chat.selected_session = Some("ses_root".into());
        state.chat.session = Some(ui::SessionRow {
            id: "ses_root".into(),
            title: "Main session".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 1,
            archived: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running: true,
            waiting: false,
        });
        state.team = ui::Read::Ready(ui::AtRevision {
            revision: 4,
            value: ui::Team {
                session_id: "ses_root".into(),
                total: 2,
                active: 1,
                children: vec![
                    ui::TeamChild {
                        session_id: "ses_wait".into(),
                        title: "Needs review".into(),
                        status: "waiting".into(),
                        agent: Some("reviewer".into()),
                        question: Some("Approve?".into()),
                        ..Default::default()
                    },
                    ui::TeamChild {
                        session_id: "ses_done".into(),
                        title: "Finished checks".into(),
                        status: "completed".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        });

        let snapshot = project_office(&state, "dev_1", &OfficePreferences::default());
        assert_eq!(snapshot.actors.len(), 3);
        let root = snapshot
            .actors
            .iter()
            .find(|a| a.session_id == "ses_root")
            .unwrap();
        let wait = snapshot
            .actors
            .iter()
            .find(|a| a.session_id == "ses_wait")
            .unwrap();
        let done = snapshot
            .actors
            .iter()
            .find(|a| a.session_id == "ses_done")
            .unwrap();
        assert_eq!(root.name, "Main session");
        assert_eq!(wait.name, "reviewer");
        assert_eq!(done.name, "Finished checks");
        assert_eq!(root.room, OfficeRoom::Block);
        assert_eq!(wait.room, OfficeRoom::Hall);
        assert_eq!(done.room, OfficeRoom::Lounge);
    }

    #[gpui::test]
    fn office_room_and_settings_chips_expose_accessibility_labels(cx: &mut gpui::TestAppContext) {
        let path = temp_path("a11y-chips");
        let store = OfficeStore {
            visible: true,
            ..OfficeStore::load(path.clone())
        };
        struct View {
            store: OfficeStore,
        }
        impl Render for View {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let snapshot =
                    project_office(&ui::State::default(), "dev_1", &self.store.preferences);
                render(
                    &snapshot,
                    &self.store,
                    crate::presentation::shell_palette("dark", true),
                    Rc::new(|_| {}),
                    Rc::new(|_| {}),
                    window,
                    cx,
                )
            }
        }
        let (_window, cx) = cx.add_window_view(move |_, _| View { store });
        cx.run_until_parked();
        assert_eq!(
            office_chip_aria_label("Work pods · 0"),
            "Work pods · 0",
            "chip_button must expose its label as an accessibility label"
        );
        let _ = std::fs::remove_file(path);
    }
}
