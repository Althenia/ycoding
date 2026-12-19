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
const MORE: &str = "more-companion-children";

struct Source {
    state: RefCell<Arc<State>>,
    unexpected: Cell<bool>,
}

impl Application for Source {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        match intent {
            Intent::ProjectPanel(false) if self.snapshot().project_panel => {
                Arc::make_mut(&mut self.state.borrow_mut()).project_panel = false;
            }
            Intent::LoadMeetingCapabilities(_) => {}
            Intent::ReadCompanion(request)
                if Some(&request.owner) == model::Owner::current(&self.snapshot()).as_ref() => {}
            _ => {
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
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: gpui::point(px(x), px(y)),
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: gpui::point(px(-1.), px(-1.)),
            click_count: 1,
            ..Default::default()
        }),
        cx,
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
    });
    if let Some(dir) = &output {
        fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let mut phase = 0;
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
                let opened = matches!(phase, 1 | 2 | 5 | 6 | 8..=13);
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
                    13 => return Ok(true),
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
