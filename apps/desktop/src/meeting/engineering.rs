use super::{
    Command, Recent, Room, View, WorkspaceError, decode, safe_status, safe_text, validate_session,
};
use crate::workspace::INVALID_DATA;
use serde_json::{Value, json};
use std::sync::Arc;
use ycoding_client::meeting::Review;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Page {
    pub search: String,
    pub meeting: Option<String>,
    pub finding: Option<String>,
    pub cursor: Option<String>,
}

impl std::fmt::Debug for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeetingPage")
            .field("detail", &self.meeting.is_some())
            .field("cited", &self.finding.is_some())
            .finish_non_exhaustive()
    }
}

impl Page {
    pub fn meeting(id: &str) -> Self {
        Self {
            meeting: Some(id.into()),
            ..Default::default()
        }
    }
    pub(super) fn body(&self, query: Value) -> Value {
        let mut body = json!({"query":query,"limit":50});
        for (key, part) in [
            ("meeting_id", self.meeting.as_deref()),
            ("finding_id", self.finding.as_deref()),
            ("cursor", self.cursor.as_deref()),
            ("search", Some(self.search.trim()).filter(|s| !s.is_empty())),
        ] {
            if let Some(part) = part {
                body[key] = json!(part);
            }
        }
        body
    }
    pub(super) fn decode(&self, value: Value) -> Result<Review, WorkspaceError> {
        let mut result: Review = decode(value)?;
        result
            .check(self.meeting.as_deref(), self.finding.as_deref())
            .map_err(WorkspaceError::Read)?;
        if result.cursor.is_some() && result.cursor == self.cursor {
            return Err(INVALID_DATA);
        }
        for card in &mut result.cards {
            let item = &mut card.meeting;
            if item.meeting_id.trim().is_empty() || card.revision.is_empty() {
                return Err(INVALID_DATA);
            }
            item.title = safe_text(&item.title);
            item.status = safe_status(&item.status);
            card.source = safe_status(&card.source);
            card.coverage = safe_status(&card.coverage);
            card.issue = card.issue.as_deref().map(safe_status);
        }
        result.issue = result.issue.as_deref().map(safe_status);
        for item in &result.conclusions {
            if let Some(sid) = &item.work_session {
                validate_session(sid).map_err(|_| INVALID_DATA)?;
            }
        }
        Ok(result)
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Engineering {
    pub enabled: bool,
    pub history: Option<Arc<Review>>,
    pub history_page: Page,
    pub review: Option<Arc<Review>>,
    pub page: Page,
    pub revision: Option<u64>,
    pub issue: Option<String>,
    pub pending: Option<String>,
    pub reload: Option<Page>,
    pub artifact: Option<String>,
    pub preview: Option<ycoding_client::meeting::Preview>,
    pub completed: Option<String>,
}

pub(super) enum Update {
    Page(Page, Arc<Review>),
    Preview(ycoding_client::meeting::Preview),
    Changed {
        action: String,
        meeting: String,
        artifact: Option<String>,
    },
}

impl Update {
    pub(super) fn changed(body: &Value, value: Value) -> Result<Self, WorkspaceError> {
        let uncertain =
            || WorkspaceError::NotConfirmed("Meeting response did not match this change.");
        let action = body["action"].as_str().ok_or_else(uncertain)?;
        let id = value["meeting_id"]
            .as_str()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(uncertain)?;
        let expected = match action {
            "analyze" => "reviewed",
            "import" | "passive-stop" => "imported",
            "passive-start" => "recording",
            "frame" | "clip" => "available",
            "implement" => "pending",
            "cancel" => "interrupted",
            x => x,
        };
        if value["state"] != expected || body["meeting_id"].as_str().is_some_and(|v| v != id) {
            return Err(uncertain());
        }
        if matches!(action, "draft" | "implement") {
            validate_session(value["session_id"].as_str().ok_or_else(uncertain)?)
                .map_err(|_| uncertain())?;
        }
        let artifact = if matches!(action, "frame" | "clip") {
            Some(safe_text(
                value["artifact"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(uncertain)?,
            ))
        } else {
            None
        };
        Ok(Self::Changed {
            action: action.to_owned(),
            meeting: id.to_owned(),
            artifact,
        })
    }
}

impl Engineering {
    pub fn writable(&self, revision: Option<u64>) -> bool {
        self.enabled
            && revision.is_some()
            && revision == self.revision
            && self.pending.is_none()
            && self.reload.is_none()
            && self.issue.is_none()
    }

    pub(super) fn allows(&self, body: &Value, revision: u64, room: Option<&Room>) -> bool {
        let Some(action) = body["action"].as_str() else {
            return false;
        };
        if body.get("request_id").is_some() || body.get("query").is_some() || !self.enabled {
            return false;
        }
        let id = body["meeting_id"].as_str();
        if action == "cancel" && self.pending.as_deref() == Some("analyze") {
            return id.is_some() && id == self.page.meeting.as_deref();
        }
        if !self.writable(Some(revision)) {
            return false;
        }
        if matches!(action, "import" | "passive-start") {
            return id.is_none()
                && room.is_none_or(Room::terminal)
                && body["session_id"]
                    .as_str()
                    .is_some_and(|sid| validate_session(sid).is_ok());
        }
        let Some(page) = self.review.as_deref() else {
            return false;
        };
        let [card] = page.cards.as_slice() else {
            return false;
        };
        if id != Some(card.meeting.meeting_id.as_str()) {
            return false;
        }
        match action {
            "passive-stop" => {
                card.can_stop_passive()
                    && card.meeting.session_id.as_deref() == body["session_id"].as_str()
            }
            "cancel" => matches!(page.state.as_deref(), Some("running" | "pending")),
            "delete" => {
                body["revision"] == card.revision
                    && body["confirmed"] == true
                    && !card.can_stop_passive()
                    && room.is_none_or(|r| r.terminal() || r.meeting_id.as_deref() != id)
            }
            "analyze" => body["revision"] == card.revision && !card.can_stop_passive(),
            "confirm" | "reject-finding" | "draft" | "implement" => {
                page.conclusions.iter().any(|item| {
                    self.page.finding.as_deref() == Some(item.finding.id.as_str())
                        && item.permits(action)
                        && body["revision"] == item.revision
                        && body["finding_id"] == item.finding.id
                        && page.check(id, self.page.finding.as_deref()).is_ok()
                })
            }
            "correct" | "frame" | "clip" => page.moments.iter().any(|moment| {
                moment.finalised
                    && body["segment_id"] == moment.segment.id
                    && match action {
                        "correct" => {
                            body["revision"].as_str() == Some(moment.revision.to_string().as_str())
                        }
                        _ => moment
                            .artifact(
                                &card.meeting.meeting_id,
                                body["session_id"].as_str(),
                                action,
                            )
                            .is_ok_and(|expected| expected == *body),
                    }
            }),
            _ => false,
        }
    }

    pub(super) fn began(&mut self, command: &Command) {
        self.reload = None;
        self.preview = None;
        self.completed = None;
        self.pending = match command {
            Command::Revise(body) => body["action"].as_str().map(str::to_string),
            Command::Rename { .. } => Some("rename".into()),
            _ => None,
        };
    }

    pub(super) fn renamed(&mut self, item: &Recent) {
        for review in [&mut self.history, &mut self.review].into_iter().flatten() {
            if let Some(card) = Arc::make_mut(review)
                .cards
                .iter_mut()
                .find(|card| card.meeting.meeting_id == item.meeting_id)
            {
                card.meeting = item.clone();
            }
        }
        if self.page.meeting.as_deref() == Some(&item.meeting_id) {
            self.revision = None;
            self.reload = Some(self.page.clone());
        }
        self.completed = Some("rename".into());
    }
}

impl View {
    pub(super) fn engineering_update(&mut self, update: Update, revision: u64) {
        let state = &mut self.engineering;
        state.issue = None;
        self.read_issue = None;
        self.notice = None;
        state.artifact = None;
        state.preview = None;
        match update {
            Update::Preview(preview) => {
                state.completed = Some(
                    if preview.mime == "image/png" {
                        "frame"
                    } else {
                        "clip"
                    }
                    .into(),
                );
                state.preview = Some(preview);
            }
            Update::Page(page, result) => {
                state.revision = Some(revision);
                if page.meeting.is_some() {
                    let current = &result.cards[0];
                    self.selected_recent = Some(current.meeting.clone());
                    if self
                        .recent_notes
                        .as_ref()
                        .is_some_and(|notes| notes.meeting_id != current.meeting.meeting_id)
                    {
                        self.recent_notes = None;
                    }
                    if let Some(item) = self
                        .recents
                        .iter_mut()
                        .find(|item| item.meeting_id == current.meeting.meeting_id)
                    {
                        *item = current.meeting.clone();
                    }
                    if let Some(history) = &mut state.history
                        && let Some(card) = Arc::make_mut(history)
                            .cards
                            .iter_mut()
                            .find(|card| card.meeting.meeting_id == current.meeting.meeting_id)
                    {
                        *card = current.clone();
                    }
                    state.page = page;
                    state.review = Some(result);
                } else {
                    self.recents = result
                        .cards
                        .iter()
                        .map(|card| card.meeting.clone())
                        .collect();
                    state.history_page = page;
                    state.history = Some(result);
                    state.review = None;
                    state.page = Page::default();
                }
            }
            Update::Changed {
                action,
                meeting,
                artifact,
            } => {
                if action == "delete" {
                    self.recents.retain(|item| item.meeting_id != meeting);
                    if self
                        .selected_recent
                        .as_ref()
                        .is_some_and(|item| item.meeting_id == meeting)
                    {
                        self.selected_recent = None;
                        self.recent_notes = None;
                    }
                    if self.id() == Some(meeting.as_str()) {
                        self.room = None;
                        self.notes = None;
                    }
                    let state = &mut self.engineering;
                    state.review = None;
                    state.history = None;
                    state.page = Page::default();
                    state.reload = Some(Page {
                        search: state.history_page.search.clone(),
                        ..Default::default()
                    });
                } else if artifact.is_some() {
                    state.artifact = artifact;
                } else {
                    state.reload = Some(
                        if state.page.meeting.as_deref() == Some(&meeting) && action != "analyze" {
                            state.page.clone()
                        } else {
                            Page::meeting(&meeting)
                        },
                    );
                }
                self.engineering.completed = Some(action);
            }
        }
    }
}
