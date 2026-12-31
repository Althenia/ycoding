use super::{
    App, Editor, Instant, Key, Location, Modal, Next, Op, SelectAction, State, Value, field, json,
};
use crate::{
    dialog,
    keymap::{DIALOG_PROMPT_SUBMIT, Keymap, meeting as keys},
    terminal::safe,
};
use ycoding_client::meeting::{Card, Conclusion, Review, passive, recording};

mod display;
mod media;
pub(super) use media::{complete_preview, expire_preview};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Entry {
    History,
    Recap(String),
    Import,
    Passive,
}

#[derive(Clone, Default)]
struct Position {
    meeting: Option<String>,
    finding: Option<String>,
    search: String,
    cursor: Option<String>,
    index: usize,
    selected: Option<String>,
    offset: Option<usize>,
    timeline: bool,
    work: Option<WorkReceipt>,
}

#[derive(Clone)]
struct WorkReceipt {
    session: String,
    started: bool,
}

pub(super) struct Bookmark {
    session: String,
    location: Position,
    stack: Vec<Position>,
    split: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Search,
    Import,
    Device,
    Track,
    Provider,
    Question,
    Sources,
    Correction,
    Rename,
    Delete,
}

const PROVIDERS: [&str; 3] = ["", "google", "openai"];
const TRACKS: [&str; 3] = ["", "mic", "remote"];

#[derive(Default)]
pub(super) struct Reader {
    location: Position,
    stack: Vec<Position>,
    page: Review,
    form: Option<Form>,
    input: Editor,
    sources: Editor,
    provider: usize,
    track: usize,
    action: Option<String>,
    notice: Option<String>,
    stale: bool,
    split: Option<usize>,
    help: Option<usize>,
    external: bool,
    direct_form: bool,
    prefix: Option<Instant>,
    owner: Option<String>,
    preview: Option<media::Media>,
}

impl State {
    pub(crate) fn leave_reader(&mut self, destination: Option<&str>) {
        let Some(reader) = self.reader.take() else {
            self.bookmark = None;
            return;
        };
        self.bookmark = destination
            .filter(|id| reader.work_session() == Some(*id) && self.pending.is_none())
            .map(|id| Bookmark {
                session: id.to_owned(),
                location: reader.location,
                stack: reader.stack,
                split: reader.split,
            });
        self.serial = self.serial.wrapping_add(1);
        self.pending = None;
        self.queued = None;
    }

    pub(crate) fn reviewing(&self) -> bool {
        self.reader.is_some()
    }

    pub(crate) fn review_repeat(&self, map: &Keymap, key: &Key) -> bool {
        let Some(reader) = &self.reader else {
            return false;
        };
        if self.pending.is_some()
            || reader.prefix.is_some()
            || map.leader(key)
            || map.dialog_prompt_submit(key, false)
        {
            return false;
        }
        if reader.form.is_some() {
            return matches!(
                key,
                Key::Char(_)
                    | Key::Left
                    | Key::Right
                    | Key::Up
                    | Key::Down
                    | Key::Backspace
                    | Key::Delete
            );
        }
        matches!(key, Key::Left | Key::Right)
            || matches!(
                map.select_in_scope(false, key),
                Some(
                    SelectAction::Next
                        | SelectAction::Previous
                        | SelectAction::PageUp
                        | SelectAction::PageDown
                )
            )
    }
}

pub(super) fn open(app: &mut App, entry: Entry, external: bool) {
    let form = match entry {
        Entry::Import => Some(Form::Import),
        Entry::Passive => Some(Form::Device),
        _ => None,
    };
    let mut reader = Reader {
        external,
        form,
        direct_form: form.is_some(),
        owner: app.id.clone(),
        ..Default::default()
    };
    if entry == Entry::History
        && let Some(saved) = app.meeting.bookmark.take()
        && app.id.as_ref() == Some(&saved.session)
    {
        reader.location = saved.location;
        reader.stack = saved.stack;
        reader.split = saved.split;
    } else if let Entry::Recap(id) = entry {
        reader.location.meeting = Some(id);
    }
    let state = &mut app.meeting;
    state.serial = state.serial.wrapping_add(1);
    state.pending = None;
    state.queued = None;
    state.watch = None;
    state.refresh = None;
    state.prefixed = false;
    state.reader = Some(Box::new(reader));
    if form.is_none() {
        load(state, &app.location);
    }
}

fn load(state: &mut State, place: &Location) {
    let reader = state.reader.as_mut().unwrap();
    reader.stale = true;
    let target = &reader.location;
    let mut body = json!({"limit":50});
    for (field, value) in [
        ("meeting_id", target.meeting.as_deref()),
        ("finding_id", target.finding.as_deref()),
        ("cursor", target.cursor.as_deref()),
        ("search", Some(target.search.as_str())),
    ] {
        if let Some(value) = value.filter(|s| !s.is_empty()) {
            body[field] = json!(value);
        }
    }
    state.request(place, Op::Review, body);
}

fn ambiguous<'a>(mut values: impl Iterator<Item = &'a String>) -> bool {
    let mut ids = std::collections::BTreeSet::new();
    values.any(|id| id.trim().is_empty() || !ids.insert(id))
}

pub(super) fn apply(state: &mut State, place: &Location, op: Op, result: Result<Value, String>) {
    let reader = state.reader.as_mut().unwrap();
    let action = reader.action.take();
    let result = match result {
        Ok(value) => value,
        Err(error) => {
            reader.failure(error);
            return;
        }
    };
    if op == Op::Review {
        let page = serde_json::from_value::<Review>(result)
            .map_err(|_| "Invalid meeting response")
            .and_then(|page| {
                page.check(
                    reader.location.meeting.as_deref(),
                    reader.location.finding.as_deref(),
                )?;
                if ambiguous(page.cards.iter().map(|c| &c.meeting.meeting_id))
                    || ambiguous(page.moments.iter().map(|m| &m.segment.id))
                    || ambiguous(page.conclusions.iter().map(|c| &c.finding.id))
                {
                    return Err("Ambiguous evidence. Refresh the review.");
                }
                if let Some(work) = &reader.location.work
                    && !page.conclusions.first().is_some_and(|item| {
                        item.work_session.as_ref() == Some(&work.session)
                            && match item.work_state.as_deref() {
                                Some("draft") => !work.started,
                                Some(
                                    "pending" | "running" | "completed" | "failed" | "interrupted"
                                    | "previous",
                                ) => true,
                                _ => false,
                            }
                    })
                {
                    return Err("Waiting for the linked Session · g refresh");
                }
                Ok(page)
            });
        match page {
            Ok(page) => reader.restore(page),
            Err(error) => reader.failure(error.into()),
        }
        return;
    }
    let Some(action) = action.as_deref() else {
        reader.failure("Check the meeting before continuing".into());
        return;
    };
    let Some(id) = field(&result, "meeting_id").filter(|id| !id.trim().is_empty()) else {
        reader.failure("Refresh to verify this change".into());
        return;
    };
    let status = field(&result, "state");
    let expected = match action {
        "rename" => field(&result, "title") == Some(reader.input.text().trim()),
        "import" | "passive-stop" => status == Some("imported"),
        "passive-start" => status == Some("recording") && id.starts_with("meet_passive_"),
        "analyze" => status == Some("reviewed"),
        "cancel" => status == Some("interrupted"),
        "draft" => {
            status == Some("draft")
                && field(&result, "session_id").is_some_and(|id| !id.trim().is_empty())
        }
        "implement" => {
            status == Some("pending")
                && field(&result, "session_id")
                    == reader
                        .page
                        .conclusions
                        .first()
                        .and_then(|c| c.work_session.as_deref())
        }
        _ => status == Some(action),
    };
    if !expected
        || !matches!(action, "import" | "passive-start")
            && reader.location.meeting.as_deref() != Some(id)
    {
        reader.failure(
            field(&result, "issue")
                .unwrap_or("Change not confirmed. Refresh to verify the result.")
                .into(),
        );
        return;
    }
    reader.close_form();
    match action {
        "draft" | "implement" => {
            reader.location.work = field(&result, "session_id").map(|session| WorkReceipt {
                session: session.to_owned(),
                started: action == "implement",
            });
        }
        "import" | "passive-start" => {
            reader.enter(Position {
                meeting: Some(id.into()),
                ..Default::default()
            });
            state.history = None;
        }
        "delete" => {
            reader.stack.clear();
            reader.location = Position::default();
            reader.page = Review::default();
            state.history = None;
            state.marks.remove(id);
            if state.notes["meeting_id"] == id {
                state.notes = Value::Null;
            }
            if state.past.as_deref() == Some(id) {
                state.past = None;
                state.screen = super::Screen::Room;
                state.selected = 0;
            }
            if state.room["meeting_id"] == id {
                state.room = Value::Null;
                state.screen = super::Screen::Room;
                state.selected = 0;
            }
        }
        "rename" | "passive-stop" => {
            if action == "rename" {
                if let Some(item) = state
                    .history
                    .iter_mut()
                    .flatten()
                    .find(|row| row["meeting_id"] == id)
                {
                    item["title"] = result["title"].clone();
                }
                if state.room["meeting_id"] == id {
                    state.room["title"] = result["title"].clone();
                }
            } else {
                state.history = None;
            }
        }
        "analyze" => {
            reader.location = Position {
                meeting: Some(id.into()),
                ..Default::default()
            }
        }
        _ => {}
    }
    reader.notice = field(&result, "issue").map(str::to_owned);
    load(state, place);
}

impl Reader {
    pub(super) fn disconnected(&mut self) {
        self.prefix = None;
        if self.preview.take().is_some() {
            self.action = None;
        }
        if self.action.take().is_some() {
            self.failure("Outcome unknown · refresh before acting again".into());
        } else if self.form.is_none() || self.location.meeting.is_some() {
            self.stale = true;
            self.notice = Some("Disconnected · refresh to continue".into());
        }
    }

    fn failure(&mut self, issue: String) {
        self.stale = true;
        self.form = None;
        self.help = None;
        self.notice = Some(issue);
    }

    fn close_form(&mut self) {
        self.form = None;
        self.input.clear();
        self.sources.clear();
        self.track = 0;
        self.provider = 0;
        self.notice = None;
        self.direct_form = false;
    }

    fn enter(&mut self, target: Position) {
        self.stack
            .push(std::mem::replace(&mut self.location, target));
        self.page = Review::default();
        self.notice = None;
        self.stale = true;
    }

    fn len(&self) -> usize {
        if self.location.meeting.is_none() {
            self.page.cards.len()
        } else if self.location.timeline {
            self.page.moments.len()
        } else {
            self.page.conclusions.len()
        }
    }

    fn identity(&self, index: usize) -> Option<&str> {
        if self.location.meeting.is_none() {
            self.page
                .cards
                .get(index)
                .map(|item| item.meeting.meeting_id.as_str())
        } else if self.location.timeline {
            self.page
                .moments
                .get(index)
                .map(|item| item.segment.id.as_str())
        } else {
            self.page
                .conclusions
                .get(index)
                .map(|item| item.finding.id.as_str())
        }
    }

    fn select(&mut self, index: usize) {
        self.location.selected = self.identity(index).map(str::to_owned);
        self.location.index = index;
        self.location.offset = None;
        self.notice = None;
    }

    fn restore(&mut self, page: Review) {
        if page
            .conclusions
            .first()
            .is_some_and(Conclusion::previous_work)
        {
            self.location.work = None;
        }
        self.page = page;
        self.stale = false;
        if self.location.meeting.is_some()
            && self.page.conclusions.is_empty()
            && self.location.selected.is_none()
        {
            self.location.timeline = true;
        }
        if let Some(id) = self.location.selected.as_deref() {
            if let Some(i) = (0..self.len()).find(|&i| self.identity(i) == Some(id)) {
                self.location.index = i;
            } else {
                self.location.index = self.len();
                self.location.offset = None;
                self.notice = Some("Selection changed · choose a row again".into());
            }
        } else {
            self.location.index = 0;
            self.location.selected = self.identity(0).map(str::to_owned);
        }
    }

    fn active_capture(&self) -> Option<&Card> {
        self.page
            .cards
            .first()
            .filter(|card| self.location.meeting.is_some() && card.can_stop_passive())
    }

    fn analyzing(&self) -> bool {
        self.page.state.as_deref() == Some("running") || self.action.as_deref() == Some("analyze")
    }

    fn work_session(&self) -> Option<&str> {
        let item = self.page.conclusions.first()?;
        if self.stale
            || self.location.finding.as_ref() != Some(&item.finding.id)
            || item.work_state.as_deref() == Some("unavailable")
        {
            return None;
        }
        item.work_session
            .as_deref()
            .filter(|id| !id.trim().is_empty())
    }

    fn permitted(&self, action: &str) -> Option<&Conclusion> {
        let item = self.page.conclusions.first()?;
        if self.stale
            || self.location.finding.as_deref() != Some(&item.finding.id)
            || self.analyzing()
            || !item.permits(action)
            || item.stale_reason.is_some()
            || item.citations.iter().any(|source| {
                source.issue.is_some()
                    || source.revision.trim().is_empty()
                    || source.path.trim().is_empty()
                    || self.page.sources.iter().any(|reference| {
                        !source.id.is_empty()
                            && source.id == reference.id
                            && (reference.revision != source.revision
                                || reference.path != source.path
                                || reference.issue.is_some())
                    })
            })
            || item.kind == "impact" && item.citations.is_empty()
        {
            return None;
        }
        if matches!(action, "draft" | "implement") && self.location.index >= self.len() {
            return None;
        }
        Some(item)
    }

    fn revise(
        &self,
        session: Option<&str>,
        remote: bool,
        key: &Key,
    ) -> Result<Value, &'static str> {
        let id = self.location.meeting.as_deref().unwrap_or_default();
        let card = || self.page.cards.first().ok_or("Select a meeting");
        let moment = || {
            self.page
                .moments
                .get(self.location.index)
                .ok_or("Select a moment")
        };
        match self.form {
            Some(Form::Import) => recording(
                session,
                &self.input.text(),
                PROVIDERS.get(self.provider).copied(),
            ),
            Some(Form::Track | Form::Device | Form::Provider) => {
                if remote {
                    return Err("Use a local Session on the runtime computer");
                }
                let input = self.input.text();
                if input.trim() != input || safe(&input) != input {
                    return Err("Enter the exact YMinutes device ID");
                }
                passive(
                    session,
                    PROVIDERS[self.provider],
                    TRACKS[self.track],
                    &input,
                )
            }
            Some(Form::Correction) => moment()?.correct(id, &self.input.text()),
            Some(Form::Rename) => {
                let title = self.input.text();
                let title = title.trim();
                if title.is_empty() || title.encode_utf16().count() > 256 || safe(title) != title {
                    return Err("Enter a title of 1–256 characters");
                }
                Ok(json!({"meeting_id":id,"title":title}))
            }
            Some(Form::Delete) => Ok(
                json!({"meeting_id":id,"action":"delete","revision":card()?.revision,"confirmed":true}),
            ),
            Some(Form::Question | Form::Sources) => {
                card()?.analyze(session, &self.input.text(), &self.sources.text())
            }
            _ => match key {
                Key::Char(keys::STOP_PASSIVE) => {
                    let card = self
                        .active_capture()
                        .ok_or("Choose an active YMinutes recording")?;
                    Ok(
                        json!({"action":"passive-stop","meeting_id":card.meeting.meeting_id,"session_id":card.meeting.session_id}),
                    )
                }
                Key::Char(keys::CANCEL) if self.analyzing() => {
                    Ok(json!({"action":"cancel","meeting_id":id}))
                }
                _ => {
                    let action = match key {
                        Key::Char(keys::CONFIRM) => "confirm",
                        Key::Char(keys::REJECT) => "reject-finding",
                        Key::Char(keys::DRAFT) => "draft",
                        Key::Char(keys::IMPLEMENT) => "implement",
                        _ => return Err("Select an available review action"),
                    };
                    self.permitted(action)
                        .ok_or("Review the current finding and its evidence first")?
                        .edit(id, action)
                }
            },
        }
    }
}

fn change(app: &mut App, key: &Key) {
    let session = app
        .id
        .as_deref()
        .filter(|id| !crate::switcher::suppressed(app, id));
    let state = &mut app.meeting;
    let reader = state.reader.as_mut().unwrap();
    if reader.owner != app.id || !app.online || reader.stale {
        return;
    }
    match reader.revise(session, app.remote_runtime, key) {
        Err(error) => reader.notice = Some(error.to_owned()),
        Ok(body) => {
            let action = field(&body, "action").unwrap_or("rename").to_owned();
            let op = if action == "rename" {
                Op::Rename
            } else {
                Op::Revise
            };
            state.request(&app.location, op, body);
            if state.queued.is_some() {
                let reader = state.reader.as_mut().unwrap();
                reader.action = Some(action);
                reader.notice = None;
            }
        }
    }
}

fn back(app: &mut App) {
    let state = &mut app.meeting;
    let reader = state.reader.as_mut().unwrap();
    if reader.help.take().is_some() {
        return;
    }
    if reader.form.is_some() && !reader.direct_form {
        reader.close_form();
        return;
    }
    state.serial = state.serial.wrapping_add(1);
    state.pending = None;
    state.queued = None;
    if let Some(position) = reader.stack.pop() {
        reader.location = position;
        reader.page = Review::default();
        reader.notice = None;
        load(state, &app.location);
        return;
    }
    let external = reader.external;
    state.reader = None;
    if external {
        app.modal = Modal::None;
    }
    if state.polling() || !state.fresh && !external {
        state.refresh = Some(Instant::now());
    } else if !external && state.home() {
        state.watch = Some(Instant::now() + super::Duration::from_secs(3));
        if state.history.is_none() && app.online {
            state.list(&app.location);
        }
    }
}

fn cycle(index: &mut usize, count: usize, reverse: bool) {
    *index = (*index + if reverse { count - 1 } else { 1 }) % count;
}

fn edit(app: &mut App, key: Key, prefixed: bool, form: Form) {
    let state = &mut app.meeting;
    let reader = state.reader.as_mut().unwrap();
    if app.keymap.dialog_prompt_submit(&key, prefixed) {
        if !app.online {
            reader.notice = Some("Offline".into());
            return;
        }
        if form == Form::Search {
            let search = reader.input.text();
            if search.encode_utf16().count() > 256 {
                reader.notice = Some("Shorten your search to 256 characters".into());
                return;
            }
            reader.close_form();
            reader.location = Position {
                search: search.trim().into(),
                ..Default::default()
            };
            reader.stack.clear();
            reader.page = Review::default();
            load(state, &app.location);
        } else if reader.stale {
            reader.notice = Some("Esc · refresh before continuing".into());
        } else {
            change(app, &key);
        }
        return;
    }
    if prefixed {
        return;
    }
    if !reader.stale {
        reader.notice = None;
    }
    let reverse = matches!(key, Key::BackTab | Key::Left);
    match key {
        Key::Tab | Key::BackTab => match form {
            Form::Import => cycle(&mut reader.provider, PROVIDERS.len(), reverse),
            Form::Question => reader.form = Some(Form::Sources),
            Form::Sources => reader.form = Some(Form::Question),
            Form::Device => reader.form = Some(if reverse { Form::Provider } else { Form::Track }),
            Form::Track => {
                reader.form = Some(if reverse {
                    Form::Device
                } else {
                    Form::Provider
                })
            }
            Form::Provider => reader.form = Some(if reverse { Form::Track } else { Form::Device }),
            _ => {}
        },
        Key::Left | Key::Right if form == Form::Track => {
            cycle(&mut reader.track, TRACKS.len(), reverse)
        }
        Key::Left | Key::Right if form == Form::Provider => {
            cycle(&mut reader.provider, PROVIDERS.len(), reverse)
        }
        _ if form == Form::Sources => reader.sources.edit(key.semantic_newline()),
        _ if !matches!(form, Form::Delete | Form::Provider | Form::Track) => {
            reader.input.edit(key.semantic_newline())
        }
        _ => {}
    }
}

pub(super) fn key(app: &mut App, key: Key, size: (usize, usize)) -> Next {
    if media::input(app, &key, size) {
        return Next::None;
    }
    let state = &mut app.meeting;
    let reader = state.reader.as_mut().unwrap();
    let prefixed = reader
        .prefix
        .take()
        .is_some_and(|at| at.elapsed() <= app.settings.leader_timeout());
    if state.pending == Some(Op::Revise)
        && reader.action.as_deref() == Some("analyze")
        && key == Key::Char(keys::CANCEL)
    {
        reader.form = None;
        change(app, &key);
        return Next::None;
    }
    if state.pending.is_some_and(Op::writes) {
        return Next::None;
    }
    if matches!(key, Key::Escape | Key::Ctrl('c')) {
        if !prefixed {
            back(app);
        }
        return Next::None;
    }
    if !super::presentation::usable(size) || state.pending.is_some() || reader.owner != app.id {
        return Next::None;
    }
    let uses_leader = if reader.form.is_some() {
        app.keymap.uses_leader(DIALOG_PROMPT_SUBMIT)
    } else {
        app.keymap.select_uses_leader()
    };
    if !prefixed && uses_leader && app.keymap.leader(&key) {
        reader.prefix = Some(Instant::now());
        return Next::None;
    }
    if let Some(form) = reader.form {
        edit(app, key, prefixed, form);
        return Next::None;
    }
    let selection = app.keymap.select_in_scope(prefixed, &key);
    if prefixed && selection.is_none() {
        return Next::None;
    }
    if key == Key::Char(keys::HELP) && selection.is_none() {
        reader.help = if reader.help.is_some() { None } else { Some(0) };
        return Next::None;
    }
    if matches!(
        selection,
        Some(SelectAction::PageUp | SelectAction::PageDown)
    ) || matches!(key, Key::Wheel { .. })
        || reader.help.is_some()
    {
        let (start, visible, end) = app.meeting.reader.as_ref().unwrap().viewport(app, size);
        let reader = app.meeting.reader.as_mut().unwrap();
        let step = visible.saturating_sub(1).max(1);
        let at = match (selection, key) {
            (_, Key::Wheel { up: true, .. }) => start.saturating_sub(2),
            (_, Key::Wheel { up: false, .. }) => start + 2,
            (Some(SelectAction::PageUp), _) => start.saturating_sub(step),
            (Some(SelectAction::PageDown), _) => start + step,
            (Some(SelectAction::Previous), _) => start.saturating_sub(1),
            (Some(SelectAction::Next), _) => start + 1,
            (Some(SelectAction::Home), _) => 0,
            (Some(SelectAction::End), _) => end,
            _ => return Next::None,
        }
        .min(end);
        if reader.help.is_some() {
            reader.help = Some(at);
        } else {
            reader.location.offset = Some(at);
        }
        return Next::None;
    }
    if key == Key::Char(keys::REFRESH) && app.online && selection.is_none() {
        reader.notice = None;
        load(state, &app.location);
        return Next::None;
    }
    if reader.stale || !app.online {
        return Next::None;
    }
    let loc = &reader.location;
    let index = loc.index;
    let count = reader.len();
    let last = count.saturating_sub(1);
    let history = loc.meeting.is_none();
    let focused = loc.finding.is_some();
    let mut initial = String::new();
    let mut form = None;
    match selection {
        Some(SelectAction::Previous) => reader.select(index.saturating_sub(1)),
        Some(SelectAction::Next) => reader.select(if index >= count {
            0
        } else {
            (index + 1).min(last)
        }),
        Some(SelectAction::Home) => {
            reader.select(0);
            reader.location.offset = Some(0);
        }
        Some(SelectAction::End) => reader.select(last),
        Some(SelectAction::Submit) if history && index < count => {
            reader.enter(Position {
                meeting: Some(reader.page.cards[index].meeting.meeting_id.clone()),
                ..Default::default()
            });
            load(state, &app.location);
        }
        Some(SelectAction::Submit) if !loc.timeline && index < count => {
            reader.enter(Position {
                meeting: loc.meeting.clone(),
                finding: Some(reader.page.conclusions[index].finding.id.clone()),
                timeline: true,
                ..Default::default()
            });
            load(state, &app.location);
        }
        Some(_) => {}
        None => match key {
            Key::Left | Key::Right if focused && dialog::pane(size).is_some() => {
                let part = reader.split.unwrap_or(45);
                reader.split = Some(if key == Key::Left {
                    part.saturating_sub(5).max(30)
                } else {
                    (part + 5).min(65)
                });
            }
            Key::Tab | Key::BackTab if !history && !focused => {
                reader.location.timeline = !loc.timeline;
                reader.select(0);
            }
            Key::Char(keys::SEARCH) if history => {
                form = Some(Form::Search);
                initial.clone_from(&loc.search);
            }
            Key::Char(keys::IMPORT) if history => form = Some(Form::Import),
            Key::Char(keys::PASSIVE) if history => form = Some(Form::Device),
            Key::Char(keys::NEXT) if reader.page.cursor.is_some() && (history || loc.timeline) => {
                reader.enter(Position {
                    cursor: reader.page.cursor.clone(),
                    selected: None,
                    index: 0,
                    offset: None,
                    ..loc.clone()
                });
                load(state, &app.location);
            }
            Key::Char(keys::CANCEL) if reader.analyzing() => {
                change(app, &key);
                return Next::None;
            }
            Key::Char(keys::STOP_PASSIVE) if reader.active_capture().is_some() => {
                change(app, &key);
                return Next::None;
            }
            _ if history || reader.analyzing() || reader.active_capture().is_some() => {}
            Key::Char(keys::ANALYZE) if !focused => form = Some(Form::Question),
            Key::Char(keys::RENAME) if !focused => {
                form = Some(Form::Rename);
                initial.clone_from(&reader.page.cards[0].meeting.title);
            }
            Key::Char(keys::DELETE) if !focused => form = Some(Form::Delete),
            Key::Char(keys::CORRECT)
                if loc.timeline && index < count && reader.page.moments[index].finalised =>
            {
                form = Some(Form::Correction);
                initial.clone_from(&reader.page.moments[index].segment.text);
            }
            Key::Char(keys::OPEN) if focused => {
                if let Some(id) = reader.work_session().map(str::to_owned)
                    && !crate::switcher::suppressed(app, &id)
                {
                    return Next::Chat(id);
                }
            }
            Key::Char(keys::FRAME | keys::CLIP) if loc.timeline => {
                media::open(
                    app,
                    if key == Key::Char(keys::FRAME) {
                        "frame"
                    } else {
                        "clip"
                    },
                );
                return Next::None;
            }
            Key::Char(keys::CONFIRM | keys::REJECT | keys::DRAFT | keys::IMPLEMENT) => {
                change(app, &key);
                return Next::None;
            }
            _ => {}
        },
    }
    if let Some(form) = form {
        let reader = app.meeting.reader.as_mut().unwrap();
        reader.close_form();
        reader.form = Some(form);
        reader.input.replace(&initial);
        reader.input.select_all();
    }
    Next::None
}
