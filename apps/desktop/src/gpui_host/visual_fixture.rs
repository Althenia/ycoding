use super::*;
use crate::{companion as model, workspace};
use std::{collections::BTreeMap, fs};

mod usage_journey;
pub use usage_journey::usage_journey;

mod plugins;
pub use plugins::plugins_recovery;

mod paging;
pub use paging::paging_journey;
mod review;
pub use review::review_journey;

const REFERENCE: (u16, u16) = (1440, 900);

type Geometry = BTreeMap<String, [f32; 4]>;
thread_local! {
    static GEOMETRY: RefCell<Option<Geometry>> = const { RefCell::new(None) };
}

pub(crate) fn probing() -> bool {
    GEOMETRY.with(|geometry| geometry.borrow().is_some())
}

pub(super) fn start_frame() {
    GEOMETRY.with(|geometry| {
        if let Some(bounds) = geometry.borrow_mut().as_mut() {
            bounds.clear();
        }
    });
}

pub(crate) fn record(name: &str, bounds: Bounds<gpui::Pixels>) {
    GEOMETRY.with(|geometry| {
        if let Some(bounds_by_name) = geometry.borrow_mut().as_mut() {
            bounds_by_name.insert(
                name.to_owned(),
                [
                    f32::from(bounds.origin.x),
                    f32::from(bounds.origin.y),
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height),
                ],
            );
        }
    });
}

pub fn parse_viewport(value: &str) -> Result<(u16, u16), String> {
    let invalid = || "viewport must be WIDTHxHEIGHT within 1000×600 and 2560×1600".to_owned();
    let (width, height) = value.split_once('x').ok_or_else(invalid)?;
    let width = width.parse().map_err(|_| invalid())?;
    let height = height.parse().map_err(|_| invalid())?;
    if !(1000..=2560).contains(&width) || !(600..=1600).contains(&height) {
        return Err(invalid());
    }
    Ok((width, height))
}
const SESSION_ID: &str = "ses_test";
const SESSION_TITLE: &str = "Refactor session pagination";
const DIRECTORY: &str = "/synthetic/repo";
const PROMPT: &str = "Please execute the virtual scroll test suite and verify that cursor pagination does not break reverse sorting when filter tags are updated. Then run the build step to confirm tree-shaking works.";
const REPLY: &str = "Running regression test on virtual scroll indices. Waiting for the bundle compiler to confirm no duplicate DOM nodes are emitted.";
const DRAFT: &str = "Also inspect the SQLite journal mode after hot reload.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    Streaming,
    Settings,
    NewChat,
    ContextMeter,
    ContextBreakdown,
}

impl Scene {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "streaming" => Ok(Self::Streaming),
            "settings" => Ok(Self::Settings),
            "new-chat" => Ok(Self::NewChat),
            "context-meter" => Ok(Self::ContextMeter),
            "context-breakdown" => Ok(Self::ContextBreakdown),
            _ => Err("unknown visual scene".into()),
        }
    }

    fn state(self) -> State {
        let mut state = State::default();
        state.page = if self == Self::Settings {
            Page::Settings
        } else {
            Page::Chat
        };
        state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 1,
            version: "synthetic fixture".into(),
            pid: 101,
        };
        let running = self == Self::Streaming;
        let session = ui::SessionRow {
            id: SESSION_ID.into(),
            title: SESSION_TITLE.into(),
            directory: Some(DIRECTORY.into()),
            parent_id: None,
            origin: None,
            activity: 2,
            archived: false,
            pinned: false,
            ordinary: true,
            status_known: true,
            running,
            waiting: false,
        };
        state.sessions = Read::Ready(ui::AtRevision {
            revision: 1,
            value: ui::SessionPage {
                items: vec![session.clone()],
                next: None,
            },
        });
        if !matches!(
            self,
            Self::Streaming | Self::ContextMeter | Self::ContextBreakdown
        ) {
            return state;
        }
        state.chat.selected_session = Some(session.id.clone());
        state.chat.session = Some(session);
        if self == Self::ContextBreakdown {
            let fixture: serde_json::Value = serde_json::from_str(include_str!(
                "../../tests/fixtures/context-window-journey.json"
            ))
            .expect("Context window journey");
            state.chat.context = Read::Ready(ui::AtRevision {
                revision: 1,
                value: model::context_report(fixture["transcript"].as_array().expect("transcript"))
                    .expect("valid Context report"),
            });
            return state;
        }
        if self == Self::ContextMeter {
            state.chat.context = Read::Ready(ui::AtRevision {
                revision: 1,
                value: Some(model::ContextReport {
                    used: 84_000,
                    limit: 200_000,
                    breakdown: Vec::new(),
                    retained_messages: 2,
                    model: "fixture-model".into(),
                    provider: "fixture-provider".into(),
                    stale: None,
                }),
            });
            return state;
        }
        state.chat.transcript = Read::Ready(ui::AtRevision {
            revision: 1,
            value: vec![
                ui::Message {
                    id: "msg_prompt_239".into(),
                    created: 240,
                    streaming: false,
                    author: "You".into(),
                    text: PROMPT.into(),
                    from_user: true,
                    delivery: ui::DeliveryStatus::Read,
                    parts: vec![
                        ui::MessagePart::Text(PROMPT.into()),
                        ui::MessagePart::Attachment {
                            name: "restored-notes.txt".into(),
                            mime: "text/plain".into(),
                            digest: "a".repeat(64),
                            bytes: 4,
                        },
                    ],
                },
                ui::Message {
                    id: "msg_response".into(),
                    created: 500,
                    streaming: self == Self::Streaming,
                    author: "build".into(),
                    text: REPLY.into(),
                    from_user: false,
                    delivery: ui::DeliveryStatus::Sent,
                    parts: vec![
                        ui::MessagePart::Reasoning("Synthetic reasoning summary".into()),
                        tool("part_read", "read", r#"{"path":"src/a.ts"}"#),
                        tool("part_grep", "grep", r#"{"pattern":"synthetic"}"#),
                        ui::MessagePart::Text(REPLY.into()),
                    ],
                },
            ],
        });
        state.chat.requests = Read::Ready(ui::AtRevision {
            revision: 1,
            value: Vec::new(),
        });
        state.chat.pending_inputs = Read::Ready(ui::AtRevision {
            revision: 1,
            value: Vec::new(),
        });
        let owner = model::Owner::current(&state).expect("streaming fixture owner");
        let mut companion = model::Snapshot::new(owner);
        companion.activity = Read::Ready(workspace::Activity {
            children: vec![workspace::Child {
                session_id: "ses_child_a".into(),
                title: "ses_child_a".into(),
                status: "running".into(),
                agent: None,
                model: None,
                provider: None,
                variant: None,
                profile: None,
                created: None,
                updated: None,
                progress: Some("Waiting for the build.".into()),
                question: None,
                background: false,
            }],
            shells: vec![workspace::Shell {
                id: "bun test test/session-page.test.ts".into(),
                owner_session_id: SESSION_ID.into(),
                status: "running".into(),
                directory: DIRECTORY.into(),
                pid: None,
            }],
            total: 1,
            active_total: 1,
            subagent_next: None,
            unattributed_shell_count: 0,
        });
        state.companion = Some(companion);
        state
    }
}

fn tool(id: &str, name: &str, input: &str) -> ui::MessagePart {
    ui::MessagePart::Tool {
        id: id.into(),
        name: name.into(),
        status: "completed".into(),
        input: input.into(),
        content: Vec::new(),
        executed: None,
        time: ui::ToolTime::default(),
        structured: None,
        result: None,
        error: None,
    }
}

struct Fixture(Arc<State>);

impl Application for Fixture {
    fn submit(&self, _: Intent) -> Result<(), &'static str> {
        Ok(())
    }
    fn snapshot(&self) -> Arc<State> {
        self.0.clone()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.0.connection.clone(), Vec::new())
    }
    fn shutdown(&self) {}
}

fn validate_context_meter_geometry(geometry: &Geometry) -> Result<[f32; 4], String> {
    let bounds = |id: &str| {
        geometry
            .get(id)
            .copied()
            .ok_or_else(|| format!("Context meter fixture is missing {id}"))
    };
    let header = bounds("main-header")?;
    let button = bounds("companion-context")?;
    let ring = bounds("companion-context-ring")?;
    let values = bounds("companion-context-values")?;
    let within_button = |part: [f32; 4]| {
        part[0] >= button[0]
            && part[1] >= button[1]
            && part[0] + part[2] <= button[0] + button[2]
            && part[1] + part[3] <= button[1] + button[3]
    };
    if button[1] < header[1]
        || button[1] + button[3] > header[1] + header[3]
        || ring[2] != 24.
        || ring[3] != 24.
        || values[0] < ring[0] + ring[2]
        || values[2] <= 0.
        || values[3] < 24.
        || !within_button(ring)
        || !within_button(values)
    {
        return Err(format!(
            "Context meter geometry mismatch. Button {button:?}, ring {ring:?}, values {values:?}"
        ));
    }
    Ok(ring)
}

pub fn capture(scene_name: &str, output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let scene = Scene::parse(scene_name)?;
    let requested = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let (width, height) = requested;
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let stem = if requested == REFERENCE {
        format!("stitch-{scene_name}")
    } else {
        format!("stitch-{scene_name}-{width}x{height}")
    };
    let scene_name = scene_name.to_owned();
    fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let outcome = Rc::new(RefCell::new(Err(
        "visual fixture exited before capture".into()
    )));
    let result = outcome.clone();
    gpui_platform::application().run(move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        cx.set_quit_mode(QuitMode::Explicit);
        let app: Rc<dyn Application> = Rc::new(Fixture(Arc::new(scene.state())));
        let bounds = Bounds::centered(None, window_size, cx);
        let layout = output.join("fixture-preferences").join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("YCoding Desktop".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    window.resize(window_size);
                    match Desktop::new(app, layout, window, cx) {
                        Ok(mut desktop) => {
                            desktop.appearance = presentation::Presentation {
                                theme: "dark",
                                animations: false,
                                ..Default::default()
                            };
                            desktop.layout = Layout {
                                list_width: None,
                                list_collapsed: false,
                            };
                            desktop.companion.state.open = false;
                            desktop.apply_theme(cx);
                            if scene == Scene::Streaming {
                                desktop.companion.state.open = true;
                                desktop.companion.state.tab = model::Tab::Running;
                                desktop.draft.edit(DRAFT.into());
                                desktop.draft_sync = true;
                                desktop.update_inputs();
                            }
                            Root(Some(desktop))
                        }
                        Err(error) => {
                            *init.borrow_mut() = Err(error);
                            Root(None)
                        }
                    }
                })
            },
        ) {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open fixture window: {error}"));
                cx.quit();
                return;
            }
        };
        cx.activate(true);
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(750))
                .await;
            if scene == Scene::ContextBreakdown {
                use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
                let pressed = window.update(cx, |_, window, cx| {
                    let meter = GEOMETRY.with(|geometry| {
                        geometry.borrow().as_ref()
                            .and_then(|items| items.get("companion-context").copied())
                    });
                    let Some([left, top, width, height]) = meter else {
                        return false;
                    };
                    let position = gpui::point(px(left + width / 2.), px(top + height / 2.));
                    window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left, position, click_count: 1, ..Default::default()
                    }), cx);
                    window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left, position, click_count: 1, ..Default::default()
                    }), cx);
                    true
                });
                if !matches!(pressed, Ok(true)) {
                    *result.borrow_mut() = Err("Could not click the live Context meter".into());
                    cx.update(|cx| cx.quit());
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(500)).await;
            }
            let capture = window.update(cx, |root, window, cx| {
                let desktop = root.0.as_ref()?;
                let docked = (scene == Scene::Streaming).then_some(desktop.companion.docked);
                let viewport = window.viewport_size();
                let scale = window.scale_factor();
                let display = window.display(cx).map(|display| {
                    let bounds = display.bounds();
                    let visible = display.visible_bounds();
                    serde_json::json!({
                        "size": [f32::from(bounds.size.width), f32::from(bounds.size.height)],
                        "visibleSize": [f32::from(visible.size.width), f32::from(visible.size.height)],
                    })
                });
                Some(
                    window
                        .render_to_image()
                        .map(|image| (viewport, scale, docked, display, image)),
                )
            });
            if let Ok(Some(capture)) = capture {
                *result.borrow_mut() = capture.map_err(|error| error.to_string()).and_then(
                    |(viewport, scale, docked, display, image)| {
                        let geometry = GEOMETRY.with(|geometry| geometry.borrow().clone());
                        if matches!(scene, Scene::ContextMeter | Scene::ContextBreakdown) {
                            let viewport = (f32::from(viewport.width), f32::from(viewport.height));
                            if viewport != (f32::from(width), f32::from(height)) {
                                return Err(format!(
                                    "Context meter requires a realized {width}×{height} viewport. Measured {viewport:?}"
                                ));
                            }
                            let geometry = geometry.as_ref().ok_or("Missing Context geometry")?;
                            let palette = presentation::shell_palette("dark", true);
                            let pixel_matches = |x: f32, y: f32, expected: u32| {
                                let x = (x * scale).floor() as u32;
                                let y = (y * scale).floor() as u32;
                                if x >= image.width() || y >= image.height() {
                                    return false;
                                }
                                let [r, g, b, _] = image.get_pixel(x, y).0;
                                [r, g, b].into_iter().zip([16, 8, 0]).all(|(actual, shift)| {
                                    actual.abs_diff((expected >> shift) as u8) <= 24
                                })
                            };
                            let ring = validate_context_meter_geometry(geometry)?;
                            if scene == Scene::ContextMeter {
                                // A clockwise 42% sweep covers three o'clock and leaves nine o'clock on the track.
                                if !pixel_matches(ring[0] + 21., ring[1] + 12., palette.green_graphic)
                                    || !pixel_matches(ring[0] + 3., ring[1] + 12., palette.field_edge)
                                {
                                    return Err("Context meter raster did not show the expected sweep and track".into());
                                }
                            } else {
                                let [left, top, width, height] = *geometry
                                    .get("companion-context-category-chart")
                                    .ok_or("Opening Context did not render the category chart")?;
                                let [_, legend_top, legend_width, _] = *geometry
                                    .get("companion-context-category-legend")
                                    .ok_or("Context category legend was missing")?;
                                if (width, height) != (104., 104.) || legend_top < top + height
                                    || legend_width <= 0.
                                    || !pixel_matches(left + 92., top + 52., palette.teal_graphic)
                                    || !pixel_matches(left + 12., top + 52., palette.green_graphic)
                                {
                                    return Err("Context chart geometry or Tools and User segments did not match the fixture".into());
                                }
                            }
                        }
                        let manifest = serde_json::json!({
                            "scene": scene_name,
                            "appearance": "dark",
                            "animations": false,
                            "viewport": [f32::from(viewport.width), f32::from(viewport.height)],
                            "requestedViewport": [width, height],
                            "display": display,
                            "companionDocked": docked,
                            "geometry": geometry,
                            "backingScale": scale,
                            "rasterSize": [image.width(), image.height()],
                            "capture": "metal-content",
                        });
                        image
                            .save(output.join(format!("{stem}.png")))
                            .map_err(|error| error.to_string())?;
                        fs::write(output.join(format!("{stem}.json")), manifest.to_string())
                            .map_err(|error| error.to_string())?;
                        Ok(())
                    },
                );
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    outcome.replace(Ok(()))
}

/// Opt-in AppKit acceptance fixture for the production composer IDE toggle.
pub fn editor_focus(viewport: Option<&str>) -> Result<(), String> {
    use gpui::{
        KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent,
        PlatformInput,
    };
    const FOCUS_DRAFT: &str = "Draft 🧪 stays staged.";
    const FOCUS_SELECTION: (usize, usize) = (6, 2);

    struct EditorFixture {
        state: RefCell<Arc<State>>,
        toggles: RefCell<Vec<crate::editor_context::Owner>>,
    }
    impl Application for EditorFixture {
        fn submit(&self, intent: Intent) -> Result<(), &'static str> {
            if let Intent::ToggleEditor(owner) = intent {
                let mut snapshot = self.state.borrow_mut();
                let state = Arc::make_mut(&mut *snapshot);
                if !owner.matches(state) {
                    return Err("fixture rejected a stale editor toggle");
                }
                let report = state
                    .editor_context
                    .as_mut()
                    .ok_or("missing fixture selection")?;
                if report.owner != owner {
                    return Err("fixture rejected a mismatched editor toggle");
                }
                report.toggle();
                self.toggles.borrow_mut().push(owner);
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

    fn press(key: &'static str, window: &mut Window, cx: &mut App) {
        let keystroke = Keystroke::parse(key).expect("known fixture key");
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    }

    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let mut state = Scene::Streaming.state();
    if let Some(session) = &mut state.chat.session {
        session.running = false;
    }
    state.chat.tool_session = Some(crate::session_tools::Session {
        id: SESSION_ID.into(),
        directory: DIRECTORY.into(),
        workspace_id: None,
        parent_id: None,
        btw: false,
        standalone: false,
    });
    let owner =
        crate::editor_context::Owner::current(&state, None).ok_or("missing fixture owner")?;
    let mut selection = crate::editor_context::Report::new(owner.clone(), 1);
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/editor-focus-journey.json"
    ))
    .map_err(|error| error.to_string())?;
    selection.update("IDE connected", Some(fixture["selection"].clone()));
    state.editor_context = Some(selection);
    let fixture = Rc::new(EditorFixture {
        state: RefCell::new(Arc::new(state)),
        toggles: RefCell::new(Vec::new()),
    });
    let outcome = Rc::new(RefCell::new(Err("IDE focus fixture exited early".into())));
    let result = outcome.clone();
    gpui_platform::application().run(move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        cx.set_quit_mode(QuitMode::Explicit);
        let backend: Rc<dyn Application> = fixture.clone();
        let bounds = Bounds::centered(None, window_size, cx);
        let layout = std::env::temp_dir()
            .join(format!("ycoding-editor-focus-{}", std::process::id()))
            .join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                    Ok(mut desktop) => {
                        desktop.companion.state.open = false;
                        desktop.draft.edit(FOCUS_DRAFT.into());
                        desktop.draft_sync = true;
                        desktop.update_inputs();
                        Root(Some(desktop))
                    }
                    Err(error) => {
                        *init.borrow_mut() = Err(error);
                        Root(None)
                    }
                })
            },
        ) {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open IDE focus fixture: {error}"));
                cx.quit();
                return;
            }
        };
        cx.activate(true);
        cx.spawn(async move |cx| {
            let mut phase = 0;
            for _ in 0..60 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let mut queued_key = None;
                let step = window.update(cx, |root, window, cx| {
                    let Some(desktop) = root.0.as_mut() else {
                        return Some(Err("IDE focus fixture desktop did not initialize".into()));
                    };
                    if !window.is_window_active() {
                        return None;
                    }
                    let chip = GEOMETRY.with(|geometry| {
                        geometry
                            .borrow()
                            .as_ref()
                            .and_then(|items| items.get("composer-editor-context").copied())
                    });
                    match phase {
                        0 => {
                            let [left, top, width, height] = chip?;
                            if !desktop
                                .composer
                                .set_selection(FOCUS_SELECTION.0, FOCUS_SELECTION.1)
                            {
                                return Some(Err(
                                    "could not seed the native composer selection".into()
                                ));
                            }
                            window.blur(cx);
                            if desktop.composer.focus_handle(cx).is_focused(window) {
                                return Some(Err(
                                    "composer did not blur before the IDE click".into()
                                ));
                            }
                            let position =
                                gpui::point(px(left + width / 2.), px(top + height / 2.));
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
                            phase = 1;
                            None
                        }
                        1 => {
                            let toggles = fixture.toggles.borrow();
                            if toggles.is_empty() {
                                return None;
                            }
                            if toggles.as_slice() != [owner.clone()] {
                                return Some(Err("IDE chip submitted an unexpected owner".into()));
                            }
                            if !desktop
                                .state
                                .editor_context
                                .as_ref()
                                .is_some_and(|report| report.excluded())
                                || !desktop.composer.focus_handle(cx).is_focused(window)
                                || !desktop.composer.is_native_first_responder()
                            {
                                return None;
                            }
                            if desktop.composer.text() != FOCUS_DRAFT
                                || desktop.composer.selection() != FOCUS_SELECTION
                            {
                                return Some(Err(
                                    "IDE click changed the native draft or selection".into(),
                                ));
                            }
                            phase = 2;
                            None
                        }
                        2 => {
                            if desktop.editor_context_focus.is_focused(window) {
                                queued_key = Some("space");
                                phase = 3;
                            } else {
                                queued_key = Some("tab");
                            }
                            None
                        }
                        3 => {
                            let toggles = fixture.toggles.borrow();
                            if toggles.len() == 1 {
                                return None;
                            }
                            if toggles.as_slice() != [owner.clone(), owner.clone()] {
                                return Some(Err(
                                    "IDE keyboard action submitted an unexpected owner".into(),
                                ));
                            }
                            if !desktop
                                .state
                                .editor_context
                                .as_ref()
                                .is_some_and(|report| !report.excluded())
                                || !desktop.composer.focus_handle(cx).is_focused(window)
                                || !desktop.composer.is_native_first_responder()
                            {
                                return None;
                            }
                            if desktop.composer.text() != FOCUS_DRAFT
                                || desktop.composer.selection() != FOCUS_SELECTION
                            {
                                return Some(Err(
                                    "IDE keyboard action changed the native draft or selection"
                                        .into(),
                                ));
                            }
                            let mut state = fixture.state.borrow_mut();
                            Arc::make_mut(&mut *state).chat.selected_session =
                                Some("ses_changed".into());
                            phase = 4;
                            None
                        }
                        _ if desktop.state.chat.selected_session.as_deref()
                            == Some("ses_changed")
                            && chip.is_none() =>
                        {
                            Some(if fixture.toggles.borrow().len() == 2 {
                                Ok(())
                            } else {
                                Err("a stale IDE chip submitted another toggle".into())
                            })
                        }
                        _ => None,
                    }
                });
                match step {
                    Ok(Some(checked)) => {
                        *result.borrow_mut() = checked;
                        cx.update(|cx| cx.quit());
                        return;
                    }
                    Ok(None) => {
                        if let Some(key) = queued_key {
                            // A key handler can update Root synchronously. Release the
                            // typed Root borrow before dispatching native input.
                            let handle = gpui::AnyWindowHandle::from(window);
                            if let Err(error) =
                                handle.update(cx, |_, window, cx| press(key, window, cx))
                            {
                                *result.borrow_mut() =
                                    Err(format!("dispatch IDE focus fixture key: {error}"));
                                cx.update(|cx| cx.quit());
                                return;
                            }
                        }
                    }
                    Err(error) => {
                        *result.borrow_mut() = Err(format!("update IDE focus fixture: {error}"));
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
            }
            *result.borrow_mut() = Err(format!("IDE focus fixture did not finish phase {phase}"));
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    let checked = outcome.replace(Ok(()));
    if checked.is_ok() {
        println!(
            "IDE chip click and Tab then Space toggled the exact owner, restored the native composer, and retained its UTF-16 selection."
        );
    }
    checked
}
