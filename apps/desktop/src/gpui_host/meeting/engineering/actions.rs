use super::*;

const TRANSLATION: &str = "gemini-4-live-translate";
const PRIVATE: &str = "Live Translate is private Copilot only. Choose Private with speaking off, or configure a compatible speech profile before joining.";
const WAIT: &str = "Wait for the current request to finish.";
const OFFLINE: &str = "Reconnect to the same project and refresh the evidence.";

pub(in crate::gpui_host::meeting) fn can_interrupt(view: &View, revision: Option<u64>) -> bool {
    revision.is_some()
        && revision == view.connection
        && (!view.busy || view.engineering.pending.is_some())
}

pub(in crate::gpui_host::meeting) fn join_issue(
    view: &View,
    panel: &Panel,
) -> Option<&'static str> {
    speech_issue(
        view,
        &Command::Join(Join {
            url: String::new(),
            mode: panel.mode,
            speaking: panel.speaking,
            source: None,
            include_mic: None,
        }),
    )
}

pub(in crate::gpui_host::meeting) fn speech_issue(
    view: &View,
    command: &Command,
) -> Option<&'static str> {
    let room = view.room.as_ref().filter(|room| !room.terminal());
    let (requires_speech, provider, model, profile) = match command {
        Command::Start(setup, Some(join)) => (
            join.speaking || join.mode != Participation::Private,
            setup.provider.as_deref(),
            Some(setup.live_model.as_str()).filter(|v| !v.is_empty()),
            Some(setup.profile.as_str()).filter(|v| !v.is_empty()),
        ),
        Command::Join(join) => (
            join.speaking || join.mode != Participation::Private,
            room.and_then(|room| room.live_provider.as_deref()),
            room.and_then(|room| room.live_model.as_deref()),
            room.and_then(|room| room.live_profile.as_deref()),
        ),
        Command::Speak(_)
        | Command::Control(
            Control::Speaking(true)
            | Control::Mode(
                Participation::Listen | Participation::WhenAddressed | Participation::Active,
            ),
        ) => (
            true,
            room.and_then(|room| room.live_provider.as_deref()),
            room.and_then(|room| room.live_model.as_deref()),
            room.and_then(|room| room.live_profile.as_deref()),
        ),
        _ => return None,
    };
    if !requires_speech {
        return None;
    }
    let caps = view.capabilities.as_ref();
    let defaults = caps.filter(|c| provider.is_none() || provider == c.default_provider.as_deref());
    let selected_model = model.or_else(|| defaults.and_then(|c| c.default_model.as_deref()));
    let selected_profile = profile.or_else(|| defaults.and_then(|c| c.default_profile.as_deref()));
    match selected_model {
        Some(TRANSLATION) => Some(PRIVATE),
        _ if view.engineering.enabled
            && (!caps.is_some_and(crate::meeting::Capabilities::meeting_ready)
                || !matches!(
                    provider.or_else(|| caps.and_then(|c| c.default_provider.as_deref())),
                    Some("google" | "openai")
                )
                || selected_model.is_none_or(|s| s.trim().is_empty())
                || selected_profile.is_none_or(|s| s.trim().is_empty())) =>
        {
            Some("Choose a speech-capable meeting profile before joining as a participant.")
        }
        _ => None,
    }
}

pub(in crate::gpui_host) struct Scope {
    generation: u64,
    revision: Option<u64>,
    directory: String,
    epoch: u64,
    page: ReviewPage,
    visible: Option<std::sync::Weak<Review>>,
    edit: Option<Edit>,
}

pub(super) struct PreviewExit {
    scope: Arc<Scope>,
    next: Option<Event>,
    clearing: bool,
}

impl Scope {
    pub(super) fn capture(reader: &Reader, state: &State) -> Arc<Self> {
        let view = &state.meeting;
        let page = reader.place.page.clone();
        Arc::new(Self {
            generation: state.connection.generation,
            revision: state.connection.revision(),
            directory: view.directory.clone(),
            epoch: view.epoch,
            visible: Self::page(&view.engineering, &page).map(Arc::downgrade),
            page,
            edit: reader.form.as_ref().map(|form| form.edit.clone()),
        })
    }

    fn page<'a>(state: &'a Engineering, page: &ReviewPage) -> Option<&'a Arc<Review>> {
        if page.meeting.is_some() {
            state.review.as_ref()
        } else {
            state.history.as_ref()
        }
    }

    pub(super) fn current(&self, reader: &Reader, state: &State) -> bool {
        self.epoch == state.meeting.epoch && self.same_context(reader, state)
    }

    fn same_context(&self, reader: &Reader, state: &State) -> bool {
        let view = &state.meeting;
        self.generation == state.connection.generation
            && self.revision == state.connection.revision()
            && self.directory == view.directory
            && self.page == reader.place.page
            && self.edit.as_ref() == reader.form.as_ref().map(|form| &form.edit)
            && match (
                self.visible.as_ref(),
                Self::page(&view.engineering, &self.page),
            ) {
                (None, None) => true,
                (Some(bound), Some(current)) => bound.ptr_eq(&Arc::downgrade(current)),
                _ => false,
            }
    }
}

pub(super) fn local_runtime(state: &State) -> bool {
    if state.connection.mode.unwrap_or(state.settings.mode) == Mode::Own {
        return true;
    }
    let Some(endpoint) = &state.settings.shared_endpoint else {
        return true;
    };
    url::Url::parse(endpoint.trim())
        .ok()
        .is_some_and(|url| match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain("localhost")) => true,
            _ => false,
        })
}

pub(super) fn project_session<'a>(state: &'a State, meeting: &State) -> Option<&'a str> {
    let revision = meeting.connection.revision()?;
    let row = state.chat.session.as_ref()?;
    (state.connection.revision() == Some(revision)
        && state.connection.generation == meeting.connection.generation
        && meeting.meeting.connection == Some(revision)
        && !meeting.meeting.directory.is_empty()
        && selected_directory(state) == Some(meeting.meeting.directory.as_str())
        && row.parent_id.is_none()
        && !row.removed
        && !row.archived
        && view::session_listed(row)
        && row.status_known
        && !row.running
        && !row.waiting
        && view::visible(&state.chat.revert, Some(revision)) == Some(&None)
        && crate::workspace::validate_session(&row.id).is_ok())
    .then_some(row.id.as_str())
}

fn meeting_link<'a>(
    page: &ReviewPage,
    review: &'a Review,
    work: bool,
) -> Result<&'a str, &'static str> {
    let session = if work {
        let item = focused(page, review).ok_or(CHANGED)?;
        if item.work_state.as_deref() == Some("unavailable") {
            return Err("This work Session is unavailable.");
        }
        item.work_session.as_deref()
    } else {
        review.analysis_session.as_deref()
    };
    session
        .filter(|id| crate::workspace::validate_session(id).is_ok())
        .ok_or("Refresh to verify the linked Session.")
}

impl Event {
    pub(super) fn finding_action(&self) -> Option<&'static str> {
        match self {
            Self::Confirm => Some("confirm"),
            Self::Reject => Some("reject-finding"),
            Self::Draft => Some("draft"),
            Self::Implement => Some("implement"),
            _ => None,
        }
    }
}

impl Reader {
    fn next(&self, review: &Review) -> Result<ReviewPage, &'static str> {
        let cursor = review
            .cursor
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or("No more results.")?;
        let page = ReviewPage {
            cursor: Some(cursor.into()),
            ..self.place.page.clone()
        };
        if self.place.page == page || self.stack.iter().any(|place| place.page == page) {
            return Err("The page did not advance. Refresh this review.");
        }
        Ok(page)
    }

    pub(super) fn revise(
        &self,
        event: &Event,
        view: &View,
        owner: Option<&str>,
        value: &str,
        paths: &str,
    ) -> Result<Command, &'static str> {
        let page = &self.place.page;
        let review = self.read(&view.engineering);
        if let Some(form) = &self.form {
            if *event != Event::Save {
                return Err("Finish editing or go back.");
            }
            if matches!(form.edit, Edit::Import | Edit::Passive) {
                if owner.is_none() || form.owner.as_deref() != owner {
                    return Err(PROJECT);
                }
                if view.room.as_ref().is_some_and(|room| !room.terminal()) {
                    return Err("Leave the current room before importing or recording.");
                }
            }
            return form.request(owner, value, review);
        }
        let review = review.ok_or(CHANGED)?;
        let card = single_card(review).ok_or(CHANGED)?;
        let id = page.meeting.as_deref().ok_or(CHANGED)?;
        let result = match event {
            Event::StopPassive if card.can_stop_passive() => {
                if owner.is_none() || owner != card.meeting.session_id.as_deref() {
                    return Err(
                        "Open the original recording Session in Workspace before stopping capture.",
                    );
                }
                json!({"action":"passive-stop", "meeting_id":id, "session_id":owner})
            }
            Event::Analyze if !analyzing(review) && !card.can_stop_passive() => {
                if !paths.trim().is_empty() && owner.is_none() {
                    return Err(PROJECT);
                }
                card.analyze(owner, value, paths)?
            }
            Event::CancelAnalysis
                if analyzing(review) || view.engineering.pending.as_deref() == Some("analyze") =>
            {
                json!({"action":"cancel","meeting_id":id})
            }
            Event::Frame(segment) | Event::Clip(segment) => {
                let selected = moment(review, segment)?;
                let session = card
                    .meeting
                    .session_id
                    .as_deref()
                    .filter(|id| crate::workspace::validate_session(id).is_ok())
                    .ok_or("The recording’s original project Session is unavailable.")?;
                selected.artifact(
                    id,
                    Some(session),
                    if matches!(event, Event::Frame(_)) {
                        "frame"
                    } else {
                        "clip"
                    },
                )?
            }
            _ => {
                let action = event
                    .finding_action()
                    .filter(|a| permits(page, review, a))
                    .ok_or(CHANGED)?;
                focused(page, review).ok_or(CHANGED)?.edit(id, action)?
            }
        };
        Ok(Command::Revise(result))
    }

    fn change_form(
        &mut self,
        event: &Event,
        view: &View,
        owner: Option<&str>,
        window: &Window,
        cx: &App,
    ) -> Result<(), &'static str> {
        let page = self.read(&view.engineering);
        let card = || page.and_then(single_card).ok_or(CHANGED);
        let edit = match event {
            Event::Import => Edit::Import,
            Event::Passive => Edit::Passive,
            Event::Rename | Event::Delete => {
                let card = card()?;
                let id = card.meeting.meeting_id.clone();
                if *event == Event::Delete {
                    if card.can_stop_passive()
                        || view.room.as_ref().is_some_and(|room| {
                            !room.terminal() && room.meeting_id.as_ref() == Some(&id)
                        })
                    {
                        return Err("Finish this meeting before deleting it.");
                    }
                    Edit::Delete(id, card.revision.clone())
                } else {
                    Edit::Rename(id, card.revision.clone())
                }
            }
            Event::Correct(id) => Edit::Correct(
                card()?.meeting.meeting_id.clone(),
                id.clone(),
                moment(page.ok_or(CHANGED)?, id)?.revision,
            ),
            _ => return Err(CHANGED),
        };
        let mut form = Form::new(edit);
        form.owner = owner.map(str::to_owned);
        form.opener = window.focused(cx);
        self.form = Some(form);
        Ok(())
    }
}

impl Desktop {
    pub(in crate::gpui_host::meeting) fn finish_preview_exit(&mut self, state: &State) {
        let Some(panel) = self.meeting.as_mut() else {
            return;
        };
        let reader = &mut panel.engineering;
        let Some(mut exit) = reader.leaving_preview.take() else {
            return;
        };
        let view = &state.meeting;
        if !exit.scope.same_context(reader, state)
            || view.connection.is_none()
            || view.connection != state.connection.revision()
            || panel.directory.as_deref() != Some(&view.directory)
            || !view.engineering.enabled
        {
            return;
        }
        if preview_active(&view.engineering) {
            if !exit.clearing {
                let req = request(state, &view.directory, Command::ClearPreview);
                if self
                    .application
                    .submit(Intent::Meeting(Box::new(req)))
                    .is_err()
                {
                    reader.notice =
                        Some("Preview closed locally. Reconnect to clear the transfer.".into());
                    return;
                }
                exit.clearing = true;
            }
            reader.leaving_preview = Some(exit);
            return;
        }
        if !exit.clearing
            && reader.sent == Some(view.epoch)
            && view.engineering.issue.is_none()
            && view.notice.is_none()
        {
            reader.leaving_preview = Some(exit);
            return;
        }
        if let Some(event) = exit.next {
            let action = Action::ScopedEngineering(event, Scope::capture(reader, state));
            if self
                .sender
                .try_send(super::super::super::Action::Meeting(action))
                .is_err()
            {
                reader.notice = Some("The preview closed. Select the meeting again.".into());
            }
        }
    }

    pub(super) fn start_preview_exit(
        &mut self,
        reader: &mut Reader,
        next: Option<Event>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(exit) = reader.leaving_preview.as_mut() {
            if next.is_none() {
                exit.next = None;
            }
            return;
        }
        let pending = preview_active(&self.state.meeting.engineering);
        if !pending && !reader.media.selected() {
            return;
        }
        reader.media.clear(window, cx);
        if !pending && reader.sent.is_none() {
            return;
        }
        if pending {
            let req = request(
                &self.state,
                &self.state.meeting.directory,
                Command::ClearPreview,
            );
            if !self.write(Intent::Meeting(Box::new(req))) {
                reader.notice =
                    Some("Preview closed locally. Reconnect to clear the transfer.".into());
                return;
            }
        }
        reader.leaving_preview = Some(PreviewExit {
            scope: Scope::capture(reader, &self.state),
            next,
            clearing: pending,
        });
    }

    pub(super) fn project_snapshot(&self, cx: &App) -> Option<Arc<State>> {
        match self.main_window {
            Some(main) => {
                let main = main.read(cx).ok()?.0.as_ref()?;
                if main.opening_session.is_some() {
                    return None;
                }
                Some(main.application.snapshot())
            }
            None if offscreen_fixture(cx) => Some(self.state.clone()),
            None => None,
        }
    }

    fn open_linked(
        &mut self,
        session: &str,
        revision: u64,
        cx: &mut App,
    ) -> Result<(), &'static str> {
        let intent = Intent::SelectSession {
            revision,
            session_id: session.into(),
        };
        if let Some(main) = self.main_window {
            let generation = self.state.connection.generation;
            return main
                .update(cx, |root, window, cx| {
                    let desktop = root.0.as_mut().ok_or("Open Workspace first.")?;
                    let state = desktop.application.snapshot();
                    if state.connection.revision() != Some(revision)
                        || state.connection.generation != generation
                        || desktop.opening_session.is_some()
                        || desktop.composer.is_composing()
                    {
                        return Err(
                            "Finish editing in Workspace or reconnect before opening this Session.",
                        );
                    }
                    desktop.read_composer();
                    desktop.handle(super::super::super::Action::Intent(intent), window, cx);
                    if !offscreen_fixture(cx) {
                        activate_interactive_window(window, cx);
                    }
                    cx.notify();
                    Ok(())
                })
                .map_err(|_| "The main window has closed.")?;
        }
        if offscreen_fixture(cx) {
            return self.application.submit(intent);
        }
        Err("Open Workspace first.")
    }

    pub(in crate::gpui_host::meeting) fn engineering_action(
        &mut self,
        event: Event,
        scope: Option<&Scope>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(mut panel) = self.meeting.take() else {
            return;
        };
        if scope.is_some_and(|s| !s.current(&panel.engineering, &self.state)) {
            panel.engineering.notice = Some(CHANGED.into());
        } else if let Err(reason) = self.apply_engineering(&mut panel, event, window, cx) {
            panel.engineering.notice = Some(reason.into());
        }
        self.meeting = Some(panel);
    }

    fn apply_engineering(
        &mut self,
        panel: &mut Panel,
        event: Event,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), &'static str> {
        let state = self.state.clone();
        let view = &state.meeting;
        let engineering = &view.engineering;
        if panel.review.is_some() {
            return Err("Close public speech review first.");
        }
        let reader = &mut panel.engineering;
        reader.notice = None;
        let preview = reader.media.selected() || preview_active(engineering);
        if event == Event::DismissPreview {
            self.start_preview_exit(reader, None, window, cx);
            return Ok(());
        }
        if reader.leaving_preview.is_some() {
            return Err(WAIT);
        }
        if preview
            && matches!(
                event,
                Event::Back
                    | Event::Next
                    | Event::Finding(_)
                    | Event::Refresh
                    | Event::OpenWork
                    | Event::OpenAnalysis
                    | Event::Rename
                    | Event::Correct(_)
                    | Event::Delete
            )
        {
            self.start_preview_exit(reader, Some(event), window, cx);
            return Ok(());
        }
        if event == Event::Back {
            if let Some(form) = reader.form.take() {
                if let Some(field) = form.field() {
                    self.inputs.remove(field);
                }
                if let Some(focus) = form.opener {
                    window.focus(&focus, cx);
                }
                return Ok(());
            }
            if reader.stack.is_empty() {
                return Ok(());
            }
            let previous = reader.place.page.meeting.clone();
            let focus = reader.pop();
            restore_filter(reader, &self.inputs);
            if let Some(focus) = focus {
                window.focus(&focus, cx);
                reader.focus_next = Some(focus);
            }
            if reader.place.page.meeting.is_none()
                && let Some(input) = self.inputs.get(HISTORY)
            {
                if let Some((value, (start, length))) = &reader.place.search {
                    if input.set_text(value) {
                        input.set_selection(*start, *length);
                    }
                } else if input.text() != reader.place.page.search {
                    input.set_text(&reader.place.page.search);
                }
            }
            if reader.place.page.meeting.is_none() && panel.screen == Screen::Recap {
                if let Some(Command::OpenRecent(recent)) =
                    previous.as_deref().and_then(|id| recap_request(view, id))
                {
                    panel.pending_recent = Some(recent);
                }
                return Ok(());
            }
            if reader.place.page.meeting.is_none()
                && !matches!(panel.screen, Screen::Home | Screen::Sources)
            {
                return Ok(());
            }
            if reader.read(engineering).is_none() || engineering.revision.is_none() {
                reader.recheck = true;
                if view.current(state.connection.revision())
                    && !view.reading
                    && engineering.reload.is_none()
                    && let Some(cmd) = reader.load(engineering, true)
                {
                    self.send_engineering(reader, cmd)?;
                }
            }
            return Ok(());
        }
        let revision = state.connection.revision().ok_or(OFFLINE)?;
        if !engineering.enabled
            || view.connection != Some(revision)
            || panel.directory.as_deref() != Some(&view.directory)
            || view.directory.is_empty()
        {
            return Err(OFFLINE);
        }
        let cancelling =
            event == Event::CancelAnalysis && engineering.pending.as_deref() == Some("analyze");
        if (view.busy || engineering.pending.is_some() || reader.sent.is_some()) && !cancelling {
            return Err(WAIT);
        }
        if view.reading
            || reader.queued.is_some()
            || (engineering.reload.is_some() && !(event == Event::Refresh && reader.read_failed))
        {
            return Err(WAIT);
        }
        if event == Event::Refresh {
            let page = engineering
                .reload
                .clone()
                .unwrap_or_else(|| reader.place.page.clone());
            reader.read_failed = false;
            return self.send_engineering(reader, Command::Page(page));
        }
        if reader.form.is_some()
            && !matches!(event, Event::Provider(_) | Event::Track(_) | Event::Save)
        {
            return Err("Finish editing or go back.");
        }
        if matches!(event, Event::Import | Event::Passive | Event::StopPassive)
            && view.room.as_ref().is_some_and(|room| !room.terminal())
        {
            return Err("Leave the room before changing a recording.");
        }
        let review = reader.read(engineering);
        let target = match &event {
            Event::Search if reader.place.page.meeting.is_none() => {
                if self.inputs.get(HISTORY).is_some_and(Input::is_composing) {
                    return Err("Finish entering the search first.");
                }
                let search = self.field_text(HISTORY);
                if search.encode_utf16().count() > 256 {
                    return Err("Search with up to 256 characters.");
                }
                Some(ReviewPage {
                    search,
                    ..Default::default()
                })
            }
            Event::Open(id) if !id.trim().is_empty() && reader.place.page.meeting.is_none() => {
                let known = view.id() == Some(id)
                    || view
                        .selected_recent
                        .as_ref()
                        .is_some_and(|row| row.meeting_id == *id)
                    || review
                        .is_some_and(|r| r.cards.iter().any(|card| card.meeting.meeting_id == *id))
                    || view.recents.iter().any(|row| row.meeting_id == *id);
                if !known {
                    return Err(CHANGED);
                }
                Some(ReviewPage::meeting(id))
            }
            Event::Next => Some(reader.next(review.ok_or(CHANGED)?)?),
            Event::Finding(id) if !id.trim().is_empty() && reader.place.page.finding.is_none() => {
                if !review.is_some_and(|r| r.conclusions.iter().any(|c| c.finding.id == *id)) {
                    return Err(CHANGED);
                }
                let mut page =
                    ReviewPage::meeting(reader.place.page.meeting.as_deref().ok_or(CHANGED)?);
                page.finding = Some(id.clone());
                Some(page)
            }
            _ => None,
        };
        if let Some(page) = target {
            if page != reader.place.page {
                if reader.place.page.meeting.is_none() {
                    reader.place.search = self
                        .inputs
                        .get(HISTORY)
                        .filter(|_| event != Event::Search)
                        .map(|input| (input.text(), input.selection()));
                }
                if let Some(input) = self.inputs.get(FILTER) {
                    if input.is_composing() {
                        return Err("Finish entering the filter before navigating.");
                    }
                    reader.place.filter = Some((input.text(), input.selection()));
                }
                reader.enter(page.clone(), window.focused(cx));
                restore_filter(reader, &self.inputs);
                if page.meeting.is_some() {
                    let focus = reader
                        .place
                        .focus
                        .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
                        .clone();
                    window.focus(&focus, cx);
                    reader.focus_next = Some(focus);
                }
            }
            reader.recheck = false;
            return self.send_engineering(reader, Command::Page(page));
        }
        if !engineering.writable(Some(revision)) && !cancelling {
            return Err("Refresh before changing this meeting.");
        }
        let snapshot = self.project_snapshot(cx);
        let owner = snapshot
            .as_deref()
            .and_then(|main| project_session(main, &state));
        match &event {
            Event::OpenAnalysis | Event::OpenWork => {
                let session = meeting_link(
                    &reader.place.page,
                    review.ok_or(CHANGED)?,
                    event == Event::OpenWork,
                )?;
                return self.open_linked(session, revision, cx);
            }
            Event::Provider(provider) if matches!(*provider, "google" | "openai") => {
                let form = reader
                    .form
                    .as_mut()
                    .filter(|form| matches!(form.edit, Edit::Import | Edit::Passive))
                    .ok_or(CHANGED)?;
                form.provider = Some(*provider);
                return Ok(());
            }
            Event::Track(track) => {
                let form = reader
                    .form
                    .as_mut()
                    .filter(|form| form.edit == Edit::Passive)
                    .ok_or(CHANGED)?;
                form.track = PASSIVE_SOURCES
                    .iter()
                    .find(|(id, _)| id == track)
                    .map(|&(id, _)| id);
                return form
                    .track
                    .map(|_| ())
                    .ok_or("Choose Remote audio or Microphone.");
            }
            Event::Import | Event::Passive | Event::Correct(_) | Event::Delete | Event::Rename => {
                if matches!(event, Event::Import | Event::Passive) && owner.is_none() {
                    return Err(PROJECT);
                }
                if event == Event::Passive && !local_runtime(&state) {
                    return Err("Start passive capture on the runtime computer.");
                }
                return reader.change_form(&event, view, owner, window, cx);
            }
            Event::Play => {
                if view.room.as_ref().is_some_and(|room| !room.terminal()) {
                    return Err("Leave the live room before playing private audio.");
                }
                if offscreen_fixture(cx) {
                    return Err("Playback is unavailable in the offscreen viewer.");
                }
                let selected = self
                    .main_window
                    .and_then(|main| main.read(cx).ok()?.0.as_ref())
                    .unwrap_or(self)
                    .voice
                    .prefs
                    .output
                    .as_ref();
                if selected.map(|o| o.uid.as_str())
                    != ycoding_client::voice_device::preferred_output().as_deref()
                {
                    return Err(
                        "The selected speaker is unavailable. Check Voice & audio before playing this clip.",
                    );
                }
                self.stop_auditions();
                self.media_player = None;
                return reader.media.play(engineering);
            }
            _ => {}
        }
        let field = if event == Event::Analyze {
            Some(QUESTION)
        } else {
            reader.form.as_ref().and_then(Form::field)
        };
        if field.is_some_and(|id| self.inputs.get(id).is_some_and(Input::is_composing))
            || event == Event::Analyze && self.inputs.get(PATHS).is_some_and(Input::is_composing)
        {
            return Err("Finish editing before submitting.");
        }
        if reader
            .form
            .as_ref()
            .is_some_and(|form| form.edit == Edit::Passive)
            && !local_runtime(&state)
        {
            return Err("Start passive capture on the runtime computer.");
        }
        let command = reader.revise(
            &event,
            view,
            owner,
            &field.map_or_else(String::new, |id| self.field_text(id)),
            &self.field_text(PATHS),
        )?;
        if preview {
            reader.media.clear(window, cx);
        }
        if let Event::Frame(segment) | Event::Clip(segment) = &event {
            let selected = moment(review.ok_or(CHANGED)?, segment)?;
            reader.media.select(
                &state,
                &reader.place.page,
                selected,
                matches!(event, Event::Frame(_)),
            );
        }
        self.send_engineering(reader, command)
    }

    fn send_engineering(
        &mut self,
        reader: &mut Reader,
        command: Command,
    ) -> Result<(), &'static str> {
        let view = &self.state.meeting;
        let writes = command.writes();
        if let Command::Page(page) = &command {
            reader.queued = Some(page.clone());
        }
        if writes {
            reader.sent = Some(view.epoch);
        }
        let req = request(&self.state, &view.directory, command);
        if self.write(Intent::Meeting(Box::new(req))) {
            return Ok(());
        }
        reader.sent = None;
        if reader.queued.is_some() {
            reader.read_refused(self.state.meeting.engineering.reload.is_some());
        }
        reader.media.cancel();
        Err("Request not sent. Check the connection, then refresh.")
    }
}

fn preview_active(engineering: &Engineering) -> bool {
    engineering.preview.is_some()
        || matches!(engineering.pending.as_deref(), Some("frame" | "clip"))
}

fn restore_filter(reader: &Reader, inputs: &HashMap<String, Input>) {
    if let Some(input) = inputs.get(FILTER) {
        let (value, (start, length)) = reader
            .place
            .filter
            .as_ref()
            .map_or(("", (0, 0)), |(text, marks)| (text.as_str(), *marks));
        if input.set_text(value) {
            input.set_selection(start, length);
        }
    }
}
