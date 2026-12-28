use super::*;
use crate::{atelier::View, workspace::transcript_paging::Page as Snapshot};
use futures_util::FutureExt;
use serde_json::{Value, json};
use ycoding_client::transcript::Place;

const DRAFT: &str = "Keep 🧪 this question editable";
const CURSOR: &str = "before-previous";
const EVENT: &str = "shell:step-3:part-3";
const CHIP: &str = "focus-tool-step-3-part-3-chip";
const OUTPUT: &str = "focus-tool-step-3-part-3-output";

fn response(session: &str, seq: u64, before: &str, messages: Vec<Value>) -> Value {
    json!({
        "sourceEpoch": "history-fixture", "session": {"id": session},
        "watermark": {"type": "log.synced", "aggregateID":session, "seq": seq},
        "before": before, "messages": messages,
    })
}

fn parse(session: &str, value: &Value) -> Result<Snapshot, String> {
    let mut page = Snapshot::parse(value, session).map_err(|error| error.to_string())?;
    page.origin =
        Some(url::Url::parse("https://history.invalid/").map_err(|error| error.to_string())?);
    Ok(page)
}

fn page(session: &str, seq: u64, before: &str, messages: Vec<Value>) -> Result<Snapshot, String> {
    parse(session, &response(session, seq, before, messages))
}

fn prompt(id: &str, created: u64) -> Value {
    json!({"id": id, "type":"user", "time":{"created":created}, "text":format!("Review the {id} page boundaries.")})
}

fn step(index: u64, seq: u64) -> Value {
    let created = 100 + index * 10;
    let tool = |part: u64| {
        let output = if index == 4 || index == 18 {
            format!("update {seq}\n{}", "recorded boundary\n".repeat(600))
        } else {
            format!("Checked boundary {part}.")
        };
        json!({
            "id":format!("part-{part}"), "type":"tool", "name":"shell",
            "time":{"created":created, "ran":created+1, "completed":created+2},
            "state":{"status":"completed", "input":{"command":"bun test"},
                "structured":{"exit":0}, "content":[{"type":"text", "text":output}]}
        })
    };
    let mut content = vec![tool(index)];
    let mut time = json!({"created":created});
    if index == 20 {
        content.push(tool(21));
        content.push(json!({"type":"text", "text":format!("Update {seq}\n{}", "Inspecting the next batch.\n".repeat((seq as usize % 4 + 1) * 24))}));
    } else {
        time["completed"] = json!(created + 3);
    }
    json!({"id":format!("step-{index}"),"type":"assistant","agent":"Worker", "time":time, "content":content})
}

fn initial() -> Result<State, String> {
    let mut state = State::default();
    state.chat.session = Some(ui::SessionRow {
        id: SESSION_ID.into(),
        title: SESSION_TITLE.into(),
        directory: Some(DIRECTORY.into()),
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
    let mut messages = vec![prompt("previous", 90), step(0, 1), prompt("current", 105)];
    messages.extend((1..=20).map(|i| step(i, 1)));
    install(&mut state, page(SESSION_ID, 1, CURSOR, messages)?, 1, 0)?;
    Ok(state)
}

fn rolling(current: &Snapshot, seq: u64, prepended: bool) -> Result<Snapshot, String> {
    let first = if seq.is_multiple_of(2) { 15 } else { 18 };
    let mut head = response(
        SESSION_ID,
        seq,
        "rolling-head",
        (first..=20).map(|i| step(i, seq)).collect(),
    );
    let mut prefix = vec![prompt("previous", 90), step(0, seq), prompt("current", 105)];
    let cursor = if prepended {
        prefix.insert(0, prompt("oldest", 10));
        "before-oldest"
    } else {
        CURSOR
    };
    prefix.extend((1..9).map(|i| step(i, seq)));
    let mut pages = [
        (
            "rolling-head",
            response(
                SESSION_ID,
                seq,
                "middle",
                (9..first).map(|i| step(i, seq)).collect(),
            ),
        ),
        ("middle", response(SESSION_ID, seq, cursor, prefix)),
    ]
    .into_iter();
    let coverage = current.coverage().ok_or("Missing resident coverage")?;
    coverage
        .recover(&mut head, |requested| {
            std::future::ready(match pages.next() {
                Some((expected, response)) if expected == requested => Ok(response),
                _ => Err(workspace::WorkspaceError::Read("Unexpected history cursor")),
            })
        })
        .now_or_never()
        .ok_or("Synthetic history fetch stalled")?
        .map_err(|e| e.to_string())?;
    if pages.next().is_some() || head["before"] != cursor {
        return Err("Revalidation stopped before reaching the oldest resident message".into());
    }
    parse(SESSION_ID, &head)
}

pub(super) fn install(
    state: &mut State,
    page: Snapshot,
    revision: u64,
    prepend: u64,
) -> Result<(), String> {
    let projection = workspace::Workspace::project_transcript(page).map_err(|e| e.to_string())?;
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision,
        version: "fixture".into(),
        pid: 101,
    };
    state.chat.selected_session = Some(projection.page.session.clone());
    state
        .chat
        .session
        .as_mut()
        .ok_or("Missing fixture Session")?
        .id
        .clone_from(&projection.page.session);
    state.chat.transcript_pages = Some(ui::TranscriptPages {
        revision,
        generation: state.connection.generation,
        page: projection.page,
        loading: false,
        error: None,
        prepend,
        reading: Default::default(),
    });
    state.chat.transcript = Read::Ready(ui::AtRevision {
        revision,
        value: projection
            .messages
            .into_iter()
            .map(crate::application::ui_transcript_message)
            .collect(),
    });
    Ok(())
}

struct Stream {
    state: RefCell<Arc<State>>,
    reads: RefCell<Vec<(u64, String, Place)>>,
    mutated: std::cell::Cell<bool>,
}

impl Application for Stream {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        match intent {
            Intent::MoreTranscript {
                revision,
                session_id,
                place,
            } => self.reads.borrow_mut().push((revision, session_id, place)),
            Intent::ReadTranscript {
                revision,
                session_id,
                message,
            } if self
                .state
                .borrow()
                .chat
                .transcript_pages
                .as_ref()
                .is_some_and(|history| {
                    history.revision == revision
                        && history.page.session == session_id
                        && message.as_deref().is_none_or(|id| history.page.holds(id))
                }) => {}
            Intent::WatchEditor(_)
            | Intent::ReadComposer { .. }
            | Intent::ReadModels { .. }
            | Intent::LoadMeetingCapabilities(_)
            | Intent::ReadCompanion(_) => {}
            _ => {
                self.mutated.set(true);
                return Err("Unexpected intent while reading history");
            }
        }
        Ok(())
    }

    fn snapshot(&self) -> Arc<State> {
        self.state.borrow().clone()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<Value>) {
        (self.state.borrow().connection.clone(), Vec::new())
    }
    fn shutdown(&self) {}
}

enum Update {
    Roll,
    Disconnect,
    Recover,
    Older,
    Compact,
    OtherSession,
}

impl Stream {
    fn publish(
        &self,
        update: Update,
        desktop: &mut Desktop,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), String> {
        let mut state = self.snapshot();
        let data = Arc::make_mut(&mut state);
        let history = data
            .chat
            .transcript_pages
            .as_ref()
            .ok_or("Missing resident history")?;
        let current = &history.page;
        let seq = current.watermark.ok_or("Missing watermark")? + 1;
        let mut revision = history.revision;
        let mut prepend = history.prepend;
        let next = match update {
            Update::Roll | Update::Recover => {
                if matches!(update, Update::Recover) {
                    revision += 1;
                }
                Some(rolling(current, seq, prepend > 0)?)
            }
            Update::Disconnect => {
                data.connection.phase = ui::ConnectionPhase::Reconnecting;
                None
            }
            Update::Older => {
                if self.reads.borrow().as_slice()
                    != [(
                        revision,
                        SESSION_ID.to_owned(),
                        Place::Before(CURSOR.into()),
                    )]
                {
                    return Err(
                        "Pull did not send exactly the retained revision, Session and cursor"
                            .into(),
                    );
                }
                prepend += 1;
                let older = page(
                    SESSION_ID,
                    seq - 1,
                    "before-oldest",
                    vec![prompt("oldest", 10)],
                )?;
                let loaded = current.older(older).map_err(|e| e.to_string())?;
                install(data, loaded, revision, prepend)?;
                None
            }
            Update::Compact => {
                let mut messages = current.messages.to_vec();
                messages.push(json!({"id":"compacted", "type":"compaction", "jobID":"cmp_1", "status":"completed", "boundary":{"messageID":"step-10"}, "time":{"created":330}}));
                messages.push(json!({"id":"compacting", "type":"compaction", "jobID":"cmp_2", "status":"running", "boundary":{"messageID":"step-20"}, "time":{"created":331}}));
                Some(page(SESSION_ID, seq, "before-oldest", messages)?)
            }
            Update::OtherSession => {
                if Snapshot::refresh(
                    Some(current),
                    page(SESSION_ID, 1, CURSOR, vec![prompt("previous", 90)])?,
                    None,
                )
                .is_ok()
                {
                    return Err("Stale history was accepted".into());
                }
                Some(page(
                    "ses_other",
                    1,
                    "other-before",
                    vec![prompt("foreign", 360)],
                )?)
            }
        };
        if let Some(next) = next {
            let refreshed = Snapshot::refresh(
                data.chat.transcript_pages.as_ref().map(|pages| &pages.page),
                next,
                None,
            )
            .map_err(|e| e.to_string())?;
            install(data, refreshed, revision, prepend)?;
        }
        self.state.replace(state);
        if !desktop.refresh(window, cx) {
            return Err("Desktop ignored a changed history snapshot".into());
        }
        desktop.update_inputs();
        window.refresh();
        Ok(())
    }
}

fn rect(key: &str) -> Result<[f32; 4], String> {
    probe(key)
        .filter(|[_, _, w, h]| *w > 0. && *h > 0.)
        .ok_or_else(|| format!("Missing rendered {key}"))
}

fn click(key: &str, window: &mut Window, cx: &mut App) -> Result<(), String> {
    let [x, y, w, h] = rect(key)?;
    click_at(window, cx, x + w / 2., y + h / 2.);
    Ok(())
}

fn enter(window: &mut Window, cx: &mut App) {
    window.defer(cx, |window, cx| {
        let keystroke = gpui::Keystroke::parse("enter").unwrap();
        window.dispatch_event(
            gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
            cx,
        );
    });
}

fn anchor(desktop: &Desktop) -> (&ScrollHandle, &'static str) {
    match desktop.atelier_view {
        View::Canvas => (&desktop.atelier_scroll, "attempt-part-3"),
        View::Focus => (&desktop.scroll, CHIP),
        View::Timeline => (
            &desktop.atelier_timeline_scroll,
            "atelier-event-shell:step-3:part-3",
        ),
    }
}

fn detach(desktop: &Desktop, window: &mut Window) -> Result<(), String> {
    let (scroll, key) = anchor(desktop);
    let mut offset = scroll.offset();
    offset.y += scroll.bounds().top() + px(64.) - px(rect(key)?[1]);
    scroll.set_offset(offset);
    window.refresh();
    Ok(())
}

struct Reading {
    focus: FocusHandle,
    offset: gpui::Point<gpui::Pixels>,
    y: f32,
}

impl Reading {
    fn measure(desktop: &Desktop, window: &Window, cx: &App) -> Result<Self, String> {
        let (scroll, key) = anchor(desktop);
        let [_, top, _, height] = rect(key)?;
        let y = top - f32::from(scroll.bounds().top());
        let offset = scroll.offset();
        if y < 0.
            || y + height > f32::from(scroll.bounds().size.height)
            || offset.y + scroll.max_offset().y <= px(24.)
        {
            return Err(format!(
                "{key} not visible and detached: y={y:.2}, offset={offset:?}, max={:?}",
                scroll.max_offset()
            ));
        }
        let focus = window
            .focused(cx)
            .ok_or_else(|| format!("No keyboard focus at {key}"))?;
        Ok(Self { focus, offset, y })
    }

    fn check(
        &self,
        desktop: &Desktop,
        window: &Window,
        cx: &App,
        stage: &str,
    ) -> Result<(), String> {
        let after = Self::measure(desktop, window, cx)?;
        let same = self.focus == after.focus;
        println!(
            "history {} {stage}: focus={} offset={:?}->{:?} anchor={:.2}->{:.2}pt",
            desktop.atelier_view.label(),
            if same { "same" } else { "changed" },
            self.offset,
            after.offset,
            self.y,
            after.y
        );
        if !same || self.offset != after.offset || (self.y - after.y).abs() > 1. {
            return Err(format!("Detached reader moved during {stage}"));
        }
        Ok(())
    }
}

fn resident(desktop: &Desktop, expected_zoom: u8) -> Result<(), String> {
    let messages = view::displayable(&desktop.state.chat.transcript, &desktop.state.connection)
        .ok_or("Missing retained transcript")?;
    let units = crate::atelier::units(
        messages,
        desktop
            .state
            .chat
            .session
            .as_ref()
            .is_some_and(|row| row.running),
    );
    let current = units.last().ok_or("Missing running unit")?;
    if current.id != "current"
        || current.steps != 20
        || current.tools != 21
        || current.status != crate::atelier::Status::Running
    {
        return Err(format!(
            "Running prompt changed to {} steps / {} tools",
            current.steps, current.tools
        ));
    }
    let history = desktop
        .state
        .chat
        .transcript_pages
        .as_ref()
        .ok_or("No transcript page")?;
    let seq = history.page.watermark.ok_or("No watermark")?;
    for id in ["step-4", "step-18"] {
        let part = messages
            .iter()
            .find(|message| message.id == id)
            .and_then(|message| message.parts.first());
        let Some(ui::MessagePart::Tool { content, .. }) = part else {
            return Err(format!("Lost earlier tool in {id}"));
        };
        if !content
            .first()
            .is_some_and(|text| text.len() > 10000 && text.starts_with(&format!("update {seq}\n")))
        {
            return Err(format!(
                "Stale or missing large update in {id} at watermark {seq}"
            ));
        }
    }
    for prompt in ["previous", "current"]
        .into_iter()
        .chain((history.prepend > 0).then_some("oldest"))
    {
        let key = match desktop.atelier_view {
            View::Canvas => format!("atelier-sheet-prompt:{prompt}"),
            View::Focus => format!("focus-prompt-{prompt}"),
            View::Timeline => format!("atelier-event-prompt:{prompt}"),
        };
        rect(&key)?;
    }
    for part in 0..=21 {
        let step = part.min(20);
        let key = match desktop.atelier_view {
            View::Canvas => format!("attempt-part-{part}"),
            View::Focus => format!("focus-tool-step-{step}-part-{part}-chip"),
            View::Timeline => format!("atelier-event-shell:step-{step}:part-{part}"),
        };
        rect(&key)?;
    }
    if desktop.atelier_zoom != expected_zoom || desktop.evidence.picks.as_slice() != [EVENT] {
        return Err("Board zoom or explicit comparison pick was lost".into());
    }
    match desktop.atelier_view {
        View::Canvas => {
            rect("board-clear")?;
        }
        View::Focus => {
            rect(OUTPUT)?;
        }
        View::Timeline => {
            rect("reading-inspector")?;
            rect("selected-part-3")?;
            if !matches!(&desktop.reading.selection,Some(reading::EventKey::Attempt(key)) if key == EVENT)
            {
                return Err("Inspector lost the selected event".into());
            }
        }
    }
    Ok(())
}

fn positions(desktop: &Desktop) -> Vec<Option<[f32; 4]>> {
    let Read::Ready(messages) = &desktop.state.chat.transcript else {
        return Vec::new();
    };
    messages
        .value
        .iter()
        .flat_map(|message| {
            ["prompt", "reply"].map(|kind| probe(&format!("focus-{kind}-{}", message.id)))
        })
        .chain(["transcript-scroll", CHIP, OUTPUT].map(probe))
        .collect()
}

pub fn history_journey(viewport: Option<&str>, output: Option<PathBuf>) -> Result<(), String> {
    let state = initial()?;
    let stream = Rc::new(Stream {
        state: RefCell::new(Arc::new(state.clone())),
        reads: RefCell::default(),
        mutated: std::cell::Cell::new(false),
    });
    if let Some(dir) = &output {
        fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let mut phase = 0;
    let mut before = None;
    let mut prior_y = 0.;
    let mut before_compaction = Vec::new();
    let mut settling_timeline = false;
    let mut opening_panels = false;
    run_click_journey(
        viewport,
        state,
        "history: retained 20 steps / 21 tools",
        |desktop| {
            MIRROR_COMPOSER.set(false);
            desktop.atelier_view = View::Canvas;
        },
        move |desktop, window, cx| {
            if std::mem::take(&mut settling_timeline) {
                window.refresh();
                return None;
            }
            let size = window.viewport_size();
            let has_zoom = crate::atelier::columns(f32::from(size.width)).wired()
                && f32::from(size.height) >= 640.;
            let expected_zoom = if has_zoom { 85 } else { 100 };
            let mut tick = || -> Result<bool, String> {
                let capture = |window: &mut Window, name: &str| -> Result<(), String> {
                    if let Some(dir) = &output {
                        window
                            .render_to_image()
                            .map_err(|e| e.to_string())?
                            .save(dir.join(format!("{name}.png")))
                            .map_err(|e| e.to_string())?;
                    }
                    Ok(())
                };
                if stream.mutated.get() {
                    return Err("Reading history sent an unexpected intent".into());
                }
                if phase > 0
                    && phase <= 31
                    && (desktop.composer.text() != DRAFT
                        || desktop.draft.text() != DRAFT
                        || desktop.composer.selection() != (5, 2))
                {
                    return Err("Draft or UTF-16 selection changed".into());
                }
                match phase {
                    0 => {
                        desktop.application = stream.clone();
                        if !desktop.composer.set_text(DRAFT)
                            || !desktop.composer.set_selection(5, 2)
                        {
                            return Err("Cannot edit draft".into());
                        }
                        desktop.read_composer();
                        if has_zoom {
                            click("atelier-zoom-out", window, cx)?;
                        } else if probe("atelier-zoom").is_some()
                            || probe("atelier-minimap").is_some()
                        {
                            return Err(
                                "Wide-only minimap or zoom rendered below the wide Board threshold"
                                    .into(),
                            );
                        }
                    }
                    1 => click("board-shells", window, cx)?,
                    2 | 9 | 23 => detach(desktop, window)?,
                    3 => click("pick-part-3", window, cx)?,
                    4 | 13 | 25 => {
                        resident(desktop, expected_zoom)?;
                        before = Some(Reading::measure(desktop, window, cx)?);
                        stream.publish(Update::Roll, desktop, window, cx)?;
                    }
                    5 | 14 | 26 => {
                        resident(desktop, expected_zoom)?;
                        before
                            .as_ref()
                            .ok_or("Missing baseline")?
                            .check(desktop, window, cx, "roll")?;
                        stream.publish(Update::Disconnect, desktop, window, cx)?;
                    }
                    6 | 15 | 27 => {
                        resident(desktop, expected_zoom)?;
                        before.as_ref().ok_or("Missing baseline")?.check(
                            desktop,
                            window,
                            cx,
                            "reconnecting",
                        )?;
                        stream.publish(Update::Recover, desktop, window, cx)?;
                    }
                    7 | 16 | 28 => {
                        resident(desktop, expected_zoom)?;
                        before.take().ok_or("Missing baseline")?.check(
                            desktop,
                            window,
                            cx,
                            "recovered",
                        )?;
                        match phase {
                            7 => {
                                capture(window, "board-recovered")?;
                                click("atelier-view-Focus", window, cx)?;
                            }
                            16 => {
                                capture(window, "focus-recovered")?;
                                desktop.scroll.set_offset(gpui::point(px(0.), px(0.)));
                                window.refresh();
                            }
                            _ => {
                                let inspector = rect("reading-inspector")?;
                                let expected = if f32::from(size.width) < 1200. {
                                    320.
                                } else {
                                    506.
                                };
                                if (inspector[2] - expected).abs() > 1. {
                                    return Err(format!(
                                        "Unexpected reading-inspector width: {inspector:?} vs {expected}"
                                    ));
                                }
                                for id in [
                                    "evidence-panel",
                                    "evidence-close",
                                    "evidence-expand",
                                    "attach-attempt",
                                    "timeline-latest",
                                    "atelier-timeline-stack",
                                    "composer-dock",
                                ] {
                                    let r = rect(id)?;
                                    if r[0] + r[2] > inspector[0] + 1. {
                                        return Err(format!(
                                            "{id} clipped by reading-inspector: {r:?} vs {inspector:?}"
                                        ));
                                    }
                                }
                                println!(
                                    "timeline-recovered: inspector={inspector:?} panel={:?} latest={:?} stack={:?}",
                                    probe("evidence-panel"),
                                    probe("timeline-latest"),
                                    probe("atelier-timeline-stack")
                                );
                                capture(window, "timeline-recovered")?;
                                click("reading-close-right", window, cx)?;
                            }
                        }
                    }
                    8 => {
                        if desktop.atelier_view != View::Focus
                            || !desktop.atelier_tab().is_focused(window)
                        {
                            return Err("Focus tab did not take focus".into());
                        }
                    }
                    10 => click(CHIP, window, cx)?,
                    11 => {
                        rect(OUTPUT)?;
                        enter(window, cx);
                    }
                    12 => {
                        if probe(OUTPUT).is_some() {
                            return Err("Enter did not collapse the focused tool".into());
                        }
                        enter(window, cx);
                    }
                    17 => {
                        if !stream.reads.borrow().is_empty() {
                            return Err("Older history was requested without activation".into());
                        }
                        if probe("more-transcript").is_some() || probe("first-transcript").is_some()
                        {
                            return Err("Focus still presents history buttons".into());
                        }
                        prior_y = rect("focus-prompt-previous")?[1];
                        paging::pull(&desktop.scroll, window, cx);
                    }
                    18 => stream.publish(Update::Older, desktop, window, cx)?,
                    19 => {
                        if !desktop
                            .state
                            .chat
                            .transcript_pages
                            .as_ref()
                            .is_some_and(|history| {
                                history.prepend == 1
                                    && history.page.before.as_deref() == Some("before-oldest")
                            })
                        {
                            return Err("Older page did not advance the cursor".into());
                        }
                    }
                    20 => {
                        rect("focus-prompt-oldest")?;
                        let after = rect("focus-prompt-previous")?[1];
                        println!("history Focus prepend: {prior_y:.2}->{after:.2}pt");
                        if (after - prior_y).abs() > 1. {
                            return Err("Loading older messages moved the reading anchor".into());
                        }
                        capture(window, "focus-prepended")?;
                        click("atelier-view-Timeline", window, cx)?;
                    }
                    21 => {
                        if !opening_panels {
                            if desktop.atelier_view != View::Timeline
                                || !desktop.atelier_tab().is_focused(window)
                            {
                                return Err("Timeline tab did not take focus".into());
                            }
                            if f32::from(size.width) < 1200. {
                                if probe("reading-toggle-changes").is_some() {
                                    return Err(
                                        "Inline panel toggle rendered below 1200pt width".into()
                                    );
                                }
                                click("reading-panels", window, cx)?;
                                opening_panels = true;
                                return Ok(false);
                            }
                        } else {
                            rect("reading-panel-menu")?;
                            opening_panels = false;
                        }
                        click("reading-toggle-changes", window, cx)?;
                    }
                    22 => {
                        rect("reading-inspector")?;
                    }
                    24 => {
                        let [x, y, w, h] = rect(anchor(desktop).1)?;
                        let right = probe("reading-inspector")
                            .map_or(x + w, |[rx, _, _, _]| (x + w).min(rx));
                        if right - x < 24. {
                            return Err(format!(
                                "Timeline anchor occluded by reading-inspector: [{x},{y},{w},{h}] vs right={right}"
                            ));
                        }
                        click_at(window, cx, (x + right) / 2., y + h / 2.);
                        settling_timeline = true;
                    }
                    29 => click("atelier-view-Focus", window, cx)?,
                    30 => {
                        before_compaction = positions(desktop);
                        if before_compaction.iter().all(Option::is_none) {
                            return Err("Focus shows none of the loaded history".into());
                        }
                        stream.publish(Update::Compact, desktop, window, cx)?;
                    }
                    31 => {
                        capture(window, "compacted")?;
                        let after = positions(desktop);
                        if after != before_compaction {
                            return Err(format!(
                                "Compaction moved the conversation: {before_compaction:?} -> {after:?}"
                            ));
                        }
                        if desktop
                            .state
                            .chat
                            .transcript_pages
                            .as_ref()
                            .and_then(|history| history.page.before.as_deref())
                            != Some("before-oldest")
                        {
                            return Err("Compaction ended access to older history".into());
                        }
                        stream.publish(Update::OtherSession, desktop, window, cx)?;
                    }
                    32 => {
                        rect("focus-prompt-foreign")?;
                        if probe("focus-prompt-current").is_some()
                            || !desktop.composer.text().is_empty()
                            || !desktop.evidence.picks.is_empty()
                            || stream.reads.borrow().len() != 1
                        {
                            return Err("Foreign Session inherited history, draft, selection, or an unexpected read".into());
                        }
                        click("atelier-view-Board", window, cx)?;
                    }
                    33 => {
                        rect("atelier-sheet-prompt:foreign")?;
                        if probe("atelier-sheet-prompt:current").is_some()
                            || probe("attempt-part-3").is_some()
                        {
                            return Err("Board resurrected an earlier Session".into());
                        }
                        click("atelier-view-Timeline", window, cx)?;
                    }
                    34 => {
                        rect("atelier-event-prompt:foreign")?;
                        if probe("atelier-event-prompt:current").is_some()
                            || probe("selected-part-3").is_some()
                            || desktop.reading.selection.is_some()
                        {
                            return Err("Timeline resurrected an earlier Session selection".into());
                        }
                        return Ok(true);
                    }
                    _ => return Err("Invalid history phase".into()),
                }
                Ok(false)
            };
            match tick() {
                Ok(true) => Some(Ok(())),
                Ok(false) => {
                    if !opening_panels {
                        phase += 1;
                    }
                    None
                }
                Err(error) => Some(Err(format!("History phase {phase}: {error}"))),
            }
        },
    )
}
