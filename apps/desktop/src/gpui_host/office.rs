use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, App, Bounds, Div, FontWeight, Role, ScrollHandle, SharedString,
    Stateful, Window, div, prelude::*, px, rgb, rgba,
};
use serde::{Deserialize, Serialize};

use super::{Action, Desktop, Root, icons, motion, screen_index, settings_pages, shell};
use crate::gpui_view::{SceneProbe, action_button_with_body};
use crate::presentation::ShellPalette;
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
    map_open: bool,
    more_open: bool,
    list_open: bool,
    scope: String,
    rail: gpui::ScrollHandle,
    body: gpui::ScrollHandle,
    focus: Option<gpui::FocusHandle>,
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
            map_open: false,
            more_open: false,
            list_open: false,
            scope: String::new(),
            rail: gpui::ScrollHandle::new(),
            body: gpui::ScrollHandle::new(),
            focus: None,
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
        if !visible {
            self.map_open = false;
            self.selected_room = None;
            self.list_open = false;
            self.focus = None;
        }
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
        self.map_open = true;
        self.selected_room = room;
        if room.is_some() {
            self.selected_actor_id = None;
        }
    }

    pub(super) fn select_project(&mut self, project_id: Option<String>) {
        self.selected_project_id = project_id;
        self.selected_room = None;
        self.selected_actor_id = None;
    }

    pub(super) fn select_actor(&mut self, actor_id: Option<String>) {
        self.selected_actor_id = actor_id;
    }

    fn sync_scope(&mut self, scope: &str) {
        if !scope.is_empty() && self.scope != scope {
            if !self.scope.is_empty() {
                self.selected_actor_id = None;
                self.selected_room = None;
                self.body.set_offset(gpui::point(px(0.), px(0.)));
            }
            scope.clone_into(&mut self.scope);
        }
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) enum OfficeDataState {
    #[default]
    Unavailable,
    Loading,
    Ready,
    Failed(String),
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
    pub connection_status: Option<OfficeStatus>,
    pub team_state: OfficeDataState,
    current_team: bool,
    current_projects: bool,
    next_team: Option<(String, String)>,
    requests: usize,
    pub project_filter_missing: bool,
}

pub(super) fn hash_session_id(session_id: &str) -> u32 {
    session_id.chars().fold(7u32, |value, ch| {
        value.wrapping_mul(31).wrapping_add(ch as u32)
    })
}

pub(super) fn actor_id(device_id: &str, session_id: &str) -> String {
    serde_json::json!([device_id, session_id]).to_string()
}

fn desk_name(actor: &OfficeActor) -> &str {
    if actor.name.trim().is_empty() {
        &actor.role
    } else {
        &actor.name
    }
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

    let projects_at = crate::view::displayable_at(&state.projects, &state.connection);
    let current_projects = projects_at.is_some_and(|(_, revision)| revision.is_some())
        && state.project_home.catalog_error.is_none();
    let project_groups: &[ui::ProjectGroup] =
        projects_at.map_or(&[], |(groups, _)| groups.as_slice());
    let current_team = crate::team::current(state);
    let next_team = current_team.and_then(|(team, _)| {
        if matches!(team.paging, Read::Loading) {
            return None;
        }
        Some((team.session_id.clone(), team.next.clone()?))
    });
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
    let project_filter_missing =
        project_filter.is_some_and(|id| !project_groups.iter().any(|group| group.id == id));
    let team_state = match &state.team {
        Read::Ready(at) if current_team.is_some() => match &at.value.paging {
            Read::Failed(error) => OfficeDataState::Failed(crate::view::safe_text(error)),
            Read::Loading => OfficeDataState::Loading,
            _ => OfficeDataState::Ready,
        },
        Read::Ready(_) => OfficeDataState::Loading,
        Read::Loading => OfficeDataState::Loading,
        Read::Failed(error) => OfficeDataState::Failed(crate::view::safe_text(error)),
        Read::Unavailable => OfficeDataState::Unavailable,
    };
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
        .filter(|session| {
            state
                .chat
                .selected_session
                .as_ref()
                .is_none_or(|id| id == &session.id)
        })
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
            if !state
                .chat
                .session
                .as_ref()
                .is_some_and(|session| session.id == session_id && session.status_known)
            {
                OfficeStatus::Unknown
            } else if state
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
        && state
            .chat
            .selected_session
            .as_ref()
            .is_none_or(|session| session == &team.session_id)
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
                role: real_name_candidate(child.agent.as_deref())
                    .unwrap_or_else(|| "Subagent".into()),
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
                kind: OfficeActorKind::Session,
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
        connection_status: connection_override,
        team_state,
        current_team: current_team.is_some(),
        current_projects,
        next_team,
        requests: crate::view::dockable_requests(state).len(),
        project_filter_missing,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum OfficeAction {
    SelectRoom(Option<OfficeRoom>),
    SelectProject(Option<String>),
    SelectActor(String),
    ToggleMap,
    ToggleMore,
    Navigate(usize),
    Pages,
    Search,
    Open {
        scope: String,
        revision: u64,
        session_id: String,
        parent: Option<String>,
    },
    Index,
    Close,
    Requests,
    OpenTeamTree,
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
        OfficeAction::ToggleMap => {
            store.map_open = !store.map_open;
            store.more_open = false;
            store.selected_room = None;
        }
        OfficeAction::ToggleMore => store.more_open = !store.more_open,
        OfficeAction::Pages => store.list_open = true,
        OfficeAction::Navigate(_)
        | OfficeAction::Open { .. }
        | OfficeAction::Search
        | OfficeAction::Index
        | OfficeAction::Requests
        | OfficeAction::Close => store.list_open = false,
        OfficeAction::OpenTeamTree => store.set_visible(false),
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

const OFFICE_BOT_MASKS: [[&str; 12]; 3] = [
    [
        "............",
        ".....##.....",
        ".....##.....",
        "..########..",
        "..########..",
        ".##..##..##.",
        ".##..##..##.",
        ".##########.",
        ".####..####.",
        ".##########.",
        "...######...",
        "............",
    ],
    [
        "............",
        "...##..##...",
        "...##..##...",
        "..########..",
        ".##########.",
        ".##..##..##.",
        ".##..##..##.",
        ".##########.",
        ".##########.",
        "...##..##...",
        "...##..##...",
        "............",
    ],
    [
        "............",
        ".##......##.",
        ".##......##.",
        ".##########.",
        ".##########.",
        "###..##..###",
        "###..##..###",
        "############",
        "############",
        "..########..",
        "....####....",
        "............",
    ],
];

const OFFICE_MOUNTAIN_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 100" width="300" height="100" preserveAspectRatio="none"><rect width="300" height="100" fill="#191c2c"/><defs><radialGradient id="haze"><stop stop-color="#c6a2ff" stop-opacity="0.6"/><stop offset="1" stop-color="#988bf4" stop-opacity="0"/></radialGradient></defs><ellipse fill="url(#haze)" cx="200" cy="55" rx="99" ry="66"/><g shape-rendering="crispEdges"><rect x="12" y="3" width="1.5" height="1.5" fill="#c7ceff" opacity="0.25"/><rect x="43" y="20" width="1.5" height="1.5" fill="#c7ceff" opacity="0.4"/><rect x="74" y="31" width="1.5" height="1.5" fill="#c7ceff" opacity="0.55"/><rect x="105" y="36" width="1.5" height="1.5" fill="#c7ceff" opacity="0.7"/><rect x="136" y="35" width="1.5" height="1.5" fill="#c7ceff" opacity="0.85"/><rect x="167" y="28" width="1.5" height="1.5" fill="#c7ceff" opacity="0.25"/><rect x="198" y="15" width="1.5" height="1.5" fill="#c7ceff" opacity="0.4"/><rect x="229" y="36" width="1.5" height="1.5" fill="#c7ceff" opacity="0.55"/><rect x="260" y="11" width="1.5" height="1.5" fill="#c7ceff" opacity="0.7"/><rect x="6" y="20" width="1.5" height="1.5" fill="#c7ceff" opacity="0.85"/><rect x="37" y="23" width="1.5" height="1.5" fill="#c7ceff" opacity="0.25"/><rect x="68" y="20" width="1.5" height="1.5" fill="#c7ceff" opacity="0.4"/><rect x="99" y="11" width="1.5" height="1.5" fill="#c7ceff" opacity="0.55"/><rect x="130" y="36" width="1.5" height="1.5" fill="#c7ceff" opacity="0.7"/><rect x="161" y="15" width="1.5" height="1.5" fill="#c7ceff" opacity="0.85"/><rect x="192" y="28" width="1.5" height="1.5" fill="#c7ceff" opacity="0.25"/><rect x="223" y="35" width="1.5" height="1.5" fill="#c7ceff" opacity="0.4"/><rect x="254" y="36" width="1.5" height="1.5" fill="#c7ceff" opacity="0.55"/><rect x="0" y="31" width="1.5" height="1.5" fill="#c7ceff" opacity="0.7"/><rect x="31" y="20" width="1.5" height="1.5" fill="#c7ceff" opacity="0.85"/><rect x="62" y="3" width="1.5" height="1.5" fill="#c7ceff" opacity="0.25"/><rect x="93" y="20" width="1.5" height="1.5" fill="#c7ceff" opacity="0.4"/><rect x="124" y="31" width="1.5" height="1.5" fill="#c7ceff" opacity="0.55"/><rect x="155" y="36" width="1.5" height="1.5" fill="#c7ceff" opacity="0.7"/><rect x="186" y="35" width="1.5" height="1.5" fill="#c7ceff" opacity="0.85"/><path fill="#ffd4a6" d="M192 22h12v2h5v3h3v4h3v5h2v11h-2v4h-34V36h2v-6h3v-4h3v-2h3Z"/><path stroke="#cc92a7" stroke-width="2" fill="none" d="M181 39h37m-39 5h40m-38 5h34"/><path fill="#d59fb2" d="M186 51h27v4h-27z"/><path stroke="#9c94c8" stroke-width="2" fill="none" d="M146 32h16m5 0h6m-71-9h26m-13-3h17m97 12h33m-25-3h12"/><path fill="#393d67" d="M0 68h12v-5h10v-4h10v-5h12v-5h10v4h10v4h16v4h12v-6h9v-5h10v-6h12v-6h9v-5h12v6h9v6h9v4h10v5h10v6h17v-6h7v-6h11v-5h9v-5h5v-5h13v5h11v6h8v6h8v5h10v6h13v-6h26v48H0Z"/><path fill="#455f71" d="M0 58h10v-5h11v6h9v6h14v6h14v6h25v-5h13v-4h10v-4h10v-5h10v-5h12v4h16v5h9v4h13v6h32v-4h13v-6h13v-6h12v-5h12v-6h13v-4h15v-6h8v-5h17v76H0Z"/><path fill="#22494f" d="M0 71h22v4h22v5h25v4h40v-5h21v-5h13v-5h17v-4h17v-4h14v-4h15v5h13v5h16v6h17v6h18v7h36v20H0Z"/><path fill="#142930" d="M0 85h50v6h40v5h60v-3h23v-4h12v-3h21v-4h12v-4h22v-4h12v-4h9v-4h16v-4h9v-5h15v45H0Z"/><path transform="translate(48 98) scale(1.0)" fill="#102329" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z"/><path transform="translate(82 98) scale(1.33)" fill="#102329" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z"/><path transform="translate(107 98) scale(1.66)" fill="#102329" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z"/><path transform="translate(147 98) scale(1.0)" fill="#102329" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z"/><path transform="translate(171 98) scale(1.33)" fill="#102329" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z"/><path transform="translate(235 76.0) scale(1.66)" fill="#102329" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z"/><path transform="translate(250 74.6) scale(1.0)" fill="#102329" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z"/><path transform="translate(273 73.2) scale(1.33)" fill="#102329" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z"/><path transform="translate(290 71.8) scale(1.66)" fill="#102329" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z"/></g></svg>"##;

fn office_mountain() -> &'static Arc<gpui::Image> {
    static IMAGE: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Svg,
            OFFICE_MOUNTAIN_SVG.to_vec(),
        ))
    });
    &IMAGE
}

struct OfficeFloorMetrics {
    floor_pad_x: f32,
    floor_gap: f32,
    bot_size: f32,
}

fn office_floor_metrics(width: f32) -> OfficeFloorMetrics {
    if width <= 540. {
        OfficeFloorMetrics {
            floor_pad_x: 6.,
            floor_gap: 4.,
            bot_size: 34.,
        }
    } else {
        OfficeFloorMetrics {
            floor_pad_x: 18.,
            floor_gap: 12.,
            bot_size: 49.4,
        }
    }
}

fn pixel_bot(variant: usize, size: f32, dot_color: u32) -> Div {
    let tone = [0x73e3bd, 0xbca7ff, 0xffb478][variant % 3];
    let mask = OFFICE_BOT_MASKS[variant % OFFICE_BOT_MASKS.len()];
    let show_mouth = variant.is_multiple_of(OFFICE_BOT_MASKS.len());
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size * 0.31))
        .bg(rgb(0x12141d))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(size * 0.31))
                .bg(shell::alpha(tone, 0.1))
                .border_1()
                .border_color(shell::alpha(tone, 0.19)),
        )
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let unit_w = f32::from(bounds.size.width) / 12.;
                    let unit_h = f32::from(bounds.size.height) / 12.;
                    for (row, line) in mask.iter().enumerate() {
                        for (col, ch) in line.bytes().enumerate() {
                            if ch == b'#' {
                                let origin = gpui::point(
                                    bounds.origin.x + px(col as f32 * unit_w),
                                    bounds.origin.y + px(row as f32 * unit_h),
                                );
                                window.paint_quad(gpui::fill(
                                    Bounds {
                                        origin,
                                        size: gpui::size(px(unit_w + 0.25), px(unit_h + 0.25)),
                                    },
                                    rgb(tone),
                                ));
                            }
                        }
                    }
                    let mut eye = |x: f32, y: f32, w: f32, h: f32| {
                        let origin = gpui::point(
                            bounds.origin.x + px(x * unit_w),
                            bounds.origin.y + px(y * unit_h),
                        );
                        window.paint_quad(gpui::fill(
                            Bounds {
                                origin,
                                size: gpui::size(px(w * unit_w), px(h * unit_h)),
                            },
                            rgb(0x1c1d26),
                        ));
                    };
                    eye(3., 5., 2., 2.);
                    eye(7., 5., 2., 2.);
                    if show_mouth {
                        eye(5., 8., 2., 1.);
                    }
                },
            )
            .size(px(size * 0.605)),
        )
        .child(
            div()
                .absolute()
                .right(px(-2.))
                .bottom(px(-2.))
                .size(px(size * 0.265))
                .rounded_full()
                .border_2()
                .border_color(rgb(0x242639))
                .bg(rgb(dot_color)),
        )
}

fn desk_graphic() -> Div {
    div()
        .relative()
        .flex_none()
        .w(gpui::relative(0.8))
        .h(px(24.))
        .rounded(px(2.))
        .bg(rgb(0x926461))
        .border_t(px(4.))
        .border_color(rgb(0xdfac8c))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(-7.))
                .h(px(7.))
                .bg(rgb(0x292132)),
        )
        .child(
            div()
                .absolute()
                .left(gpui::relative(0.5))
                .ml(px(-23.))
                .bottom(px(14.))
                .w(px(54.))
                .h(px(39.))
                .bg(rgb(0x202338))
                .border_4()
                .border_color(rgb(0x4d4a68))
                .children((0..4).map(|row| {
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(4. + row as f32 * 8.))
                        .h(px(1.))
                        .bg(rgb(0x73e3bd))
                }))
                .child(
                    div()
                        .absolute()
                        .left(px(-4.))
                        .bottom(px(-7.))
                        .h(px(3.))
                        .w(px(54.))
                        .bg(rgb(0x141524)),
                ),
        )
}

fn floor_backdrop() -> Div {
    div()
        .absolute()
        .inset_0()
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    window.paint_quad(gpui::fill(bounds, rgb(0x242639)));
                    let tile = 23.;
                    let cols = (f32::from(bounds.size.width) / tile).ceil() as i32;
                    let rows = (f32::from(bounds.size.height) / tile).ceil() as i32;
                    for row in 0..rows {
                        for col in 0..cols {
                            if (row + col) % 2 == 0 {
                                let origin = gpui::point(
                                    bounds.origin.x + px(col as f32 * tile),
                                    bounds.origin.y + px(row as f32 * tile),
                                );
                                let w = (bounds.right() - origin.x).min(px(tile));
                                let h = (bounds.bottom() - origin.y).min(px(tile));
                                if w > px(0.) && h > px(0.) {
                                    window.paint_quad(gpui::fill(
                                        Bounds {
                                            origin,
                                            size: gpui::size(w, h),
                                        },
                                        rgb(0x30334b),
                                    ));
                                }
                            }
                        }
                    }
                },
            )
            .size_full(),
        )
        .child(
            div()
                .id("office-mountain-backdrop")
                .debug_selector(|| "office-mountain-backdrop".to_owned())
                .scene_probe("office-mountain-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(112.))
                .border_b(px(5.))
                .border_color(rgb(0x474760))
                .bg(rgb(0x191c2c))
                .child(
                    gpui::img(office_mountain().clone())
                        .size_full()
                        .object_fit(gpui::ObjectFit::Fill),
                )
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        |bounds, (), window, _| {
                            let width = f32::from(bounds.size.width);
                            let tile = 23.;
                            for col in 0..(width / tile).ceil() as usize {
                                let x = col as f32 * tile;
                                let from = 1. - x / width;
                                let to = (1. - (x + tile) / width).max(0.);
                                for row in 0..5 {
                                    let color = if (col + row).is_multiple_of(2) {
                                        0x30334b
                                    } else {
                                        0x242639
                                    };
                                    let y = row as f32 * tile;
                                    let quad = Bounds::new(
                                        bounds.origin + gpui::point(px(x), px(y)),
                                        gpui::size(px(tile.min(width - x)), px(tile.min(107. - y))),
                                    );
                                    window.paint_quad(gpui::fill(
                                        quad,
                                        gpui::linear_gradient(
                                            90.,
                                            gpui::linear_color_stop(shell::alpha(color, from), 0.),
                                            gpui::linear_color_stop(shell::alpha(color, to), 1.),
                                        ),
                                    ));
                                }
                            }
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(gpui::relative(0.5))
                    .h(px(107.)),
                ),
        )
}

fn status_banner_text(snapshot: &OfficeSnapshot) -> Option<(String, bool)> {
    if snapshot.project_filter_missing {
        return Some(("Selected project is no longer available.".to_owned(), true));
    }
    match snapshot.connection_status {
        Some(OfficeStatus::Reconnecting) => {
            return Some((
                if snapshot.actors.is_empty() {
                    "Reconnecting to runtime — live team positions will appear once connected."
                        .to_owned()
                } else {
                    "Reconnecting — showing last reported positions.".to_owned()
                },
                false,
            ));
        }
        Some(OfficeStatus::Offline) => {
            return Some((
                if snapshot.actors.is_empty() {
                    "Offline — runtime disconnected.".to_owned()
                } else {
                    "Offline — last reported team positions are stale.".to_owned()
                },
                true,
            ));
        }
        Some(OfficeStatus::Unknown) => {
            return Some(("Waiting for live runtime connection.".to_owned(), false));
        }
        _ => {}
    }
    match &snapshot.team_state {
        OfficeDataState::Loading => Some(("Loading live team roster…".to_owned(), false)),
        OfficeDataState::Failed(error) => Some((format!("Team roster unavailable: {error}"), true)),
        OfficeDataState::Ready | OfficeDataState::Unavailable => None,
    }
}

fn empty_floor_message(snapshot: &OfficeSnapshot, selected_room: Option<OfficeRoom>) -> String {
    if let Some(room) = selected_room {
        return format!("No agents reported in {} right now.", room.label());
    }
    if snapshot.project_filter_missing {
        return "Selected project is no longer available.".to_owned();
    }
    match snapshot.connection_status {
        Some(OfficeStatus::Reconnecting) => return "Reconnecting to runtime…".to_owned(),
        Some(OfficeStatus::Offline) => return "Offline — no live agents reachable.".to_owned(),
        _ => {}
    }
    match snapshot.team_state {
        OfficeDataState::Loading => "Loading live team roster…".to_owned(),
        OfficeDataState::Failed(_) => "Team roster could not be loaded.".to_owned(),
        OfficeDataState::Ready | OfficeDataState::Unavailable => {
            "No active agents reported.".to_owned()
        }
    }
}

fn resolve_active_actor_id<'a>(
    visible_actors: &[&'a OfficeActor],
    selected_actor_id: Option<&str>,
) -> Option<&'a str> {
    if let Some(id) = selected_actor_id {
        return visible_actors
            .iter()
            .find(|actor| actor.id == id)
            .map(|actor| actor.id.as_str());
    }
    visible_actors
        .iter()
        .find(|actor| actor.selected)
        .map(|actor| actor.id.as_str())
        .or_else(|| visible_actors.first().map(|actor| actor.id.as_str()))
}

pub(super) fn render(
    snapshot: &OfficeSnapshot,
    store: &OfficeStore,
    palette: ShellPalette,
    on_action: Rc<dyn Fn(OfficeAction)>,
    on_intent: Rc<dyn Fn(Intent)>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if !store.is_rendering() {
        return div().id("office-suspended").into_any_element();
    }
    let width = f32::from(window.viewport_size().width);
    let narrow = width <= 760.;
    let pad_x = if narrow {
        18.
    } else {
        (width * 0.051).clamp(22., 100.)
    };
    let content_width = (width - rail_width(width) - 2. * pad_x).clamp(0., 945.);
    let metrics = office_floor_metrics(content_width);
    let side_panel = store.map_open && width > 760.;
    let animate = store.preferences.should_animate(
        store.visible,
        !crate::gpui_view::frame_motion() || cx.reduce_motion(),
    );
    let link = |action: OfficeAction| -> Rc<dyn Fn()> {
        let send = on_action.clone();
        Rc::new(move || send(action.clone()))
    };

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

    let project_chips = (store.map_open
        && (!snapshot.projects.is_empty() || snapshot.active_project_id.is_some()))
    .then(|| {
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

    let rooms = store.map_open.then(|| {
        div()
            .id("office-rooms")
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(9.))
            .role(Role::Group)
            .aria_label("Office rooms")
            .children(room_chips)
    });
    let title_size = if width <= 500. {
        25.
    } else if narrow {
        28.
    } else {
        (width * 0.024).clamp(27., 36.)
    };
    let heading = div()
        .flex()
        .items_center()
        .justify_between()
        .mb(px(if narrow { 14. } else { 25. }))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(if width <= 500. { 11. } else { 12. }))
                        .line_height(px(23.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child("PROJECT COORDINATION"),
                )
                .child(
                    div()
                        .id("office-floor-heading")
                        .role(Role::Heading)
                        .aria_level(1)
                        .aria_label("Office floor")
                        .text_size(px(title_size))
                        .line_height(px(title_size * 1.2))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(palette.ink))
                        .child("Office floor"),
                ),
        )
        .child(
            action_button_with_body(
                "office-commands".into(),
                "⌘",
                "Commands".into(),
                None,
                link(OfficeAction::Navigate(69)),
            )
            .size(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .p_0()
            .text_size(px(19.))
            .text_color(rgb(palette.secondary_ink))
            .hover(move |style| style.bg(rgb(palette.hover))),
        );
    let requests = (snapshot.requests > 0).then(|| {
        chip_button(
            "office-requests".into(),
            if snapshot.requests == 1 {
                "1 request needs your reply".into()
            } else {
                format!("{} requests need your reply", snapshot.requests)
            },
            false,
            palette,
            link(OfficeAction::Requests),
        )
    });

    let visible_actors: Vec<&OfficeActor> = snapshot
        .actors
        .iter()
        .filter(|actor| selected_room.is_none_or(|room| actor.room == room))
        .collect();

    let active_actor_id =
        resolve_active_actor_id(&visible_actors, store.selected_actor_id.as_deref());

    let status_banner = status_banner_text(snapshot)
        .or_else(|| {
            (store.selected_actor_id.is_some() && active_actor_id.is_none()).then(|| {
                (
                    "The selected agent is no longer on this floor. Choose another desk.".into(),
                    false,
                )
            })
        })
        .map(|(message, is_alert)| {
            let reset_project = snapshot.project_filter_missing.then(|| {
                let action = on_action.clone();
                chip_button(
                    "office-reset-project".to_owned(),
                    "All projects".to_owned(),
                    false,
                    palette,
                    Rc::new(move || action(OfficeAction::SelectProject(None))),
                )
            });
            div()
                .id("office-status-banner")
                .debug_selector(|| "office-status-banner".to_owned())
                .scene_probe("office-status-banner")
                .role(if is_alert { Role::Alert } else { Role::Status })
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
                .border_color(rgb(if is_alert {
                    palette.warning_graphic
                } else {
                    palette.divider
                }))
                .bg(rgb(if is_alert {
                    palette.warning_tonal
                } else {
                    palette.chrome
                }))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(if is_alert {
                            palette.warning_ink
                        } else {
                            palette.secondary_ink
                        }))
                        .child(message),
                )
                .children(reset_project)
        });

    let desks = if visible_actors.is_empty() {
        let recovery = if selected_room.is_some() {
            let action = on_action.clone();
            Some(chip_button(
                "office-show-all-rooms".to_owned(),
                "Show all rooms".to_owned(),
                false,
                palette,
                Rc::new(move || action(OfficeAction::SelectRoom(None))),
            ))
        } else if snapshot.project_filter_missing {
            let action = on_action.clone();
            Some(chip_button(
                "office-empty-all-projects".to_owned(),
                "All projects".to_owned(),
                false,
                palette,
                Rc::new(move || action(OfficeAction::SelectProject(None))),
            ))
        } else {
            None
        };
        div()
            .id("office-floor-empty")
            .debug_selector(|| "office-floor-empty".to_owned())
            .scene_probe("office-floor-empty")
            .role(Role::Group)
            .aria_label("Office desks")
            .relative()
            .overflow_hidden()
            .w_full()
            .min_h(px(260.))
            .pt(px(124.))
            .pb(px(35.))
            .px(px(metrics.floor_pad_x))
            .rounded(px(18.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(floor_backdrop())
            .child(
                div()
                    .relative()
                    .px_4()
                    .py_3()
                    .rounded(px(10.))
                    .bg(rgba(0x14151dc8))
                    .border_1()
                    .border_color(rgb(0x474760))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(14.))
                            .text_color(rgb(0xf2f3f9))
                            .child(empty_floor_message(snapshot, selected_room)),
                    )
                    .children(recovery),
            )
            .into_any_element()
    } else {
        let focus: Rc<[gpui::FocusHandle]> = visible_actors
            .iter()
            .map(|actor| {
                window
                    .use_keyed_state(
                        SharedString::from(format!("office-focus-{}", actor.id)),
                        cx,
                        |_, cx| cx.focus_handle().tab_stop(true),
                    )
                    .read(cx)
                    .clone()
            })
            .collect();
        let columns = if side_panel && content_width < 700. {
            2
        } else {
            3
        };
        div()
            .id("office-floor-grid")
            .debug_selector(|| "office-floor-grid".to_owned())
            .scene_probe("office-floor-grid")
            .role(Role::Group)
            .aria_label("Agent desks")
            .relative()
            .overflow_hidden()
            .w_full()
            .min_w_0()
            .flex_none()
            .pt(px(105.))
            .pb(px(35.))
            .px(px(metrics.floor_pad_x))
            .rounded(px(18.))
            .child(floor_backdrop())
            .child(
                div()
                    .id("office-floor-desks")
                    .debug_selector(|| "office-floor-desks".to_owned())
                    .scene_probe("office-floor-desks")
                    .relative()
                    .grid()
                    .grid_cols(columns as u16)
                    .gap(px(metrics.floor_gap))
                    .w_full()
                    .max_h(px(
                        (f32::from(window.viewport_size().height) - 610.).max(150.)
                    ))
                    .overflow_y_scroll()
                    .children(visible_actors.iter().enumerate().map(|(index, actor)| {
                        let selected = active_actor_id == Some(actor.id.as_str());
                        let label = if store.preferences.labels {
                            desk_name(actor).to_owned()
                        } else {
                            String::new()
                        };
                        let bot =
                            pixel_bot(index, metrics.bot_size, actor.status.dot_color(palette));
                        let bot = if animate && actor.status == OfficeStatus::Working {
                            motion::cycle(
                                SharedString::from(format!("office-float-{}", actor.id)).into(),
                                Duration::from_secs(3),
                                |phase| {
                                    let offset = crate::presentation::ease(
                                        [0.42, 0., 0.58, 1.],
                                        1. - (2. * phase - 1.).abs(),
                                    );
                                    bot.top(px(-3. * offset))
                                },
                            )
                        } else {
                            bot.into_any_element()
                        };
                        let title =
                            format!("{} · {} · {}", actor.role, actor.title, actor.status_text);
                        let handles = focus.clone();
                        let body = div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .w_full()
                            .min_w_0()
                            .child(
                                div()
                                    .h(px(74.))
                                    .w_full()
                                    .flex()
                                    .justify_center()
                                    .pt(px(6.5))
                                    .child(bot),
                            )
                            .child(desk_graphic())
                            .child(
                                div()
                                    .mt(px(18.))
                                    .h(px(20.))
                                    .max_w_full()
                                    .line_height(px(20.))
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(label),
                            );
                        action_button_with_body(
                            format!("office-desk-{}", actor.session_id),
                            body,
                            format!("{} in {}", desk_name(actor), actor.room.label()),
                            Some(selected),
                            link(OfficeAction::SelectActor(actor.id.clone())),
                        )
                        .track_focus(&focus[index])
                        .aria_description(format!("{title} · {}", actor.session_id))
                        .tooltip(icons::hint(&title, palette))
                        .min_w_0()
                        .h(px(166.))
                        .pt(px(18.))
                        .pb(px(10.))
                        .px(px(2.))
                        .overflow_hidden()
                        .rounded(px(10.))
                        .border_1()
                        .shadow(Vec::new())
                        .border_color(if selected {
                            rgb(0x73e3bd).into()
                        } else {
                            gpui::transparent_black()
                        })
                        .bg(if selected { rgba(0x14151da0) } else { rgba(0) })
                        .text_color(rgb(if selected { 0x73e3bd } else { 0xf2f2fa }))
                        .hover(move |style| {
                            style.bg(if selected {
                                rgba(0x14151da0)
                            } else {
                                rgba(0x14151d80)
                            })
                        })
                        .focus_visible(move |style| {
                            style
                                .border_color(rgb(0xffffff))
                                .shadow(shell::glow(palette))
                        })
                        .on_key_down(move |event, window, cx| {
                            if event.keystroke.modifiers.modified() {
                                return;
                            }
                            let next = match event.keystroke.key.as_str() {
                                "left" => index.saturating_sub(1),
                                "right" => index + 1,
                                "up" => index.saturating_sub(columns),
                                "down" => index + columns,
                                "home" => 0,
                                "end" => handles.len() - 1,
                                _ => return,
                            };
                            if let Some(handle) = handles.get(next) {
                                window.focus(handle, cx);
                            }
                            cx.stop_propagation();
                        })
                    })),
            )
            .into_any_element()
    };

    let selected_actor =
        active_actor_id.and_then(|id| visible_actors.iter().copied().find(|actor| actor.id == id));
    let inspector = selected_actor.map(|actor| {
        let name = desk_name(actor);
        let label = format!(
            "Open matching task · {} · {} · {}",
            name,
            actor.title,
            actor.status.label()
        );
        let detail = |text: String| {
            div()
                .mt(px(3.))
                .text_size(px(if content_width <= 540. { 13. } else { 14. }))
                .line_height(px(20.))
                .text_color(rgb(palette.secondary_ink))
                .child(text)
        };
        let info = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_size(px(16.))
                    .line_height(px(23.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(palette.ink))
                    .child(name.to_owned()),
            )
            .child(detail(actor.title.clone()))
            .when(store.map_open, |info| {
                info.child(detail(format!(
                    "{} · {} · {}",
                    actor.role,
                    actor.room.label(),
                    actor.status.label()
                )))
                .when(actor.name != actor.alias, |info| {
                    info.child(detail(format!("Alias: {}", actor.alias)))
                })
                .when_some(actor.project_name.as_ref(), |info, project| {
                    info.child(detail(format!("Project: {project}")))
                })
            })
            .when_some(
                actor
                    .bubble
                    .as_ref()
                    .filter(|text| !store.map_open || text.as_str() != actor.status.label()),
                |info, text| info.child(detail(text.clone())),
            );
        let row = div()
            .flex()
            .items_center()
            .gap(px(if content_width <= 540. { 9. } else { 14. }))
            .w_full()
            .min_w_0()
            .min_h(px(67.))
            .px(px(5.))
            .py(px(13.))
            .child(icons::icon(icons::Icon::Bot, 19., palette.accent_graphic))
            .child(info)
            .child(settings_pages::chevron_right(16., palette.secondary_ink));
        let row = if let Some(intent) = task_intent(snapshot, actor) {
            let send = on_intent.clone();
            action_button_with_body(
                format!("office-open-{}", actor.session_id),
                row,
                "Open matching task".into(),
                None,
                Rc::new(move || send(intent.clone())),
            )
            .aria_description(format!("{label} · {}", actor.session_id))
            .w_full()
            .min_w_0()
            .p_0()
            .hover(move |style| style.bg(rgb(palette.hover)))
            .into_any_element()
        } else {
            div()
                .id("office-task-unavailable")
                .role(Role::Group)
                .aria_label(format!("{label}, unavailable"))
                .opacity(0.62)
                .child(row)
                .into_any_element()
        };
        div()
            .id("office-actor-inspector")
            .debug_selector(|| "office-actor-inspector".to_owned())
            .scene_probe("office-actor-inspector")
            .role(Role::Group)
            .aria_label("Selected agent")
            .when(!side_panel, |panel| panel.w_full())
            .when(side_panel, |panel| {
                panel.w(px(if width <= 1000. { 248. } else { 280. }))
            })
            .flex_none()
            .min_w_0()
            .p(px(if side_panel {
                16.
            } else {
                (content_width * 0.03).clamp(17., 29.)
            }))
            .rounded(px(18.))
            .border_1()
            .border_color(rgb(palette.divider))
            .bg(gpui::linear_gradient(
                125.,
                gpui::linear_color_stop(rgb(palette.sheet), 0.),
                gpui::linear_color_stop(rgb(palette.chrome), 1.),
            ))
            .child(row)
    });

    let overflow_note = (snapshot.overflow > 0).then(|| {
        div()
            .text_size(px(12.))
            .text_color(rgb(palette.secondary_ink))
            .child(format!(
                "{} more subagents are outside this view.",
                snapshot.overflow
            ))
    });

    let footer_links = div()
        .id("office-footer-links")
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(9.))
        .child(chip_button(
            "office-footer-settings".into(),
            "Office settings".into(),
            false,
            palette,
            link(OfficeAction::Navigate(53)),
        ))
        .child(chip_button(
            "office-open-team-tree".into(),
            "Team tree".into(),
            false,
            palette,
            link(OfficeAction::OpenTeamTree),
        ))
        .when_some(
            snapshot.next_team.clone().zip(snapshot.active_revision),
            |row, ((master_id, cursor), revision)| {
                let send = on_intent.clone();
                row.child(chip_button(
                    "office-load-team".into(),
                    "Load more subagents".into(),
                    false,
                    palette,
                    Rc::new(move || {
                        send(Intent::MoreTeam {
                            revision,
                            master_id: master_id.clone(),
                            cursor: cursor.clone(),
                        })
                    }),
                ))
            },
        )
        .when(store.map_open, |row| {
            row.child(chip_button(
                "office-open-projects".into(),
                "Projects".into(),
                false,
                palette,
                link(OfficeAction::Navigate(7)),
            ))
            .child(chip_button(
                "office-open-settings".into(),
                "All settings".into(),
                false,
                palette,
                link(OfficeAction::Navigate(49)),
            ))
        })
        .when(!store.map_open, |row| {
            row.child(
                chip_button(
                    "office-more".into(),
                    "More".into(),
                    store.more_open,
                    palette,
                    link(OfficeAction::ToggleMore),
                )
                .ml_auto(),
            )
        })
        .when(store.map_open || store.more_open, |row| {
            row.child(
                chip_button(
                    "office-map".into(),
                    if store.map_open {
                        "Office floor".into()
                    } else {
                        "Map & rooms".into()
                    },
                    store.map_open,
                    palette,
                    link(OfficeAction::ToggleMap),
                )
                .when(store.map_open, |chip| chip.ml_auto()),
            )
        });

    let stage = div()
        .flex()
        .w_full()
        .min_w_0()
        .gap(px(14.))
        .when(!side_panel, |stage| stage.flex_col())
        .when(side_panel, |stage| stage.items_start())
        .child(
            div()
                .min_w_0()
                .when(side_panel, |wrap| wrap.flex_1())
                .when(!side_panel, |wrap| wrap.w_full())
                .child(desks),
        )
        .children(inspector);
    let inner = div()
        .relative()
        .w_full()
        .max_w(px(945.))
        .mx_auto()
        .flex_none()
        .flex()
        .flex_col()
        .min_w_0()
        .when(narrow, |body| {
            body.child(
                chip_button(
                    "office-pages".into(),
                    "All pages".into(),
                    false,
                    palette,
                    link(OfficeAction::Pages),
                )
                .mb(px(18.))
                .min_h(px(32.))
                .justify_start()
                .self_start()
                .h(px(32.))
                .py_0()
                .px_0()
                .bg(gpui::transparent_black())
                .border_0(),
            )
        })
        .child(heading)
        .child(
            div()
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .gap(px(14.))
                .children(requests)
                .children(rooms)
                .children(project_chips)
                .child(stage)
                .children(status_banner)
                .child(footer_links)
                .children(overflow_note),
        );
    let inner = if animate {
        inner
            .with_animation(
                "office-arrive",
                gpui::Animation::new(Duration::from_millis(260))
                    .with_easing(|time| crate::presentation::ease([0.2, 0.82, 0.26, 1.], time)),
                |inner, delta| {
                    if delta < 1. {
                        motion::count();
                    }
                    inner
                        .top(px(6. * (1. - delta)))
                        .opacity(0.16 + 0.84 * delta)
                },
            )
            .into_any_element()
    } else {
        inner.into_any_element()
    };
    div()
        .id("office-workspace")
        .debug_selector(|| "office-workspace".to_owned())
        .scene_probe("office-workspace")
        .role(Role::Group)
        .aria_label("Office floor")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_y_scroll()
        .track_scroll(&store.body)
        .pt(px(if narrow {
            24.
        } else {
            (width * 0.04).clamp(26., 55.)
        }))
        .px(px(pad_x))
        .pb(px(if narrow { 50. } else { 72. }))
        .child(inner)
        .on_key_down({
            let scroll = store.body.clone();
            move |event, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                let delta = match event.keystroke.key.as_str() {
                    "pageup" => scroll.bounds().size.height,
                    "pagedown" => -scroll.bounds().size.height,
                    _ => return,
                };
                scroll.set_offset(gpui::point(
                    px(0.),
                    (scroll.offset().y + delta).clamp(-scroll.max_offset().y, px(0.)),
                ));
                window.refresh();
                cx.stop_propagation();
            }
        })
        .into_any_element()
}

const SEARCH: &str = "office-page-search";

pub(super) fn begin_rail_on_whole_row(scroll: ScrollHandle, window: &Window, cx: &mut App) {
    window.defer(cx, move |window, _| {
        let edge = scroll.bounds().top() - scroll.offset().y;
        let first = (0..scroll.children_count())
            .filter_map(|index| scroll.bounds_for_item(index).map(|item| (index, item)))
            .find(|(_, item)| item.bottom() > edge);
        if let Some((index, item)) = first
            && item.top() < edge
        {
            scroll.scroll_to_top_of_item(index + 1);
            window.refresh();
        }
    });
}

fn pages(query: &str) -> impl Iterator<Item = &'static screen_index::ScreenEntry> + use<> {
    let query = query.trim().to_lowercase();
    screen_index::GROUPS
        .iter()
        .flat_map(|group| group.items)
        .filter(move |entry| {
            (64..=129).contains(&entry.id)
                && (entry.label.to_lowercase().contains(&query)
                    || entry.group.to_lowercase().contains(&query)
                    || entry.id.to_string().contains(&query))
        })
}

impl Desktop {
    fn office_snapshot(&self) -> OfficeSnapshot {
        project_office_scoped(
            &self.state,
            &screen_index::office_scope(&self.state.settings),
            &self.office_store.preferences,
            self.office_store.selected_project_id.as_deref(),
        )
    }

    pub(super) fn office_action(
        &mut self,
        action: OfficeAction,
        window: &mut Window,
        cx: &mut Context<Root>,
    ) {
        match action {
            OfficeAction::Open {
                scope,
                revision,
                session_id,
                parent,
            } => {
                if self.state.page != ui::Page::Team || !self.office_store.is_rendering() {
                    return;
                }
                let snapshot = self.office_snapshot();
                let actors: Vec<_> = snapshot
                    .actors
                    .iter()
                    .filter(|actor| {
                        self.office_store
                            .selected_room
                            .is_none_or(|room| actor.room == room)
                    })
                    .collect();
                let selected = resolve_active_actor_id(
                    &actors,
                    self.office_store.selected_actor_id.as_deref(),
                );
                let target = actors
                    .iter()
                    .find(|actor| {
                        actor.session_id == session_id && Some(actor.id.as_str()) == selected
                    })
                    .and_then(|actor| task_intent(&snapshot, actor));
                if snapshot.scope != scope
                    || snapshot.active_revision != Some(revision)
                    || target.as_ref().is_none_or(|intent| match intent {
                        Intent::OpenTeamChild { master_id, .. } => {
                            Some(master_id) != parent.as_ref()
                        }
                        Intent::SelectSession { .. } => parent.is_some(),
                        _ => true,
                    })
                {
                    self.notice = Some("The selected task changed. Choose a desk again.".into());
                    return;
                }
                if let Some(intent) = target {
                    self.handle(Action::Intent(intent), window, cx);
                }
            }
            OfficeAction::OpenTeamTree => {
                self.inputs.remove(SEARCH);
                self.open_screen_destination(8, window, cx);
            }
            OfficeAction::Index => {
                self.screen_index_action(screen_index::Action::OpenIndex, window, cx)
            }
            OfficeAction::Requests => {
                if let Some(revision) = self.state.connection.revision()
                    && let Some(request) = crate::view::dockable_requests(&self.state).first()
                {
                    self.open_request(crate::view::RequestKey::new(revision, request), window, cx);
                }
            }
            OfficeAction::Navigate(id) => {
                self.office_store.list_open = false;
                self.inputs.remove(SEARCH);
                if id == 87 {
                    window.focus(self.office_store.focus.as_ref().unwrap_or(&self.focus), cx);
                } else {
                    self.open_screen_destination(id, window, cx);
                }
            }
            OfficeAction::Search => {
                if let Some(entry) = pages(&self.field_text(SEARCH)).next() {
                    self.office_action(OfficeAction::Navigate(entry.id), window, cx);
                }
            }
            OfficeAction::Pages => {
                self.office_store.list_open = window.viewport_size().width <= px(760.);
                if let Some(field) = self.inputs.get(SEARCH) {
                    window.focus(&field.focus_handle(cx), cx);
                }
            }
            OfficeAction::Close => {
                if self.office_store.list_open
                    || !self.field_text(SEARCH).is_empty()
                    || self
                        .inputs
                        .get(SEARCH)
                        .is_some_and(|input| input.focus_handle(cx).is_focused(window))
                {
                    self.office_store.list_open = false;
                    self.inputs.remove(SEARCH);
                    window.focus(self.office_store.focus.as_ref().unwrap_or(&self.focus), cx);
                } else if self.office_store.map_open {
                    apply_action(&mut self.office_store, OfficeAction::ToggleMap);
                } else {
                    self.handle(Action::Intent(Intent::Show(ui::Page::Chat)), window, cx);
                }
            }
            other => apply_action(&mut self.office_store, other),
        }
    }

    pub(super) fn office_body(
        &mut self,
        palette: ShellPalette,
        submit: Rc<dyn Fn(Intent)>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let width = f32::from(window.viewport_size().width);
        let narrow = width <= 760.;
        let snapshot = self.office_snapshot();
        self.office_store.sync_scope(&snapshot.scope);
        if self.office_store.preferences.follow_selected
            && self.office_store.selected_room.is_some()
            && let Some(actor) = snapshot
                .actors
                .iter()
                .find(|actor| Some(&actor.id) == self.office_store.selected_actor_id.as_ref())
        {
            self.office_store.selected_room = Some(actor.room);
        }
        let on_action = self.office_handler();
        let send = on_action.clone();
        let scope = snapshot.scope.clone();
        let on_intent = Rc::new(move |intent: Intent| match intent {
            Intent::OpenTeamChild {
                revision,
                master_id,
                child_id,
            } => send(OfficeAction::Open {
                scope: scope.clone(),
                revision,
                session_id: child_id,
                parent: Some(master_id),
            }),
            Intent::SelectSession {
                revision,
                session_id,
            } => send(OfficeAction::Open {
                scope: scope.clone(),
                revision,
                session_id,
                parent: None,
            }),
            other => submit(other),
        });
        let focus = window
            .use_keyed_state("office-body-focus", cx, |window, cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                focus
            })
            .read(cx)
            .clone();
        self.office_store.focus = Some(focus.clone());
        let rail = (!narrow || self.office_store.list_open)
            .then(|| self.office_rail(width, palette, window, cx));
        let body = (!narrow || !self.office_store.list_open).then(|| {
            render(
                &snapshot,
                &self.office_store,
                palette,
                on_action.clone(),
                on_intent,
                window,
                cx,
            )
        });
        div()
            .id("office-layout")
            .track_focus(&focus)
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .bg(rgb(palette.canvas))
            .children(rail)
            .children(body)
            .on_key_down(move |event, _, cx| {
                if event.keystroke.modifiers.modified() || event.is_held {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "/" => on_action(OfficeAction::Pages),
                    "escape" => on_action(OfficeAction::Close),
                    _ => return,
                }
                cx.stop_propagation();
            })
            .into_any_element()
    }

    fn office_rail(
        &mut self,
        width: f32,
        palette: ShellPalette,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let sender = self.sender.clone();
        if !self.inputs.contains_key(SEARCH) {
            use crate::gpui_input::{Input, InputCommand, InputEvent};
            let input = Input::attach(
                window,
                cx,
                "Find a page",
                false,
                Rc::new(move |event| {
                    let action = match event {
                        InputEvent::Changed(_) => Action::Changed(SEARCH.into()),
                        InputEvent::Command {
                            command: InputCommand::Enter,
                            ..
                        } => Action::Office(OfficeAction::Search),
                        InputEvent::Command {
                            command: InputCommand::Escape,
                            ..
                        } => Action::Office(OfficeAction::Close),
                        InputEvent::Command {
                            command: InputCommand::Tab,
                            ..
                        } => Action::Traverse(false),
                        InputEvent::Command {
                            command: InputCommand::Backtab,
                            ..
                        } => Action::Traverse(true),
                        _ => return false,
                    };
                    sender.try_send(action).is_ok()
                }),
            );
            match input {
                Ok(input) => {
                    if self.office_store.list_open {
                        window.focus(&input.focus_handle(cx), cx);
                    }
                    input.on_glass("Find a page");
                    self.inputs
                        .insert(SEARCH.into(), input.with_placeholder("Find a page"));
                }
                Err(error) => {
                    return div()
                        .id("office-search-error")
                        .role(Role::Alert)
                        .child(error)
                        .into_any_element();
                }
            }
        }
        let search = self.field(SEARCH, "Find a page", "", None, window, cx);
        let query = self.field_text(SEARCH);
        if query.is_empty() {
            let height = f32::from(window.viewport_size().height);
            let rail = self.office_store.rail.clone();
            let _ = window.use_keyed_state(
                ("office-rail-center", height as usize),
                cx,
                |window, cx| {
                    let chrome = if width <= 700. { 54. } else { 65. };
                    let review = if self.screen_index.review_at.is_some() {
                        46.
                    } else {
                        0.
                    };
                    let viewport = (height - chrome - review - 24. - 41. - 12. - 53. - 32.).max(0.);
                    let mut center = 19.5;
                    let mut group = None;
                    for item in pages("") {
                        if group != Some(item.group) {
                            center += 44.;
                            group = Some(item.group);
                        }
                        if item.id == 87 {
                            break;
                        }
                        center += 41.;
                    }
                    rail.set_offset(gpui::point(px(0.), px((viewport * 0.5 - center).min(0.))));
                    begin_rail_on_whole_row(rail.clone(), window, cx);
                },
            );
        }
        if !query.is_empty() {
            let _ = window.use_keyed_state(
                SharedString::from(format!("office-filter-{query}")),
                cx,
                |_, _| self.office_store.rail.scroll_to_top_of_item(0),
            );
        }
        let mut nav = div()
            .id("office-navigation")
            .role(Role::Group)
            .aria_label("Workspace pages")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.office_store.rail);
        let mut group = None;
        for item in pages(&query) {
            if group != Some(item.group) {
                group = Some(item.group);
                nav = nav.child(
                    div()
                        .flex_none()
                        .mt(px(18.))
                        .mb(px(10.))
                        .px(px(12.))
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_color(rgb(palette.secondary_ink))
                        .child(item.group.to_uppercase()),
                );
            }
            let selected = item.id == 87;
            let color = if selected {
                palette.current_ink
            } else {
                palette.secondary_ink
            };
            let icon = screen_index::entry_icon(item);
            let send = self.office_handler();
            nav = nav.child(
                action_button_with_body(
                    format!("office-page-{}", item.id),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(icons::icon(icon, 17., color))
                        .child(item.label),
                    item.label.into(),
                    None,
                    Rc::new(move || send(OfficeAction::Navigate(item.id))),
                )
                .aria_selected(selected)
                .flex_none()
                .flex()
                .items_center()
                .h(px(39.))
                .mb(px(2.))
                .px(px(12.))
                .rounded(px(11.))
                .text_size(px(14.5))
                .text_color(rgb(color))
                .when(selected, |button| {
                    button
                        .bg(rgb(palette.current))
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .hover(move |style| style.bg(rgb(palette.hover))),
            );
        }
        if group.is_none() {
            nav = nav.child("No matching pages.");
        }
        let index = self.office_handler();
        div()
            .id("office-rail")
            .flex()
            .flex_col()
            .flex_none()
            .min_h_0()
            .w(px(if width <= 760. {
                width
            } else {
                rail_width(width)
            }))
            .bg(rgb(palette.chrome))
            .border_r_1()
            .border_color(rgb(palette.divider))
            .pt(px(24.))
            .px(px(if width <= 1000. { 10. } else { 15. }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .mb(px(12.))
                    .h(px(41.))
                    .gap(px(9.))
                    .items_center()
                    .mx(px(4.))
                    .px(px(12.))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(rgb(palette.divider))
                    .bg(rgb(palette.canvas))
                    .child(icons::icon(icons::Icon::Search, 17., palette.secondary_ink))
                    .child(div().flex_1().min_w_0().child(search))
                    .child("/"),
            )
            .child(nav)
            .child(
                action_button_with_body(
                    "office-index".into(),
                    div()
                        .flex()
                        .w_full()
                        .items_center()
                        .gap(px(12.))
                        .child(icons::icon(icons::Icon::Grid, 17., palette.secondary_ink))
                        .child(div().flex_1().child("Screen index"))
                        .child(settings_pages::chevron_right(16., palette.secondary_ink)),
                    "Screen index".into(),
                    None,
                    Rc::new(move || index(OfficeAction::Index)),
                )
                .flex_none()
                .h(px(53.))
                .flex()
                .items_center()
                .px(px(12.))
                .border_t_1()
                .border_color(rgb(palette.divider))
                .text_size(px(14.))
                .hover(move |style| style.bg(rgb(palette.hover))),
            )
            .into_any_element()
    }

    pub(super) fn pages_bar(
        &self,
        width: f32,
        palette: ShellPalette,
        title: &'static str,
        close: Action,
    ) -> AnyElement {
        let button = |id: &'static str, label: &'static str, icon, action: Action| {
            let tx = self.sender.clone();
            action_button_with_body(
                id.into(),
                icons::icon(icon, 18., palette.secondary_ink),
                label.into(),
                None,
                Rc::new(move || {
                    let _ = tx.try_send(action.clone());
                }),
            )
            .size(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .p_0()
            .tooltip(icons::hint(label, palette))
            .hover(move |style| style.bg(rgb(palette.hover)))
        };
        let tx = self.sender.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(if width <= 700. { 54. } else { 65. }))
            .px(px(if width <= 700. { 10. } else { 26. }))
            .gap(px(7.))
            .bg(rgb(palette.chrome))
            .border_b_1()
            .border_color(rgb(palette.divider))
            .child(
                action_button_with_body(
                    "pages-menu".into(),
                    shell::wordmark(palette),
                    "YCoding menu".into(),
                    None,
                    Rc::new(move || {
                        let _ = tx.try_send(Action::ToggleSwitcher);
                    }),
                )
                .p_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(if width <= 700. { 12. } else { 16. }))
                    .text_color(rgb(palette.secondary_ink))
                    .when(width > 500., |place| place.child(format!(" /    {title}"))),
            )
            .child(button(
                "pages-open-index",
                "Open screen index",
                icons::Icon::Grid,
                Action::ScreenIndex(screen_index::Action::OpenIndex),
            ))
            .child(button(
                "pages-settings",
                "Settings",
                icons::Icon::Sliders,
                Action::SettingsPage(49),
            ))
            .child(
                button("pages-close", "Close page", icons::Icon::Close, close)
                    .border_1()
                    .border_color(rgb(palette.divider)),
            )
            .into_any_element()
    }
}

fn rail_width(width: f32) -> f32 {
    if width <= 760. {
        0.
    } else {
        (width * 0.22).clamp(240., 304.)
    }
}

fn task_intent(snapshot: &OfficeSnapshot, actor: &OfficeActor) -> Option<Intent> {
    let revision = snapshot.active_revision?;
    if snapshot.active_project_id.is_some() && !snapshot.current_projects {
        return None;
    }
    match actor.kind {
        OfficeActorKind::Task if snapshot.current_team => Some(Intent::OpenTeamChild {
            revision,
            master_id: actor.parent_session_id.clone()?,
            child_id: actor.session_id.clone(),
        }),
        OfficeActorKind::Session if actor.selected || snapshot.current_projects => {
            Some(Intent::SelectSession {
                revision,
                session_id: actor.session_id.clone(),
            })
        }
        _ => None,
    }
}

fn chip_button(
    id: String,
    label: String,
    active: bool,
    palette: ShellPalette,
    on_click: Rc<dyn Fn()>,
) -> Stateful<Div> {
    action_button_with_body(id, label.clone(), label, active.then_some(true), on_click)
        .min_h(px(39.))
        .max_w_full()
        .px(px(14.))
        .py(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(11.))
        .border_1()
        .border_color(rgb(if active {
            palette.accent_graphic
        } else {
            palette.divider
        }))
        .bg(rgb(if active {
            palette.current
        } else {
            palette.recess
        }))
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(if active {
            palette.current_ink
        } else {
            palette.ink
        }))
        .hover(move |style| shell::raise(style, palette))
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
    fn a_desk_is_named_by_its_agent_and_by_role_only_without_a_name() {
        let mut actor = OfficeActor {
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
            selected: false,
        };
        assert_eq!(desk_name(&actor), "Release Lead");
        actor.name.clear();
        assert_eq!(desk_name(&actor), "Agent");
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
                    outcome: None,
                    revision: 1,
                    active: true,
                    master: participant("ses_a_master", "Alpha Lead", "running"),
                    members: vec![participant("ses_a_worker", "Alpha Worker", "waiting")],
                },
                ui::ProjectGroup {
                    id: "cgrp_b".into(),
                    name: "Beta".into(),
                    outcome: None,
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
            removed: false,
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

    fn ready_state_with_actor(session_id: &str, running: bool, waiting: bool) -> ui::State {
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 7,
            version: "0.4.0".into(),
            pid: 100,
        };
        state.chat.selected_session = Some(session_id.into());
        state.chat.session = Some(ui::SessionRow {
            id: session_id.into(),
            title: "Build runner".into(),
            directory: None,
            parent_id: None,
            origin: None,
            activity: 1,
            archived: false,
            removed: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running,
            waiting,
        });
        state
    }

    struct Floor {
        state: ui::State,
        store: Rc<std::cell::RefCell<OfficeStore>>,
        intents: Rc<std::cell::RefCell<Vec<Intent>>>,
    }

    impl Render for Floor {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let store = self.store.borrow();
            let snapshot = project_office_scoped(
                &self.state,
                "dev_1",
                &store.preferences,
                store.selected_project_id.as_deref(),
            );
            let actions = self.store.clone();
            let intents = self.intents.clone();
            render(
                &snapshot,
                &store,
                crate::presentation::shell_palette("dark", true),
                Rc::new(move |action| apply_action(&mut actions.borrow_mut(), action)),
                Rc::new(move |intent| intents.borrow_mut().push(intent)),
                window,
                cx,
            )
        }
    }

    fn floor() -> Floor {
        let mut state = ready_state_with_actor("ses_lead", true, false);
        state.page = ui::Page::Team;
        state.team = Read::Ready(ui::AtRevision {
            revision: 7,
            value: ui::Team {
                session_id: "ses_lead".into(),
                children: ["ses_one", "ses_two"]
                    .into_iter()
                    .map(|id| ui::TeamChild {
                        session_id: id.into(),
                        agent: Some("reviewer".into()),
                        title: "Shared title".into(),
                        status: "waiting".into(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
        });
        Floor {
            state,
            store: Rc::new(std::cell::RefCell::new(OfficeStore {
                visible: true,
                ..OfficeStore::load(temp_path("desk"))
            })),
            intents: Default::default(),
        }
    }

    #[gpui::test]
    fn leaving_office_unmounts_the_floor_and_stops_hidden_animation_until_reopened(
        cx: &mut gpui::TestAppContext,
    ) {
        let scene = floor();
        let store = scene.store.clone();
        let prior = (
            crate::gpui_view::frame_palette(),
            crate::gpui_view::frame_motion(),
        );
        let palette = crate::presentation::shell_palette("dark", true);
        crate::gpui_view::begin_frame(palette, true);
        motion::begin_frame();
        let (view, cx) = cx.add_window_view(move |_, _| scene);
        cx.simulate_resize(gpui::size(px(1363.), px(1180.)));
        cx.run_until_parked();
        assert!(motion::running() > 0);
        let desk = cx.debug_bounds("office-desk-ses_one").unwrap();
        cx.simulate_click(desk.center(), Default::default());
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("office-open-ses_one").is_some());
        let tree = cx.debug_bounds("office-open-team-tree").unwrap();
        cx.simulate_click(tree.center(), Default::default());
        assert!(!store.borrow().is_rendering());
        for _ in 0..2 {
            motion::begin_frame();
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert!(cx.debug_bounds("office-floor-grid").is_none());
            assert!(cx.debug_bounds("office-desk-ses_one").is_none());
            assert!(cx.debug_bounds("office-actor-inspector").is_none());
            assert_eq!((motion::running(), motion::pulsing()), (0, 0));
        }
        crate::gpui_view::begin_frame(palette, false);
        store.borrow_mut().set_visible(true);
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("office-floor-grid").is_some());
        assert!(cx.debug_bounds("office-open-ses_one").is_some());
        crate::gpui_view::begin_frame(prior.0, prior.1);
    }

    #[gpui::test]
    fn office_v3_three_desks_keep_the_measured_stack_and_map_at_wide_width(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_, cx) = cx.add_window_view(|_, _| floor());
        for (width, height) in [(1363., 936.), (950., 816.), (760., 816.)] {
            cx.simulate_resize(gpui::size(px(width), px(height)));
            cx.run_until_parked();
            let grid = cx.debug_bounds("office-floor-grid").unwrap();
            let task = cx.debug_bounds("office-actor-inspector").unwrap();
            let desk = cx.debug_bounds("office-desk-ses_two").unwrap();
            assert!((grid.size.height - px(306.)).abs() <= px(1.), "{grid:?}");
            assert!((desk.size.height - px(166.)).abs() <= px(1.));
            assert!((task.top() - grid.bottom() - px(14.)).abs() <= px(1.));
            assert_eq!(task.size.width, grid.size.width);
            assert!(cx.debug_bounds("office-more").unwrap().bottom() <= px(height));
        }
    }

    #[gpui::test]
    fn office_v3_pointer_and_keyboard_select_exact_task_and_route_once(
        cx: &mut gpui::TestAppContext,
    ) {
        let scene = floor();
        let intents = scene.intents.clone();
        let (view, cx) = cx.add_window_view(move |_, _| scene);
        cx.simulate_resize(gpui::size(px(1363.), px(936.)));
        cx.run_until_parked();
        let desk = cx.debug_bounds("office-desk-ses_one").unwrap();
        cx.simulate_click(desk.center(), Default::default());
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(cx.debug_bounds("office-open-ses_one").is_some());
        cx.simulate_keystrokes("right enter");
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert!(intents.borrow().is_empty());
        let task = cx.debug_bounds("office-open-ses_two").unwrap();
        cx.simulate_click(task.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(
            *intents.borrow(),
            [Intent::OpenTeamChild {
                revision: 7,
                master_id: "ses_lead".into(),
                child_id: "ses_two".into()
            }]
        );
    }

    #[gpui::test]
    fn office_v3_project_member_is_not_a_team_child(cx: &mut gpui::TestAppContext) {
        let mut scene = floor();
        scene.state.projects = Read::Ready(ui::AtRevision {
            revision: 7,
            value: vec![ui::ProjectGroup {
                id: "cgrp_a".into(),
                name: "Ops".into(),
                outcome: None,
                revision: 2,
                active: true,
                master: participant("ses_other", "Lead", "running"),
                members: vec![participant("ses_member", "Worker", "waiting")],
            }],
        });
        scene
            .store
            .borrow_mut()
            .select_project(Some("cgrp_a".into()));
        scene
            .store
            .borrow_mut()
            .select_actor(Some(actor_id("dev_1", "ses_member")));
        let intents = scene.intents.clone();
        let (_, cx) = cx.add_window_view(move |_, _| scene);
        cx.simulate_resize(gpui::size(px(1363.), px(936.)));
        cx.run_until_parked();
        let task = cx.debug_bounds("office-open-ses_member").unwrap();
        cx.simulate_click(task.center(), Default::default());
        cx.run_until_parked();
        assert_eq!(
            *intents.borrow(),
            [Intent::SelectSession {
                revision: 7,
                session_id: "ses_member".into()
            }]
        );
    }

    #[gpui::test]
    fn office_v3_reconnecting_roster_never_retargets_removed_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut scene = floor();
        scene
            .store
            .borrow_mut()
            .select_actor(Some(actor_id("dev_1", "ses_one")));
        scene.state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 8,
            version: "0.4.0".into(),
            pid: 100,
        };
        let intents = scene.intents.clone();
        let (view, cx) = cx.add_window_view(move |_, _| scene);
        cx.simulate_resize(gpui::size(px(1363.), px(936.)));
        cx.run_until_parked();
        let task = cx.debug_bounds("office-actor-inspector").unwrap();
        cx.simulate_click(task.center(), Default::default());
        assert!(intents.borrow().is_empty());
        assert!(cx.debug_bounds("office-open-ses_one").is_none());
        view.update(cx, |view, cx| {
            let Read::Ready(team) = &mut view.state.team else {
                unreachable!()
            };
            team.revision = 8;
            team.value.children.remove(0);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("office-actor-inspector").is_none());
        assert!(cx.debug_bounds("office-status-banner").is_some());
        assert!(intents.borrow().is_empty());
    }

    #[gpui::test]
    fn office_v3_map_filters_by_room_and_returns_to_selected_desk(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| floor());
        cx.simulate_resize(gpui::size(px(1363.), px(936.)));
        cx.run_until_parked();
        for id in [
            "office-more",
            "office-map",
            "office-room-hall",
            "office-desk-ses_two",
            "office-map",
        ] {
            let control = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            cx.simulate_click(control.center(), Default::default());
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            if id == "office-room-hall" {
                assert!(cx.debug_bounds("office-desk-ses_lead").is_none());
            }
        }
        assert!(cx.debug_bounds("office-desk-ses_lead").is_some());
        assert!(cx.debug_bounds("office-open-ses_two").is_some());
        assert!(cx.debug_bounds("office-room-hall").is_none());
    }
    #[gpui::test]
    fn office_floor_renders_v3_scenic_backdrop_and_team_tree_link(cx: &mut gpui::TestAppContext) {
        let path = temp_path("v3-floor");
        let store = OfficeStore {
            visible: true,
            ..OfficeStore::load(path.clone())
        };
        let state = ready_state_with_actor("ses_lead", true, false);
        let snapshot = project_office(&state, "dev_1", &store.preferences);
        struct View {
            store: OfficeStore,
            snapshot: OfficeSnapshot,
        }
        impl Render for View {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                render(
                    &self.snapshot,
                    &self.store,
                    crate::presentation::shell_palette("dark", true),
                    Rc::new(|_| {}),
                    Rc::new(|_| {}),
                    window,
                    cx,
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View { store, snapshot });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("office-mountain-backdrop").is_some(),
            "Office floor must render v3 mountain backdrop"
        );
        assert!(
            cx.debug_bounds("office-open-team-tree").is_some(),
            "Office floor must expose Team tree link"
        );
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn office_room_filter_hides_off_room_actor_inspector_and_offers_recovery(
        cx: &mut gpui::TestAppContext,
    ) {
        let path = temp_path("room-empty");
        let mut store = OfficeStore::load(path.clone());
        store.set_visible(true);
        store.select_room(Some(OfficeRoom::Lounge));
        let state = ready_state_with_actor("ses_busy", true, false);
        let snapshot = project_office(&state, "dev_1", &store.preferences);
        struct View {
            store: OfficeStore,
            snapshot: OfficeSnapshot,
        }
        impl Render for View {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                render(
                    &self.snapshot,
                    &self.store,
                    crate::presentation::shell_palette("dark", true),
                    Rc::new(|_| {}),
                    Rc::new(|_| {}),
                    window,
                    cx,
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View { store, snapshot });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("office-show-all-rooms").is_some(),
            "empty filtered room must offer Show all rooms recovery"
        );
        assert!(
            cx.debug_bounds("office-actor-inspector").is_none(),
            "inspector must not show an actor hidden by the active room filter"
        );
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn office_shows_status_banner_when_offline_or_team_failed(cx: &mut gpui::TestAppContext) {
        let path = temp_path("offline-banner");
        let store = OfficeStore {
            visible: true,
            ..OfficeStore::load(path.clone())
        };
        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Failed("runtime lost".into());
        let snapshot = project_office(&state, "dev_1", &store.preferences);
        struct View {
            store: OfficeStore,
            snapshot: OfficeSnapshot,
        }
        impl Render for View {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                render(
                    &self.snapshot,
                    &self.store,
                    crate::presentation::shell_palette("dark", true),
                    Rc::new(|_| {}),
                    Rc::new(|_| {}),
                    window,
                    cx,
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View { store, snapshot });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("office-status-banner").is_some(),
            "Office must render a status banner when offline or team read failed"
        );
        let _ = std::fs::remove_file(path);
    }

    #[gpui::test]
    fn office_narrow_viewport_stacks_inspector_below_floor(cx: &mut gpui::TestAppContext) {
        let path = temp_path("narrow-stack");
        let store = OfficeStore {
            visible: true,
            ..OfficeStore::load(path.clone())
        };
        let state = ready_state_with_actor("ses_narrow", true, false);
        let snapshot = project_office(&state, "dev_1", &store.preferences);
        struct View {
            store: OfficeStore,
            snapshot: OfficeSnapshot,
        }
        impl Render for View {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                render(
                    &self.snapshot,
                    &self.store,
                    crate::presentation::shell_palette("dark", true),
                    Rc::new(|_| {}),
                    Rc::new(|_| {}),
                    window,
                    cx,
                )
            }
        }
        let (_, cx) = cx.add_window_view(move |_, _| View { store, snapshot });
        cx.simulate_resize(gpui::size(px(540.), px(800.)));
        cx.run_until_parked();
        let floor = cx
            .debug_bounds("office-floor-grid")
            .expect("office floor must render");
        let inspector = cx
            .debug_bounds("office-actor-inspector")
            .expect("selected actor inspector must render");
        assert!(
            inspector.top() >= floor.bottom(),
            "narrow viewport must stack inspector ({:?}) below floor ({:?})",
            inspector,
            floor
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn open_team_tree_suspends_office_rendering_and_missing_project_flags_snapshot() {
        let path = temp_path("team-tree-action");
        let mut store = OfficeStore::load(path.clone());
        store.set_visible(true);
        apply_action(&mut store, OfficeAction::OpenTeamTree);
        assert!(!store.is_rendering());

        let mut state = ui::State::default();
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 3,
            version: "0.4.0".into(),
            pid: 42,
        };
        let snapshot =
            project_office_scoped(&state, "dev_1", &store.preferences, Some("cgrp_missing"));
        assert!(snapshot.project_filter_missing);
        assert!(snapshot.actors.is_empty());
        assert_eq!(
            status_banner_text(&snapshot).map(|(_, alert)| alert),
            Some(true)
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn active_actor_resolution_tracks_visible_room_only() {
        let state = ready_state_with_actor("ses_busy", true, false);
        let snapshot = project_office(&state, "dev_1", &OfficePreferences::default());
        let busy_id = snapshot.actors[0].id.as_str();
        let visible_all: Vec<&OfficeActor> = snapshot.actors.iter().collect();
        let visible_empty: Vec<&OfficeActor> = Vec::new();
        assert_eq!(
            resolve_active_actor_id(&visible_all, Some(busy_id)),
            Some(busy_id)
        );
        assert_eq!(resolve_active_actor_id(&visible_empty, Some(busy_id)), None);
    }

    #[test]
    fn office_mountain_svg_is_valid_svg() {
        let text = std::str::from_utf8(OFFICE_MOUNTAIN_SVG).expect("valid utf-8 svg");
        assert!(text.starts_with("<svg "));
        assert!(text.ends_with("</svg>"));
        assert!(text.contains("viewBox=\"0 0 300 100\""));
    }
}
