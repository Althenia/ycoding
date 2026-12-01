use super::*;
use crate::{companion as model, workspace};
use std::{collections::BTreeMap, fs};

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
}

impl Scene {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "streaming" => Ok(Self::Streaming),
            "settings" => Ok(Self::Settings),
            "new-chat" => Ok(Self::NewChat),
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
        if !running {
            return state;
        }
        state.chat.selected_session = Some(session.id.clone());
        state.chat.session = Some(session);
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
