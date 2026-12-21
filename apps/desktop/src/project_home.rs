pub mod controls;

use ycoding_client::project::{Brief, Entry};

use crate::{
    ui::{Page, ProjectGroup, State},
    view::{displayable_at, visible},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamJump {
    pub generation: u64,
    pub group_id: String,
    pub root_session_id: String,
    pub nonce: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Home {
    pub selected: Option<String>,
    pub conversation: Option<String>,
    pub catalog_error: Option<String>,
    pub projection: Option<Projection>,
    pub controls: controls::ProjectControls,
    pub overview: bool,
    pub overview_epoch: u64,
    pub team_jump: Option<TeamJump>,
    team_jump_nonce: u64,
    epoch: u64,
    source: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub generation: u64,
    pub revision: u64,
    pub group_id: String,
    pub master_session_id: String,
    pub group_revision: u64,
    pub active: bool,
    epoch: u64,
    source: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Projection {
    pub target: Target,
    pub refreshing: bool,
    pub brief: Observation<Brief>,
    pub inbox: Observation<Vec<Entry>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation<T> {
    pub value: Option<T>,
    pub error: Option<String>,
}

impl<T> Default for Observation<T> {
    fn default() -> Self {
        Self {
            value: None,
            error: None,
        }
    }
}

impl<T> Observation<T> {
    pub(crate) fn settle(&mut self, result: Result<T, String>) {
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}

impl Target {
    pub fn for_group(state: &State, group: &ProjectGroup, revision: u64) -> Self {
        Self {
            generation: state.connection.generation,
            revision,
            group_id: group.id.clone(),
            master_session_id: group.master.session_id.clone(),
            group_revision: group.revision,
            active: group.active,
            epoch: state.project_home.epoch,
            source: state.project_home.source,
        }
    }

    fn same_group(&self, group: &ProjectGroup) -> bool {
        self.group_id == group.id
            && self.master_session_id == group.master.session_id
            && self.group_revision == group.revision
            && self.active == group.active
    }

    pub(crate) fn current(state: &State) -> Option<Self> {
        let revision = state.connection.revision()?;
        if state.page != Page::Projects || state.project_home.catalog_error.is_some() {
            return None;
        }
        let groups = visible(&state.projects, Some(revision))?;
        let group = selected_group(state, groups)?;
        Some(Self::for_group(state, group, revision))
    }

    pub(crate) fn matches(&self, state: &State) -> bool {
        Self::current(state).as_ref() == Some(self)
    }
}

pub(crate) fn selected_group<'a>(
    state: &State,
    groups: &'a [ProjectGroup],
) -> Option<&'a ProjectGroup> {
    state
        .project_home
        .selected
        .as_deref()
        .and_then(|id| groups.iter().find(|group| group.id == id))
        .or_else(|| {
            let session = state.chat.selected_session.as_deref()?;
            groups.iter().find(|group| {
                group.master.session_id == session
                    || group
                        .members
                        .iter()
                        .any(|member| member.session_id == session)
            })
        })
        .or_else(|| groups.first())
}

impl Home {
    pub(crate) fn clear_source(&mut self) {
        *self = Self {
            epoch: self.epoch.wrapping_add(1),
            source: self.source.wrapping_add(1),
            ..Self::default()
        };
    }

    pub(crate) fn request_epoch(&self) -> u64 {
        self.epoch
    }

    pub(crate) fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if let Some(projection) = &mut self.projection {
            projection.refreshing = true;
        }
    }

    pub(crate) fn show_overview(&mut self) {
        self.overview = true;
        self.overview_epoch = self.overview_epoch.wrapping_add(1);
    }

    pub(crate) fn show_detail(&mut self) {
        self.overview = false;
        self.overview_epoch = self.overview_epoch.wrapping_add(1);
    }

    pub(crate) fn record_team_jump(
        &mut self,
        generation: u64,
        group_id: String,
        root_session_id: String,
    ) {
        self.team_jump_nonce = self.team_jump_nonce.wrapping_add(1);
        self.team_jump = Some(TeamJump {
            generation,
            group_id,
            root_session_id,
            nonce: self.team_jump_nonce,
        });
    }

    pub(crate) fn select(state: &mut State, group_id: String) -> bool {
        if !displayable_at(&state.projects, &state.connection)
            .is_some_and(|(groups, _)| groups.iter().any(|group| group.id == group_id))
        {
            return false;
        }
        let different = state.project_home.selected.as_ref() != Some(&group_id);
        if state.page == Page::Projects && !different && !state.project_home.overview {
            return false;
        }
        state.page = Page::Projects;
        state.project_panel = false;
        state.project_board = None;
        state.project_home.selected = Some(group_id);
        state.project_home.show_detail();
        state.project_home.invalidate();
        if different {
            state.project_home.projection = None;
        }
        true
    }

    pub(crate) fn display(&self, group: &ProjectGroup) -> Option<&Projection> {
        self.projection.as_ref().filter(|projection| {
            projection.target.source == self.source && projection.target.same_group(group)
        })
    }

    pub(crate) fn begin(&mut self, target: Target, group: &ProjectGroup) {
        let (brief, inbox) = self
            .projection
            .take()
            .filter(|prior| prior.target.source == target.source && prior.target.same_group(group))
            .map(|prior| (prior.brief, prior.inbox))
            .unwrap_or_default();
        self.projection = Some(Projection {
            target,
            refreshing: true,
            brief,
            inbox,
        });
    }
}

pub(crate) fn invalidated(state: &State, value: Option<&serde_json::Value>) -> bool {
    let Some(value) = value else {
        return true;
    };
    let event = value.get("event").unwrap_or(value);
    if crate::live_overlay::is_fragment(value) {
        return false;
    }
    if let Some(kind) = event.get("kind").and_then(serde_json::Value::as_str)
        && kind.starts_with("INDEX_NOTICE_")
    {
        return match kind {
            "INDEX_NOTICE_COORDINATION"
            | "INDEX_NOTICE_PROJECT_INVALIDATED"
            | "INDEX_NOTICE_ATTENTION"
            | "INDEX_NOTICE_GLOBAL_FORM" => true,
            "INDEX_NOTICE_SESSION_STATE" | "INDEX_NOTICE_SESSION_LIFECYCLE" => {
                visible(&state.projects, state.connection.revision())
                    .and_then(|groups| selected_group(state, groups))
                    .is_some_and(|group| {
                        ["session_id", "root_session_id"]
                            .into_iter()
                            .filter_map(|field| event[field].as_str())
                            .any(|session| {
                                group.master.session_id == session
                                    || group
                                        .members
                                        .iter()
                                        .any(|member| member.session_id == session)
                            })
                    })
            }
            _ => false,
        };
    }
    let kind = event
        .get("type")
        .or_else(|| event.get("typeName"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    kind.is_empty()
        || [
            "coordination.",
            "permission.",
            "guardrail.",
            "question.",
            "form.",
            "session.review.",
            "project.",
            "location.",
        ]
        .into_iter()
        .any(|prefix| kind.starts_with(prefix))
}
