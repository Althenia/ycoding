use super::*;
use crate::meeting::{Engineering, ReviewPage};
use serde_json::json;
use std::cell::Cell;
use ycoding_client::meeting::{Card, Conclusion, Moment, Review, passive, recording};

mod actions;
mod media;
mod surface;

pub(in crate::gpui_host) use actions::Scope;
pub(super) use actions::{can_interrupt, join_issue, speech_issue};
pub(super) use surface::{Home, history};

#[cfg(test)]
mod tests;

const QUESTION: &str = "meeting-engineering-question";
const PATHS: &str = "meeting-engineering-paths";
const CORRECTION: &str = "meeting-engineering-correction";
const TITLE: &str = "meeting-engineering-title";
const RECORDING: &str = "meeting-engineering-recording";
const DEVICE: &str = "meeting-engineering-device";
const PASSIVE_SOURCES: [(&str, &str); 2] = [("remote", "Remote audio"), ("mic", "Microphone")];
const HISTORY: &str = "meeting-recent-search";
const FILTER: &str = "meeting-engineering-filter";
const CHANGED: &str = "The evidence changed. Refresh and select it again.";
const PROJECT: &str = "Open an idle root Session in this project from Workspace.";

#[derive(Clone, PartialEq)]
pub(in crate::gpui_host) enum EngineeringAction {
    Open(String),
    Finding(String),
    Back,
    Next,
    Refresh,
    Search,
    Import,
    Passive,
    Provider(&'static str),
    Track(&'static str),
    Save,
    StopPassive,
    Analyze,
    CancelAnalysis,
    Correct(String),
    Frame(String),
    Clip(String),
    Confirm,
    Reject,
    Draft,
    Implement,
    OpenWork,
    OpenAnalysis,
    Play,
    DismissPreview,
    Rename,
    Delete,
}

use EngineeringAction as Event;

#[derive(Clone, PartialEq)]
enum Edit {
    Import,
    Passive,
    Rename(String, String),
    Delete(String, String),
    Correct(String, String, u64),
}

struct Form {
    edit: Edit,
    provider: Option<&'static str>,
    track: Option<&'static str>,
    opener: Option<FocusHandle>,
    scroll: ScrollHandle,
    cancel: Option<FocusHandle>,
    focus: bool,
    owner: Option<String>,
}

impl Form {
    fn new(edit: Edit) -> Self {
        Self {
            edit,
            provider: None,
            track: None,
            opener: None,
            scroll: ScrollHandle::new(),
            cancel: None,
            focus: true,
            owner: None,
        }
    }

    fn field(&self) -> Option<&'static str> {
        match self.edit {
            Edit::Import => Some(RECORDING),
            Edit::Passive => Some(DEVICE),
            Edit::Correct(..) => Some(CORRECTION),
            Edit::Rename(..) => Some(TITLE),
            Edit::Delete(..) => None,
        }
    }

    fn request(
        &self,
        session: Option<&str>,
        value: &str,
        page: Option<&Review>,
    ) -> Result<Command, &'static str> {
        let card = || page.and_then(single_card).ok_or(CHANGED);
        let body = match &self.edit {
            Edit::Import => recording(session, value, self.provider)?,
            Edit::Passive => {
                if view::safe_text(value) != value {
                    return Err("Enter the exact YMinutes device ID");
                }
                passive(
                    session,
                    self.provider.unwrap_or_default(),
                    self.track.unwrap_or_default(),
                    value,
                )?
            }
            Edit::Correct(id, segment, revision) => {
                let moment = moment(page.ok_or(CHANGED)?, segment)?;
                if card()?.meeting.meeting_id != *id || moment.revision != *revision {
                    return Err(CHANGED);
                }
                if value.trim() == moment.segment.text.trim() {
                    return Err("Change the text before saving a correction.");
                }
                moment.correct(id, value)?
            }
            Edit::Rename(id, revision) | Edit::Delete(id, revision) => {
                let card = card()?;
                if card.meeting.meeting_id != *id || card.revision != *revision {
                    return Err(CHANGED);
                }
                if matches!(self.edit, Edit::Rename(..)) {
                    return renamed(id, value);
                }
                if card.can_stop_passive() {
                    return Err("Finish recording before deleting this meeting.");
                }
                json!({"action":"delete","meeting_id":id,"revision":revision,"confirmed":true})
            }
        };
        Ok(Command::Revise(body))
    }
}

pub(super) fn renamed(id: &str, value: &str) -> Result<Command, &'static str> {
    let title = value.trim();
    if title.is_empty()
        || title.chars().count() > 120
        || title
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        || view::safe_text(title) != title
    {
        return Err("Enter a title of 1–120 characters on one line.");
    }
    Ok(Command::Rename {
        id: id.into(),
        title: title.into(),
    })
}

fn single_card(review: &Review) -> Option<&Card> {
    let [card] = review.cards.as_slice() else {
        return None;
    };
    Some(card)
}

fn recap_request(view: &View, id: &str) -> Option<Command> {
    let recent = view
        .selected_recent
        .as_ref()
        .filter(|r| r.meeting_id == id)?;
    if view
        .recent_notes
        .as_ref()
        .is_some_and(|notes| notes.meeting_id == id)
    {
        return None;
    }
    Some(Command::OpenRecent(recent.clone()))
}

fn moment<'a>(page: &'a Review, id: &str) -> Result<&'a Moment, &'static str> {
    let mut matches = page.moments.iter().filter(|row| row.segment.id == id);
    let m = matches
        .next()
        .filter(|m| m.finalised && !m.segment.id.is_empty())
        .ok_or(CHANGED)?;
    if matches.next().is_some() {
        return Err(CHANGED);
    }
    Ok(m)
}

fn analyzing(page: &Review) -> bool {
    matches!(page.state.as_deref(), Some("running" | "pending"))
}

fn focused<'a>(page: &ReviewPage, result: &'a Review) -> Option<&'a Conclusion> {
    let [item] = result.conclusions.as_slice() else {
        return None;
    };
    let id = page.finding.as_deref()?;
    result
        .check(Some(page.meeting.as_deref()?), Some(id))
        .ok()?;
    Some(item)
}

fn source_changed(item: &Conclusion, result: &Review) -> bool {
    item.kind == "impact" && !item.citations.iter().any(|source| source.first_line > 0)
        || item.citations.iter().any(|source| {
            source.issue.is_some()
                || source.last_line < source.first_line
                || source.revision.trim().is_empty()
                || source.path.trim().is_empty()
                || result.sources.iter().any(|current| {
                    !source.id.is_empty()
                        && current.id == source.id
                        && (current.revision != source.revision
                            || current.path != source.path
                            || current.issue.is_some())
                })
        })
}

fn permits(page: &ReviewPage, result: &Review, action: &str) -> bool {
    let Some(item) = focused(page, result) else {
        return false;
    };
    item.permits(action)
        && !item.revision.trim().is_empty()
        && !analyzing(result)
        && item.stale_reason.is_none()
        && !source_changed(item, result)
        && item
            .finding
            .segment_ids
            .iter()
            .all(|id| moment(result, id).is_ok())
}

#[derive(Default)]
struct Place {
    page: ReviewPage,
    reading: ScrollHandle,
    evidence: ScrollHandle,
    focus: Option<FocusHandle>,
    evidence_focus: Option<FocusHandle>,
    opener: Option<FocusHandle>,
    stacked: bool,
    rows: HashMap<String, FocusHandle>,
    reading_keys: Vec<String>,
    evidence_keys: Vec<String>,
    filter: Option<(String, Marks)>,
    search: Option<(String, Marks)>,
}

#[derive(Default)]
pub(super) struct Reader {
    place: Place,
    stack: Vec<Place>,
    last: Option<Place>,
    form: Option<Form>,
    split: Rc<Cell<Option<f32>>>,
    dragging: Rc<Cell<Option<(f32, f32)>>>,
    notice: Option<String>,
    query_meeting: Option<String>,
    sent: Option<u64>,
    leaving_preview: Option<actions::PreviewExit>,
    pub(super) read_failed: bool,
    pub(super) recheck: bool,
    pub(super) queued: Option<ReviewPage>,
    focus_next: Option<FocusHandle>,
    pub(super) recap: ScrollHandle,
    feedback: ScrollHandle,
    media: media::Media,
}

impl Reader {
    pub(super) fn read_refused(&mut self, reload: bool) {
        self.queued = None;
        self.read_failed = reload;
        self.notice = Some("Could not load this page. Check the connection and refresh.".into());
    }

    pub(super) fn showing(&self) -> bool {
        self.form.is_some() || self.place.page.meeting.is_some()
    }

    fn enter(&mut self, page: ReviewPage, opener: Option<FocusHandle>) {
        let place = self
            .last
            .take_if(|place| place.page == page)
            .unwrap_or_else(|| Place {
                page,
                ..Default::default()
            });
        self.place.opener = opener;
        self.stack.push(std::mem::replace(&mut self.place, place));
        self.notice = None;
    }

    fn pop(&mut self) -> Option<FocusHandle> {
        let prior = self.stack.pop().unwrap_or_default();
        self.last = Some(std::mem::replace(&mut self.place, prior));
        self.place
            .opener
            .take()
            .or_else(|| self.place.focus.clone())
    }

    fn read<'a>(&self, state: &'a Engineering) -> Option<&'a Review> {
        let page = &self.place.page;
        if page.meeting.is_some() {
            state.review.as_deref().filter(|r| {
                page == &state.page
                    && r.check(page.meeting.as_deref(), page.finding.as_deref())
                        .is_ok()
            })
        } else {
            state
                .history
                .as_deref()
                .filter(|_| page == &state.history_page)
        }
    }

    pub(super) fn load(&mut self, state: &Engineering, home: bool) -> Option<Command> {
        if !state.enabled
            || self.read_failed
            || self.leaving_preview.is_some()
            || self.queued.is_some()
        {
            return None;
        }
        let page = if let Some(page) = state.reload.as_ref() {
            page.clone()
        } else if self.recheck && (home || self.showing()) {
            self.recheck = false;
            self.place.page.clone()
        } else {
            return None;
        };
        self.queued = Some(page.clone());
        Some(Command::Page(page))
    }

    pub(super) fn reset(&mut self) {
        self.place = Place::default();
        self.stack.clear();
        self.last = None;
        self.form = None;
        self.notice = None;
        self.query_meeting = None;
        self.sent = None;
        self.leaving_preview = None;
        self.read_failed = false;
        self.queued = None;
        self.recheck = false;
        self.focus_next = None;
    }

    fn sync(
        &mut self,
        previous: &View,
        view: &View,
        inputs: &mut HashMap<String, Input>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let state = &view.engineering;
        if previous.directory != view.directory && !previous.directory.is_empty()
            || previous.engineering.enabled && !state.enabled
        {
            self.reset();
            inputs.retain(|id, _| !id.starts_with("meeting-engineering-") && id != HISTORY);
        }
        if previous.connection != view.connection {
            self.recheck = view.connection.is_some();
            self.read_failed = false;
            self.leaving_preview = None;
            self.queued = None;
            self.sent = None;
            if self
                .form
                .as_ref()
                .is_some_and(|form| matches!(form.edit, Edit::Delete(..)))
            {
                self.form = None;
            }
        }
        if !view.reading
            && let Some(pending) = self.queued.as_ref()
            && (previous.reading
                || state.issue.is_some()
                || view.read_issue != previous.read_issue
                || pending.meeting.is_some()
                    && state.review.as_ref().is_some_and(|next| {
                        previous
                            .engineering
                            .review
                            .as_ref()
                            .is_none_or(|prior| !Arc::ptr_eq(prior, next))
                    })
                || pending.meeting.is_none()
                    && state.history.as_ref().is_some_and(|next| {
                        previous
                            .engineering
                            .history
                            .as_ref()
                            .is_none_or(|prior| !Arc::ptr_eq(prior, next))
                    }))
        {
            self.queued = None;
            self.read_failed = false;
        }
        if self.sent.is_some_and(|epoch| epoch != view.epoch)
            || state.issue.is_some()
            || view.notice.is_some()
        {
            self.sent = None;
        }
        if state.completed.is_some()
            && (previous.engineering.completed != state.completed || previous.epoch != view.epoch)
        {
            if let Some(form) = self.form.take() {
                if let Some(field) = form.field() {
                    inputs.remove(field);
                }
                if let Some(focus) = form.opener {
                    window.focus(&focus, cx);
                }
            }
            self.notice = None;
            self.sent = None;
            if state.completed.as_deref() == Some("delete") {
                self.reset();
                inputs.retain(|id, _| !id.starts_with("meeting-engineering-"));
                self.place.page = state.reload.clone().unwrap_or_default();
            } else if let Some(page) = &state.reload
                && page.meeting.is_some()
                && self.showing_or_import(state)
                && self.place.page != *page
            {
                if self.place.page.meeting == page.meeting {
                    while self.place.page != *page
                        && self
                            .stack
                            .last()
                            .is_some_and(|p| p.page.meeting == page.meeting)
                    {
                        self.pop();
                    }
                }
                if self.place.page != *page {
                    self.enter(page.clone(), window.focused(cx));
                }
            }
        }
        if self.place.page.meeting.is_none()
            && state.history_page != previous.engineering.history_page
            && self.queued.is_none()
            && !self.recheck
        {
            self.place.page = state.history_page.clone();
        }
        if self.place.page.meeting.is_some() && self.query_meeting != self.place.page.meeting {
            inputs.remove(QUESTION);
            inputs.remove(PATHS);
            inputs.remove(FILTER);
            self.query_meeting.clone_from(&self.place.page.meeting);
        }
    }

    fn showing_or_import(&self, state: &Engineering) -> bool {
        self.showing() || matches!(state.completed.as_deref(), Some("import" | "passive-start"))
    }
}

impl Panel {
    pub(in crate::gpui_host::meeting) fn history_scroll(&self) -> &ScrollHandle {
        &self.engineering.place.reading
    }

    pub(in crate::gpui_host) fn engineering_scroll(&self, evidence: bool) -> &ScrollHandle {
        if evidence && !self.engineering.place.stacked {
            &self.engineering.place.evidence
        } else {
            &self.engineering.place.reading
        }
    }

    pub(in crate::gpui_host) fn engineering_focus(&self, evidence: bool) -> Option<&FocusHandle> {
        if evidence {
            self.engineering.place.evidence_focus.as_ref()
        } else {
            self.engineering.place.focus.as_ref()
        }
    }

    pub(in crate::gpui_host) fn engineering_open(&self) -> bool {
        self.engineering.showing()
    }

    pub(super) fn sync_engineering(
        &mut self,
        previous: &View,
        view: &View,
        inputs: &mut HashMap<String, Input>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.engineering.sync(previous, view, inputs, window, cx);
        if view.engineering.completed.as_deref() == Some("delete")
            && previous.engineering.completed != view.engineering.completed
        {
            self.screen = Screen::Home;
            self.tab = Tab::Transcript;
            self.bookmarks.clear();
            self.selected_segment = None;
            self.rename_open = false;
            self.ask_query.clear();
            self.ask_notice = None;
            self.copy_notice = None;
            self.pending_recent = None;
            self.engineering.recap = ScrollHandle::new();
            for key in [
                "meeting-rename-title",
                "meeting-ask-input",
                "meeting-transcript-search",
            ] {
                inputs.remove(key);
            }
        }
    }
}
