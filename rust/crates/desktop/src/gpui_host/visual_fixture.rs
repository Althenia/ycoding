use super::*;
use crate::{companion as model, workspace};
use std::fs;

const WIDTH: f32 = 1440.;
const HEIGHT: f32 = 900.;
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

pub fn capture(scene_name: &str, output: PathBuf) -> Result<(), String> {
    let scene = Scene::parse(scene_name)?;
    let scene_name = scene_name.to_owned();
    fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let outcome = Rc::new(RefCell::new(Err(
        "visual fixture exited before capture".into()
    )));
    let result = outcome.clone();
    gpui_platform::application().run(move |cx| {
        cx.set_quit_mode(QuitMode::Explicit);
        let app: Rc<dyn Application> = Rc::new(Fixture(Arc::new(scene.state())));
        let bounds = Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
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
                    window.resize(size(px(WIDTH), px(HEIGHT)));
                    match Desktop::new(app, layout, window, cx) {
                        Ok(mut desktop) => {
                            desktop.appearance = presentation::Presentation {
                                theme: "dark",
                                animations: false,
                                ..Default::default()
                            };
                            desktop.layout = Layout {
                                list_width: Some(280),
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
            let capture = window.update(cx, |root, window, _| {
                if root.0.is_none() {
                    return None;
                }
                let viewport = window.viewport_size();
                let scale = window.scale_factor();
                Some(
                    window
                        .render_to_image()
                        .map(|image| (viewport, scale, image)),
                )
            });
            if let Ok(Some(capture)) = capture {
                *result.borrow_mut() = capture.map_err(|error| error.to_string()).and_then(
                    |(viewport, scale, image)| {
                        let manifest = serde_json::json!({
                            "scene": scene_name,
                            "appearance": "dark",
                            "animations": false,
                            "viewport": [f32::from(viewport.width), f32::from(viewport.height)],
                            "backingScale": scale,
                            "rasterSize": [image.width(), image.height()],
                            "capture": "metal-content",
                        });
                        image
                            .save(output.join(format!("stitch-{scene_name}.png")))
                            .map_err(|error| error.to_string())?;
                        fs::write(
                            output.join(format!("stitch-{scene_name}.json")),
                            manifest.to_string(),
                        )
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
