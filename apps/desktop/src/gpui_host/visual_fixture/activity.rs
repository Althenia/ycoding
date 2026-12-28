use super::*;
use gpui::{
    KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput,
};
use std::cell::Cell;

const DRAFT: &str = "Keep this question unsent.";
const BUILD: &str = "companion-child-ses_child_build";
const DOCS: &str = "companion-child-ses_child_docs";
const RUNNING: &str = "companion-shell-sh_check";
const FINISHED: &str = "companion-shell-finished-check";
const SUITE: &str = "activity-event-shell:msg_atelier_reply_2:part_suite";
const DELEGATION: &str = "activity-event-shell:msg_atelier_reply_2:part_build";
const AUDIT: &str = "activity-event-shell:msg_atelier_reply_1:part_audit";
const MORE: &str = "more-companion-children";

struct Source {
    state: RefCell<Arc<State>>,
    unexpected: Cell<bool>,
    selected: RefCell<Vec<String>>,
}

impl Application for Source {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        match intent {
            Intent::ProjectPanel(false) if self.snapshot().project_panel => {
                Arc::make_mut(&mut self.state.borrow_mut()).project_panel = false;
            }
            Intent::LoadMeetingCapabilities(directory)
                if directory.as_deref() == Some(DIRECTORY) => {}
            Intent::ReadComposer {
                revision: 2,
                source: ui::ModelSource::Session(session),
            }
            | Intent::ReadModels {
                revision: 2,
                source: ui::ModelSource::Session(session),
            } if session == SESSION_ID => {}
            Intent::SelectSession {
                revision: 2,
                session_id,
            } if session_id == "ses_child_build" => {
                self.selected.borrow_mut().push(session_id);
            }
            Intent::ReadCompanion(request)
                if Some(&request.owner) == model::Owner::current(&self.snapshot()).as_ref() => {}
            unexpected => {
                eprintln!(
                    "Unexpected Activity request: {:?}",
                    std::mem::discriminant(&unexpected)
                );
                self.unexpected.set(true);
                return Err("Activity attempted navigation or an unexpected command");
            }
        }
        Ok(())
    }

    fn snapshot(&self) -> Arc<State> {
        self.state.borrow().clone()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.state.borrow().connection.clone(), Vec::new())
    }
    fn shutdown(&self) {}
}

fn center(id: &str, window: &Window) -> Result<(f32, f32), String> {
    let [x, y, w, h] = probe(id).ok_or_else(|| format!("Missing {id}"))?;
    let size = window.viewport_size();
    if w <= 0.
        || h <= 0.
        || x < 0.
        || y < 0.
        || x + w > f32::from(size.width)
        || y + h > f32::from(size.height)
    {
        return Err(format!("{id} outside viewport: {x},{y} {w}x{h}"));
    }
    Ok((x + w / 2., y + h / 2.))
}

fn keyboard_target(window: &mut Window, cx: &mut App) -> Result<(), String> {
    let (x, y) = center("footer-subagents", window)?;
    defer_input(
        window,
        cx,
        [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: gpui::point(px(x), px(y)),
                click_count: 1,
                ..Default::default()
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: gpui::point(px(-1.), px(-1.)),
                click_count: 1,
                ..Default::default()
            }),
        ],
    );
    Ok(())
}

fn enter(window: &mut Window, cx: &mut App) {
    window.defer(cx, |window, cx| {
        let keystroke = Keystroke::parse("enter").unwrap();
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    });
}

pub fn activity_journey(viewport: Option<&str>, output: Option<PathBuf>) -> Result<(), String> {
    let state = evidence::project();
    let source = Rc::new(Source {
        state: RefCell::new(Arc::new(state.clone())),
        unexpected: Cell::new(false),
        selected: RefCell::default(),
    });
    if let Some(dir) = &output {
        fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let mut phase = 0;
    let mut event_bounds = None;
    run_click_journey(
        viewport.or(Some("2000x1256")),
        state,
        "activity: scoped counts and native entry points",
        |desktop| desktop.atelier_view = crate::atelier::View::Canvas,
        move |desktop, window, cx| {
            if phase == 0 {
                desktop.application = source.clone();
                desktop.composer.set_text(DRAFT);
                desktop.read_composer();
            } else if !Arc::ptr_eq(&desktop.state, &source.snapshot()) {
                desktop.refresh(window, cx);
                window.refresh();
                return None;
            }
            let state = &desktop.state;
            if source.unexpected.get()
                || state.page != Page::Chat
                || state.team != Read::Unavailable
                || state.chat.selected_session.as_deref() != Some(SESSION_ID)
                || state.chat.session.as_ref().map(|row| row.id.as_str()) != Some(SESSION_ID)
                || desktop.composer.text() != DRAFT
                || desktop.draft.text() != DRAFT
            {
                return Some(Err(format!(
                    "Activity phase {phase} changed Chat scope, read Team, lost the draft or sent a command"
                )));
            }
            let mut tick = || -> Result<bool, String> {
                if phase == 20 {
                    if source.selected.borrow().as_slice() != ["ses_child_build"] {
                        return Err("Expected one navigation to the child owner".into());
                    }
                    return Ok(true);
                }
                let opened = matches!(phase, 1 | 2 | 5 | 6 | 8..=16 | 18..=19);
                if state.project_panel != (phase == 0)
                    || probe("reading-project").is_some() != (phase == 0)
                    || opened != desktop.companion.state.open
                    || opened != probe("companion").is_some()
                {
                    return Err("Project and Companion did not switch exclusively".into());
                }
                if matches!(phase, 2 | 6 | 12) {
                    if desktop.companion.state.tab != model::Tab::Context {
                        return Err("Context did not become the last selected tab".into());
                    }
                } else if opened {
                    if desktop.companion.state.tab != model::Tab::Activity {
                        return Err("Expected Activity, not another companion tab".into());
                    }
                    center("companion-activity-heading", window)?;
                }
                if phase == 1 || (13..=15).contains(&phase) {
                    let header = probe("workbench-inspector-bar").ok_or("Missing title bar")?;
                    let tabs = probe("companion-tabs").ok_or("Missing panel navigation")?;
                    let chats = probe("activity-side-chats").ok_or("Missing Side chats")?;
                    let body = probe("companion-tab-content").ok_or("Missing Activity list")?;
                    let heights = [
                        tabs[1] - header[1],
                        body[1] - tabs[1],
                        chats[1] - body[1],
                        chats[3],
                    ];
                    if heights != [64., 41., 17., 42.] {
                        return Err(format!("Activity title, tabs, inset, row: {heights:?}"));
                    }
                    let mut bottom = 0.;
                    for id in [
                        "activity-side-chats",
                        "activity-recent",
                        SUITE,
                        DELEGATION,
                        "activity-background",
                    ] {
                        center(id, window)?;
                        let [_, top, _, height] = probe(id).unwrap();
                        if top < bottom - 1. {
                            return Err(format!("{id} overlapped or reordered in Activity"));
                        }
                        bottom = top + height;
                    }
                    let bounds = [probe(SUITE), probe(DELEGATION)];
                    if phase == 13 {
                        event_bounds = Some(bounds);
                    } else if phase > 13 && event_bounds != Some(bounds) {
                        return Err(format!(
                            "Activity rows moved during reconnect: {event_bounds:?} → {bounds:?}"
                        ));
                    }
                    if probe("activity-event-shell:msg_atelier_reply_2:part_bundle").is_some()
                        || probe("activity-event-msg_atelier_reply_2").is_some()
                        || probe("companion-reconnecting").is_some() != (phase == 14)
                    {
                        return Err("Unsettled output or wrong reconnect state in Activity".into());
                    }
                }
                let (visible, absent): (&[&str], &[&str]) = match phase {
                    0 => (
                        &["project-current", "footer-subagents-2", "footer-shells-1"],
                        &[],
                    ),
                    1 => (&[BUILD, DOCS, RUNNING, FINISHED], &[MORE]),
                    3 | 4 | 7 => (&["footer-subagents-7", "footer-shells-1+"], &[]),
                    5 | 8 => (
                        &[
                            BUILD,
                            RUNNING,
                            FINISHED,
                            MORE,
                            "footer-subagents-7",
                            "footer-shells-1+",
                        ],
                        &[DOCS],
                    ),
                    9 => (
                        &[BUILD, MORE, "footer-subagents-7"],
                        &[RUNNING, FINISHED, "footer-shells"],
                    ),
                    10 => (&["footer-subagents-0"], &[BUILD, MORE, "footer-shells"]),
                    11 => (
                        &["footer-subagents-0", "footer-shells-0"],
                        &[BUILD, MORE, RUNNING, "footer-activity"],
                    ),
                    12 | 13 => (
                        &["footer-activity"],
                        &["footer-subagents", "footer-shells", BUILD, RUNNING],
                    ),
                    _ => (&[], &[]),
                };
                for id in visible {
                    center(id, window)?;
                }
                if let Some(id) = absent.iter().find(|id| probe(id).is_some()) {
                    return Err(format!("Unexpected {id}"));
                }
                if let Some(dir) = &output
                    && let Some(name) = match phase {
                        0 => Some("project-panel"),
                        1 => Some("activity-open"),
                        5 => Some("activity-truncated"),
                        11 => Some("activity-empty"),
                        13 => Some("activity-loading"),
                        14 => Some("activity-reconnecting"),
                        15 => Some("activity-reconnected"),
                        16 => Some("activity-expanded"),
                        17 => Some("activity-turn"),
                        _ => None,
                    }
                {
                    window
                        .render_to_image()
                        .map_err(|e| e.to_string())?
                        .save(dir.join(format!("{name}.png")))
                        .map_err(|e| e.to_string())?;
                }
                let target = match phase {
                    0 => "project-panel-activity",
                    1 | 5 => "companion-tab-Context",
                    3 => {
                        keyboard_target(window, cx)?;
                        return Ok(false);
                    }
                    4 => {
                        enter(window, cx);
                        return Ok(false);
                    }
                    6 => "companion-close",
                    7 => "footer-shells",
                    11 => {
                        let mut next = source.state.borrow_mut();
                        Arc::make_mut(&mut next)
                            .companion
                            .as_mut()
                            .ok_or("Missing companion")?
                            .activity = Read::Loading;
                        "companion-tab-Context"
                    }
                    12 => "footer-activity",
                    13 => {
                        let mut next = source.state.borrow_mut();
                        Arc::make_mut(&mut next).connection.phase =
                            ui::ConnectionPhase::Reconnecting;
                        return Ok(false);
                    }
                    14 => {
                        let mut next = source.state.borrow_mut();
                        let next = Arc::make_mut(&mut next);
                        next.connection.generation += 1;
                        next.connection.phase = ui::ConnectionPhase::Ready {
                            revision: 2,
                            version: "synthetic fixture".into(),
                            pid: 101,
                        };
                        let Read::Ready(rows) = &mut next.chat.transcript else {
                            return Err("Missing transcript".into());
                        };
                        rows.revision = 2;
                        for preview in &mut next.chat.image_previews {
                            preview.revision = 2;
                        }
                        let owner = model::Owner::current(next).ok_or("Missing owner")?;
                        let panel = next.companion.as_mut().ok_or("Missing companion")?;
                        panel.rebind_owner(owner);
                        panel.activity = evidence::project().companion.unwrap().activity;
                        return Ok(false);
                    }
                    15 => "activity-more-events",
                    16 => {
                        let mut bottom = 0.;
                        for id in [
                            SUITE,
                            DELEGATION,
                            "activity-event-shell:msg_atelier_reply_2:part_read",
                            "activity-event-msg_atelier_prompt_2",
                            "activity-event-msg_atelier_reply_1",
                            AUDIT,
                            "activity-event-msg_atelier_prompt_1",
                        ] {
                            let [_, top, _, height] =
                                probe(id).ok_or_else(|| format!("Missing {id}"))?;
                            if top < bottom || (bottom > 0. && top - bottom > 13.) {
                                return Err(format!(
                                    "Duplicate or out-of-order Activity row at {id}"
                                ));
                            }
                            bottom = top + height;
                        }
                        AUDIT
                    }
                    17 => {
                        if desktop.atelier_view != crate::atelier::View::Focus {
                            return Err("The selected action did not open Focus".into());
                        }
                        let (_, y) = center("focus-prompt-msg_atelier_prompt_1", window)?;
                        let [_, top, _, height] =
                            probe("transcript-scroll").ok_or("Missing Focus transcript")?;
                        if !(top..top + height).contains(&y) {
                            return Err("Activity opened the wrong prompt".into());
                        }
                        "footer-subagents"
                    }
                    18 => BUILD,
                    19 => "open-companion-child-ses_child_build",
                    2 | 8..=10 => {
                        let mut next = source.state.borrow_mut();
                        let snapshot = Arc::make_mut(&mut next)
                            .companion
                            .as_mut()
                            .ok_or("Missing companion")?;
                        let Read::Ready(activity) = &mut snapshot.activity else {
                            return Err("Expected activity".into());
                        };
                        match phase {
                            2 => {
                                activity.children.truncate(1);
                                activity.total = 14;
                                activity.active_total = 7;
                                activity.subagent_next = Some("next".into());
                            }
                            8 => activity.shells.clear(),
                            9 => {
                                activity.children.clear();
                                activity.total = 0;
                                activity.active_total = 0;
                                activity.subagent_next = None;
                                activity.unattributed_shell_count = 1;
                            }
                            _ => activity.unattributed_shell_count = 0,
                        }
                        if phase != 2 {
                            return Ok(false);
                        }
                        "companion-close"
                    }
                    _ => unreachable!(),
                };
                let (x, y) = center(target, window)?;
                click_at(window, cx, x, y);
                Ok(false)
            };
            match tick() {
                Ok(false) => {
                    phase += 1;
                    None
                }
                Ok(true) => Some(Ok(())),
                Err(error) => Some(Err(format!("Activity phase {phase}: {error}"))),
            }
        },
    )
}
