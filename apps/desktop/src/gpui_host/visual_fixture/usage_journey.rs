use super::*;
use crate::usage::{self, Control, IncidentDetail, View};
use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
use objc2::{class, msg_send, runtime::AnyObject};
use serde_json::Value;
use std::ffi::CString;

struct UsageFixture {
    state: RefCell<Arc<State>>,
    fixture: Value,
    actions: RefCell<Vec<Control>>,
    cleared: RefCell<bool>,
}

impl Application for UsageFixture {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        let mut state = self.state.borrow_mut();
        let state = Arc::make_mut(&mut state);
        match intent {
            Intent::Show(Page::Usage) => state.page = Page::Usage,
            Intent::Usage(action) => {
                self.actions.borrow_mut().push(action.clone());
                match &action {
                    Control::AskClear(target) | Control::ConfirmClear(target) => {
                        let Read::Ready(report) = &state.usage else {
                            return Err("fixture has no guidance report");
                        };
                        let Some(clear) = report
                            .value
                            .guidance_clear
                            .as_ref()
                            .filter(|clear| &clear.target == target)
                        else {
                            return Err("fixture rejected a mismatched model");
                        };
                        if matches!(action, Control::AskClear(_)) {
                            state.usage_clear_confirm = Some(clear.clone());
                        } else if state.usage_clear_confirm.as_ref() == Some(clear) {
                            state.usage_clear_confirm = None;
                            *self.cleared.borrow_mut() = true;
                        } else {
                            return Err("fixture rejected an unconfirmed clear");
                        }
                    }
                    Control::CancelClear => state.usage_clear_confirm = None,
                    _ => state.usage_query.change(action, None)?,
                }
                state.usage = Read::Ready(ui::AtRevision {
                    revision: 1,
                    value: usage::appkit_incident_fixture(
                        &state.usage_query,
                        &self.fixture,
                        *self.cleared.borrow(),
                    ),
                });
            }
            _ => {}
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

fn click(name: &str, window: &mut Window, cx: &mut App) -> Option<()> {
    let [left, top, width, height] =
        GEOMETRY.with(|geometry| geometry.borrow().as_ref()?.get(name).copied())?;
    let position = gpui::point(px(left + width / 2.), px(top + height / 2.));
    if matches!(name, "usage-clear" | "usage-confirm-clear") {
        let scroll = cx.global::<UsageControls>().report.as_ref()?;
        let bounds = scroll.bounds();
        if !bounds.contains(&position) {
            window.dispatch_event(
                gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                    position: bounds.center(),
                    delta: gpui::ScrollDelta::Pixels(gpui::point(
                        px(0.),
                        bounds.center().y - position.y,
                    )),
                    ..Default::default()
                }),
                cx,
            );
            return None;
        }
    }
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    Some(())
}

#[derive(Default)]
pub(crate) struct UsageControls {
    pub(crate) fields: HashMap<&'static str, gpui::WeakEntity<Result<Input, String>>>,
    pub(crate) report: Option<ScrollHandle>,
}
impl gpui::Global for UsageControls {}

fn type_native(
    window: &mut Window,
    cx: &mut App,
    label: &str,
    text: &str,
) -> Option<Result<(), String>> {
    let entity = cx.global::<UsageControls>().fields.get(label)?.upgrade()?;
    let field = match entity.read(cx) {
        Ok(field) => field,
        Err(error) => return Some(Err(error.clone())),
    };
    if !field.focus_handle(cx).is_focused(window) {
        window.focus(&field.focus_handle(cx), cx);
        return None;
    }
    if !field.is_native_first_responder() {
        return Some(Err(format!("AppKit could not focus {label}")));
    }
    let text = CString::new(text).ok()?;
    unsafe {
        let native = field.native_window().cast::<AnyObject>();
        let editor: *mut AnyObject = msg_send![native, firstResponder];
        let string: *mut AnyObject =
            msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()];
        let _: () = msg_send![editor, selectAll: std::ptr::null_mut::<AnyObject>()];
        let _: () = msg_send![editor, insertText: string];
    }
    Some(Ok(()))
}

pub fn usage_journey(viewport: Option<&str>) -> Result<(), String> {
    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let size = size(px(f32::from(width)), px(f32::from(height)));
    let fixture = Rc::new(UsageFixture {
        state: RefCell::new(Arc::new(Scene::NewChat.state())),
        fixture: serde_json::from_str(include_str!(
            "../../../tests/fixtures/incident-journey.json"
        ))
        .map_err(|error| error.to_string())?,
        actions: RefCell::new(Vec::new()),
        cleared: RefCell::new(false),
    });
    let outcome = Rc::new(RefCell::new(
        Err("AppKit Usage fixture exited early".into()),
    ));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        cx.set_quit_mode(QuitMode::Explicit);
        cx.set_global(UsageControls::default());
        let backend: Rc<dyn Application> = fixture.clone();
        let bounds = Bounds::centered(None, size, cx);
        let layout = std::env::temp_dir()
            .join(format!("ycoding-usage-journey-{}", std::process::id()))
            .join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                Ok(mut desktop) => {
                    desktop.companion.state.open = false;
                    Root(Some(desktop))
                }
                Err(error) => {
                    *init.borrow_mut() = Err(error);
                    Root(None)
                }
            })
        }) {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open AppKit Usage fixture: {error}"));
                cx.quit();
                return;
            }
        };
        cx.spawn(async move |cx| {
            let mut phase = -1;
            for _ in 0..80 {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let step = window.update(cx, |root, window, cx| -> Option<Result<(), String>> {
                    let desktop = root.0.as_ref()?;
                    let f = &fixture.fixture;
                    let label = |object: &str, key: &str| f[object][key].as_str().expect("common fixture string");
                    let action_count = fixture.actions.borrow().len();
                    match phase {
                        -1 => click("toggle-switcher", window, cx)?,
                        0 if desktop.atelier_switcher => click("navigation-Usage", window, cx)?,
                        1 if desktop.state.page == Page::Usage => click("usage-Incidents", window, cx)?,
                        2 if desktop.state.usage_query.view == View::Incidents => {
                            if let Err(error) = type_native(window, cx, "From (UTC timestamp)", f["rangeFrom"].as_str()?)? { return Some(Err(error)); }
                        }
                        3 if action_count == 1 => click("usage-read-incident-report", window, cx)?,
                        4 if desktop.state.usage_query.incident_bounds.0 == f["reportQuery"]["from"].as_u64() => {
                            if !matches!(&desktop.state.usage, Read::Ready(report) if report.value.rows.is_empty() && report.value.status.is_some()) {
                                return Some(Err("empty incident report did not render".into()));
                            }
                            if let Err(error) = type_native(window, cx, "Provider ID", label("recentQuery", "provider"))? { return Some(Err(error)); }
                        }
                        5 => if let Err(error) = type_native(window, cx, "Model ID", label("recentQuery", "model"))? { return Some(Err(error)); },
                        6 => if let Err(error) = type_native(window, cx, "Agent filter", label("recentQuery", "agent"))? { return Some(Err(error)); },
                        7 if action_count == 2 => click("usage-read-recent-incidents", window, cx)?,
                        8 if desktop.state.usage_query.incident_detail == Some(IncidentDetail::Recent) => {
                            let Some(target) = desktop.state.usage_query.incident.as_ref() else { return Some(Err("recent has no target".into())); };
                            if target.agent.as_deref() != f["recentQuery"]["agent"].as_str() { return Some(Err("native Agent field did not reach recent".into())); }
                            click("usage-read-incident-guidance", window, cx)?;
                        }
                        9 if desktop.state.usage_query.incident_detail == Some(IncidentDetail::Guidance) => click("usage-clear", window, cx)?,
                        10 if desktop.state.usage_clear_confirm.is_some() => click("usage-confirm-clear", window, cx)?,
                        11 if *fixture.cleared.borrow() && matches!(&desktop.state.usage, Read::Ready(report) if report.value.guidance_clear.is_none()) => {
                            let actions = fixture.actions.borrow();
                            return Some(if matches!(actions.as_slice(), [Control::Select(View::Incidents), Control::ReadIncidentReport(_, _), Control::ReadIncidentDetail(IncidentDetail::Recent, _), Control::ReadIncidentDetail(IncidentDetail::Guidance, _), Control::AskClear(_), Control::ConfirmClear(_)]) {
                                Ok(())
                            } else { Err("unexpected AppKit Usage action sequence".into()) });
                        }
                        _ => return None,
                    }
                    phase += 1;
                    None
                });
                match step {
                    Ok(Some(checked)) => { *result.borrow_mut() = checked; cx.update(|cx| cx.quit()); return; }
                    Ok(None) => {}
                    Err(error) => { *result.borrow_mut() = Err(format!("update AppKit Usage fixture: {error}")); cx.update(|cx| cx.quit()); return; }
                }
            }
            *result.borrow_mut() = Err(format!("AppKit Usage fixture did not finish phase {phase} after {} actions", fixture.actions.borrow().len()));
            cx.update(|cx| cx.quit());
        }).detach();
    });
    let checked = outcome.replace(Ok(()));
    if checked.is_ok() {
        println!(
            "AppKit Usage fixture focused and edited native fields, opened the common empty report and scoped details, then confirmed exactly one model-guidance clear at {width}x{height}."
        );
    }
    checked
}
