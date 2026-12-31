use super::*;
use crate::usage::{self, Control, IncidentDetail, View};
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

fn reveal(name: &str, window: &Window, cx: &mut App) -> Result<bool, String> {
    let viewport = if name == "session-library-rail-page-128" {
        probe("session-library-navigation").ok_or("Missing Usage rail")?
    } else {
        let bounds = cx
            .global::<UsageControls>()
            .report
            .as_ref()
            .ok_or("Missing Usage report")?
            .bounds();
        [
            f32::from(bounds.left()),
            f32::from(bounds.top()),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        ]
    };
    paging::reveal(name, viewport, window, cx)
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
            let mut phase = -2;
            for _ in 0..80 {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let step = window.update(cx, |root, window, cx| -> Option<Result<(), String>> {
                    let desktop = root.0.as_ref()?;
                    let f = &fixture.fixture;
                    let label = |object: &str, key: &str| f[object][key].as_str().expect("common fixture string");
                    let action_count = fixture.actions.borrow().len();
                    let query = &desktop.state.usage_query;
                    let mut field = None;
                    let target = match phase {
                        -2 => "toggle-switcher",
                        -1 if desktop.atelier_switcher => "navigation-Usage",
                        0 if desktop.state.page == Page::Usage => "session-library-rail-page-128",
                        1 if query.view == View::Incidents && action_count == 1 => {
                            if probe("usage-read-incident-report").is_some() {
                                return Some(Err("Incident inputs visible before More".into()));
                            }
                            "usage-more"
                        }
                        2 if query.view == View::Incidents => {
                            field = Some(("From (UTC timestamp)", f["rangeFrom"].as_str()?));
                            "usage-field-From (UTC timestamp)"
                        }
                        3 if action_count == 1 => "usage-read-incident-report",
                        4 if desktop.state.usage_query.incident_bounds.0 == f["reportQuery"]["from"].as_u64() => {
                            if !matches!(&desktop.state.usage, Read::Ready(report) if report.value.rows.is_empty() && report.value.status.is_some()) {
                                return Some(Err("empty incident report did not render".into()));
                            }
                            field = Some(("Provider ID", label("recentQuery", "provider")));
                            "usage-field-Provider ID"
                        }
                        5 => {
                            field = Some(("Model ID", label("recentQuery", "model")));
                            "usage-field-Model ID"
                        }
                        6 => {
                            field = Some(("Agent filter", label("recentQuery", "agent")));
                            "usage-field-Agent filter"
                        }
                        7 if action_count == 2 => "usage-read-recent-incidents",
                        8 if query.incident_detail == Some(IncidentDetail::Recent) => {
                            let Some(target) = query.incident.as_ref() else { return Some(Err("recent has no target".into())); };
                            if target.provider != label("recentQuery", "provider") || target.model != label("recentQuery", "model") || target.agent.as_deref() != f["recentQuery"]["agent"].as_str() {
                                return Some(Err("native incident fields did not reach recent".into()));
                            }
                            "usage-read-incident-guidance"
                        }
                        9 if query.incident_detail == Some(IncidentDetail::Guidance) => {
                            if !query.incident.as_ref().is_some_and(|target| target.provider == label("guidanceQuery", "provider") && target.model == label("guidanceQuery", "model") && target.agent.is_none()) {
                                return Some(Err("wrong guidance target".into()));
                            }
                            "usage-clear"
                        }
                        10 if desktop.state.usage_clear_confirm.is_some() && !*fixture.cleared.borrow() => "usage-confirm-clear",
                        11 if *fixture.cleared.borrow() && matches!(&desktop.state.usage, Read::Ready(report) if report.value.guidance_clear.is_none()) => {
                            let actions = fixture.actions.borrow();
                            return Some(if matches!(actions.as_slice(), [Control::Select(View::Incidents), Control::ReadIncidentReport(_, _), Control::ReadIncidentDetail(IncidentDetail::Recent, _), Control::ReadIncidentDetail(IncidentDetail::Guidance, _), Control::AskClear(_), Control::ConfirmClear(_)]) {
                                Ok(())
                            } else { Err("unexpected AppKit Usage action sequence".into()) });
                        }
                        _ => return None,
                    };
                    let [x, y, w, h] = probe(target)?;
                    if phase == 0 || phase >= 2 {
                        match reveal(target, window, cx) {
                            Ok(false) => return None,
                            Err(error) => return Some(Err(error)),
                            Ok(true) => {}
                        }
                    }
                    if let Some((label, value)) = field {
                        if let Err(error) = type_native(window, cx, label, value)? {
                            return Some(Err(error));
                        }
                    } else {
                        click_at(window, cx, x + w / 2., y + h / 2.);
                    }
                    phase += 1;
                    None
                });
                match step {
                    Ok(Some(checked)) => { if checked.is_ok() { println!("AppKit Usage fixture focused and edited native fields, opened the common empty report and scoped details, then confirmed exactly one model-guidance clear at {width}x{height}."); } *result.borrow_mut() = checked; cx.update(|cx| cx.quit()); return; }
                    Ok(None) => {}
                    Err(error) => { *result.borrow_mut() = Err(format!("update AppKit Usage fixture: {error}")); cx.update(|cx| cx.quit()); return; }
                }
            }
            *result.borrow_mut() = Err(format!("AppKit Usage fixture did not finish phase {phase} after {} actions", fixture.actions.borrow().len()));
            cx.update(|cx| cx.quit());
        }).detach();
    });
    outcome.replace(Ok(()))
}
