use super::*;
use crate::pending::display;
use model::Tab;
use serde_json::json;

const GUIDE: &str = "Illustrated guide cover and inside panel captions";
const SHELL: &str = "Build print preview";
const PREVIEW: &str = "Generate a print preview of the folded field guide with alternate captions?";
const QUESTION: &str = "Which caption should lead?";

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Summary,
    Expanded,
    Loading,
    Empty,
    Unavailable,
    Error,
    Stale,
    Waiting,
    Journey,
}

impl Case {
    fn parse(name: &str) -> Result<(Tab, Self), String> {
        if name == "journey" {
            return Ok((Tab::Activity, Self::Journey));
        }
        let (name, suffix) = name.split_once('-').unwrap_or((name, ""));
        let tab = Tab::tabs(true)
            .into_iter()
            .find(|tab| tab.label().eq_ignore_ascii_case(name))
            .ok_or("unknown Focus inspector tab")?;
        let case = match suffix {
            "" => Self::Summary,
            "expanded" => Self::Expanded,
            "loading" => Self::Loading,
            "empty" => Self::Empty,
            "unavailable" => Self::Unavailable,
            "error" => Self::Error,
            "stale" if tab == Tab::Context => Self::Stale,
            "waiting" if matches!(tab, Tab::Activity | Tab::Review) => Self::Waiting,
            _ => return Err("unknown Focus inspector state".into()),
        };
        Ok((tab, case))
    }

    fn read<T>(self, value: T) -> Read<T> {
        match self {
            Self::Loading => Read::Loading,
            Self::Unavailable => Read::Unavailable,
            Self::Error => Read::Failed("Connection lost".into()),
            _ => Read::Ready(value),
        }
    }
}

fn revision<T>(value: T) -> ui::AtRevision<T> {
    ui::AtRevision { revision: 1, value }
}

fn activity(tab: Tab, empty: bool) -> workspace::Activity {
    let live = tab == Tab::Running;
    let children = [
        (
            "ses_proof",
            if live {
                "Proof captions for the illustrated field guide across all translated editions"
            } else {
                "Proof captions"
            },
            "running",
            "Checking captions",
        ),
        ("ses_contrast", "Check contrast", "waiting", QUESTION),
        (
            "ses_compare",
            "Compare the printed field guide against the revised illustrated index and correct the caption spacing",
            "completed",
            "Spacing checked",
        ),
        (
            "ses_export",
            "Export cover proof",
            "failed",
            "Missing cover artwork",
        ),
    ];
    workspace::Activity {
        children: children
            .into_iter()
            .filter(|_| !empty)
            .map(|(id, title, status, progress)| workspace::Child {
                run: None,
                session_id: id.into(),
                title: title.into(),
                status: status.into(),
                agent: Some("Editor".into()),
                model: None,
                provider: None,
                variant: None,
                profile: None,
                created: None,
                updated: None,
                progress: (status != "waiting").then(|| progress.into()),
                question: (status == "waiting").then(|| progress.into()),
                background: false,
            })
            .collect(),
        shells: if empty {
            Vec::new()
        } else {
            vec![workspace::Shell {
                id: if live { "Shell 1" } else { SHELL }.into(),
                owner_session_id: SESSION_ID.into(),
                status: if live { "running" } else { "exited" }.into(),
                directory: DIRECTORY.into(),
                pid: None,
            }]
        },
        total: if empty { 0 } else { 6 },
        active_total: if empty { 0 } else { 2 },
        subagent_next: (!empty).then(|| "next".into()),
        unattributed_shell_count: 0,
    }
}

pub(super) fn timeline_context(state: &mut State, lag: bool) {
    let mut panel = model::Snapshot::new(model::Owner::current(state).expect("timeline owner"));
    panel.activity = Read::Ready(activity(Tab::Context, false));
    panel.context = context(state, &mut panel, Case::Summary);
    if lag {
        panel.accounting[model::Account::Session as usize].update(Err(
            workspace::WorkspaceError::Preparing("Usage preparation failed and is retrying."),
        ));
        panel.accounting[model::Account::Children as usize].update(Err(
            workspace::WorkspaceError::Preparing(
                "The usage consumer is still catching up with the change log.",
            ),
        ));
    }
    state.companion = Some(panel);
}

fn context(state: &mut State, panel: &mut model::Snapshot, case: Case) -> Read<model::Context> {
    panel.cost_children = panel.loaded_children(state);
    let mut messages = vec![json!({
        "id":"msg_guide", "type":"assistant", "model":{"providerID":"fixture","id":"editor"},
        "tokens":{"input":8000,"output":620,"reasoning":120,"cache":{"read":24000,"write":0}},
        "diagnostics":{
            "providerCache":{"readReported":true,"writeReported":true},
            "contextUsed":32000,"contextLimit":80000,
            "contextBreakdown":{"system":3000,"tools":6000,"user":4500,"assistant":9000,"reasoning":1500,"toolCalls":4500,"other":1500}
        }
    })];
    if case == Case::Summary {
        messages.push(json!({"id":"msg_live","type":"assistant","model":{"providerID":"fixture","id":"editor"},"time":{"created":4},"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}));
    }
    if case == Case::Stale {
        messages.push(json!({"id":"msg_next","type":"assistant","model":{"providerID":"fixture","id":"proofreader"}}));
    }
    if case == Case::Unavailable {
        messages = vec![
            json!({"id":"msg_guide", "type":"assistant", "tokens":{"input":8000,"output":620,"reasoning":120,"cache":{"read":0,"write":0}}, "diagnostics":{"providerCache":{"readReported":false,"writeReported":false}}}),
        ];
    }
    let case = if case == Case::Unavailable {
        Case::Summary
    } else {
        case
    };
    if case == Case::Empty {
        messages.clear();
    }
    state.chat.context = case.read(revision(
        model::context_report(&messages).expect("synthetic context"),
    ));
    state.chat.context_transcript = case.read(revision(model::ContextTranscript {
        retained: model::retained_messages(&messages),
        cache: model::step_cache(&messages),
        summarized: model::summarized(&messages),
    }));
    let Read::Ready(mut detail) = fixture_context() else {
        unreachable!()
    };
    detail.defaults = Ok(ui::AutonomyModes([ui::Autonomy::Manual; 3]));
    detail.guardrails = Ok(model::GuardrailHistory {
        root: Some(SESSION_ID.into()),
        decisions: Some(vec![]),
    });
    let tasks = if case == Case::Empty {
        json!([])
    } else {
        json!([
            {"content":"Gather captions","status":"completed","priority":"high"},
            {"content":"Check every foldout against the illustrated index and print edition","status":"in_progress","priority":"medium"},
            {"content":"Export proof","status":"pending","priority":"low"}
        ])
    };
    let usage = json!({"scope":"session","logical":3,"physical":3,"tokens":{"input":40000,"output":15000,"reasoning":9000,"cache":{"read":60000,"write":0}},"cost":1.2,"models":[{"cost":1.2},{}]});
    state.chat.cost = case.read(revision(crate::usage::session_spend(&usage)));
    for (metric, value) in panel.accounting.iter_mut().zip([
        model::Section::usage(Ok(usage)),
        model::Section::usage(Ok(
            json!({"scope":"subtree","logical":4,"physical":4,"tokens":{"input":41000,"output":16000,"reasoning":9000,"cache":{"read":60000,"write":0}},"cost":1.4,"models":[{"cost":1.4},{}]}),
        )),
        {
            use crate::ui::DisplayValue::{List, Text};
            model::Section {
                label: "Child task costs",
                data: Ok(List(
                    [
                        ("ses_proof", "$0.20"),
                        ("ses_contrast", "$0.05"),
                        ("ses_compare", "$0.25"),
                        ("ses_export", "$0.12"),
                        ("ses_cover", "No recorded cost"),
                    ]
                    .into_iter()
                    .map(|(id, cost)| {
                        List(vec![Text(id.into()), Text(cost.into()), Text(String::new())])
                    })
                    .collect(),
                )),
            }
        },
    ]) {
        if case != Case::Loading { metric.update(Ok(Some(value))); }
    }
    detail.tasks = model_tasks(&tasks);
    detail.compactions = if case == Case::Error {
        Err("Request timed out".into())
    } else if case == Case::Empty {
        Ok(Default::default())
    } else {
        Ok(model::Compactions {
            jobs: vec![
                model::Compaction {
                    trigger: "mandatory".into(),
                    status: "completed".into(),
                    code: None,
                },
                model::Compaction {
                    trigger: "manual".into(),
                    status: "failed".into(),
                    code: Some("provider_failed".into()),
                },
            ],
            older: None,
            completed: 1,
            completed_elsewhere: 0,
            original: ycoding_client::wording::original_history(&serde_json::json!({
                "messages": 1_204, "estimatedTokens": 2_104_000,
                "earliestMessageID": "msg_first", "complete": true,
            })),
        })
    };
    if case == Case::Error {
        Read::Ready(detail)
    } else {
        case.read(detail)
    }
}

fn state(tab: Tab, case: Case) -> State {
    let mut state = Scene::Streaming.state();
    let empty = case == Case::Empty;
    let session = state.chat.session.as_mut().expect("fixture session");
    session.title = "Field guide".into();
    if let Read::Ready(rail) = &mut state.sessions {
        rail.value.items = vec![session.clone()];
        if !empty {
            rail.value.items.push(ui::SessionRow {
                id: "ses_contrast".into(),
                title: "Index proof".into(),
                parent_id: Some(SESSION_ID.into()),
                running: false,
                waiting: true,
                ..session.clone()
            });
            rail.value.items.push(ui::SessionRow {
                id: "ses_cover".into(),
                title: "Cover study".into(),
                parent_id: Some(SESSION_ID.into()),
                running: false,
                ..session.clone()
            });
        }
    }
    let mut panel = model::Snapshot::new(model::Owner::current(&state).expect("fixture owner"));
    let read = |target| if tab == target { case } else { Case::Summary };
    let work = if tab == Tab::Running {
        case
    } else {
        read(Tab::Activity)
    };
    let activity = activity(tab, work == Case::Empty);
    if work == Case::Unavailable {
        panel.activity = Read::Ready(activity);
        panel.bridges = Read::Failed("Connection lost".into());
    } else {
        panel.activity = work.read(activity);
        panel.bridges = work.read(Vec::new());
    }
    panel.shell = Read::Ready(model::ShellOutput {
        id: SHELL.into(),
        owner: SESSION_ID.into(),
        command: SHELL.into(),
        directory: DIRECTORY.into(),
        status: "exited".into(),
        pid: None,
        exit: Some(1),
        started: 100,
        completed: Some(180),
        output: "Missing cover artwork".into(),
        cursor: 21,
        size: 84,
        truncated: false,
    });
    let reviews = if empty {
        Vec::new()
    } else {
        vec![
            ui::PendingRequest {
                id: "review_print".into(),
                owner_session_id: "ses_cover".into(),
                title: PREVIEW.into(),
                details: display(
                    json!({"action":PREVIEW,"resources":["Print preview"],"directories":["Cover study"]}),
                ),
                kind: ui::RequestKind::Review(ui::ReviewKind::Permission {
                    allow_always: false,
                }),
                created: Some(100),
            },
            ui::PendingRequest {
                id: "review_caption".into(),
                owner_session_id: "ses_contrast".into(),
                title: QUESTION.into(),
                details: ui::DisplayValue::Text(QUESTION.into()),
                kind: ui::RequestKind::Review(ui::ReviewKind::Question(vec![ui::Question {
                    title: QUESTION.into(),
                    choices: vec![],
                    multiple: false,
                    custom: true,
                }])),
                created: Some(200),
            },
        ]
    };
    state.chat.requests = read(Tab::Review).read(revision(reviews));
    let file = |path: &str, additions, deletions| workspace::FileChange {
        latest_only: false,
        path: path.into(),
        additions,
        deletions,
        patch: format!(
            "--- a/{path}\n+++ b/{path}\n@@ -14 +14 @@\n-Winter garden\n+Winter garden at dawn\n"
        ),
    };
    let files = vec![
        file(GUIDE, 8, 2),
        file("Index", 4, 1),
        file("Credits", 2, 1),
    ];
    let turns = files
        .iter()
        .rev()
        .enumerate()
        .map(|(index, file)| model::Turn {
            id: format!("msg_turn_{}", index + 1),
            kind: "user".into(),
            files: if empty {
                Vec::new()
            } else {
                vec![file.clone()]
            },
        })
        .collect();
    let changes = read(Tab::Changes);
    state.chat.files = if changes == Case::Loading {
        Read::Loading
    } else {
        Read::Ready(revision(if empty { Vec::new() } else { files }))
    };
    let changes = if changes == Case::Unavailable {
        Case::Summary
    } else {
        changes
    };
    panel.changes = changes.read(model::Changes {
        turns,
        partial: false,
    });
    panel.context = context(&mut state, &mut panel, read(Tab::Context));
    state.companion = Some(panel);
    state
}

struct Snapshots(
    RefCell<Arc<State>>,
    RefCell<Vec<ui::Answer>>,
    RefCell<Vec<Intent>>,
);

impl Application for Snapshots {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        match intent {
            Intent::ReadCompanion(request)
                if Some(&request.owner) == model::Owner::current(&self.snapshot()).as_ref() =>
            {
                self.2.borrow_mut().push(Intent::ReadCompanion(request));
                Ok(())
            }
            Intent::Refresh | Intent::Show(Page::Usage) => {
                self.2.borrow_mut().push(intent);
                Ok(())
            }
            Intent::Answer(answer) => {
                self.1.borrow_mut().push(answer);
                Ok(())
            }
            _ => Err("unexpected inspector intent"),
        }
    }
    fn snapshot(&self) -> Arc<State> {
        self.0.borrow().clone()
    }
    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.snapshot().connection.clone(), Vec::new())
    }
    fn shutdown(&self) {}
}

struct Inspector(gpui::Entity<Root>);

impl Render for Inspector {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        start_frame(window);
        motion::begin_frame();
        let palette = presentation::shell_palette("dark", true);
        gpui_view::begin_frame(palette, false);
        let width = f32::from(window.viewport_size().width);
        let panel = self.0.update(cx, |root, cx| {
            let desktop = root.0.as_mut()?;
            desktop.sync_companion(window, cx);
            desktop.companion.state.open.then(|| {
                desktop
                    .companion_panel(palette, width, window, cx)
                    .size_full()
            })
        });
        div()
            .size_full()
            .font_family(crate::fonts::SANS_FAMILY)
            .font_weight(crate::fonts::body_weight())
            .text_color(rgb(palette.ink))
            .bg(rgb(palette.canvas))
            .text_size(px(13.))
            .line_height(px(20.))
            .on_key_down(|event, window, cx| {
                if event.keystroke.key == "tab" {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    cx.stop_propagation();
                }
            })
            .children(panel)
    }
}

fn open(desktop: &mut Desktop, tab: Tab, case: Case, window: &mut Window, cx: &mut Context<Root>) {
    desktop.appearance = presentation::Presentation {
        theme: "dark",
        animations: false,
        ..Default::default()
    };
    desktop.apply_theme(cx);
    desktop.atelier_view = crate::atelier::View::Focus;
    desktop.companion.owner = model::Owner::current(&desktop.state);
    desktop.companion.state.open = true;
    desktop.companion.state.tab = tab;
    match (tab, case) {
        (Tab::Activity, Case::Expanded) => {
            desktop.companion.expanded_child = Some("ses_compare".into());
            desktop.handle_companion(companion::Action::Shell(Some(SHELL.into())), window, cx);
        }
        (Tab::Running, Case::Expanded) => {
            desktop.companion.expanded_child = Some("ses_contrast".into())
        }
        (Tab::Review, Case::Expanded | Case::Waiting) => {
            let requests =
                view::visible(&desktop.state.chat.requests, Some(1)).expect("fixture reviews");
            desktop.open_inspector_review(
                RequestKey::new(1, &requests[usize::from(case == Case::Waiting)]),
                window,
                cx,
            );
        }
        (Tab::Changes, Case::Unavailable) => desktop.handle_companion(
            companion::Action::Turn(Some("msg_missing".into())),
            window,
            cx,
        ),
        (Tab::Changes, Case::Expanded | Case::Empty) => {
            desktop.handle_companion(
                companion::Action::Turn(Some("msg_turn_3".into())),
                window,
                cx,
            );
            if case == Case::Expanded {
                desktop.handle_companion(companion::Action::File(Some(GUIDE.into())), window, cx);
            }
        }
        (Tab::Context, Case::Unavailable) => desktop.companion.expanded.push("Diagnostics"),
        (Tab::Context, Case::Expanded | Case::Stale) => {
            desktop.companion.expanded =
                vec!["Estimated input", "Diagnostics", "Compaction history"];
        }
        _ => {}
    }
    if tab == Tab::Context {
        desktop.companion.expanded.push("Context more");
    }
}

fn center(id: &str, window: &Window) -> Result<(f32, f32), String> {
    let [x, y, w, h] = probe(id).ok_or_else(|| format!("missing inspector control {id}"))?;
    let size = window.viewport_size();
    if w <= 0.
        || h <= 0.
        || x < -1.
        || y < -1.
        || x + w > f32::from(size.width) + 1.
        || y + h > f32::from(size.height) + 1.
    {
        return Err(format!(
            "{id} outside inspector: {x},{y} {w}x{h} in {size:?}"
        ));
    }
    Ok((x + w / 2., y + h / 2.))
}

fn key(name: &'static str, window: &mut Window, cx: &mut App) {
    use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, PlatformInput};
    let keystroke = Keystroke::parse(name).expect("fixture key");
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

fn keyboard_focus(id: &str, window: &mut Window, cx: &mut App) -> Result<FocusHandle, String> {
    use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};
    let (x, y) = center(id, window)?;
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
    let target = window
        .focused(cx)
        .ok_or("inspector control did not take focus")?;
    key("tab", window, cx);
    if target.is_focused(window) {
        return Err(format!("Tab did not leave {id}"));
    }
    key("shift-tab", window, cx);
    if !target.is_focused(window) || !window.last_input_was_keyboard() {
        return Err(format!("keyboard focus did not return to {id}"));
    }
    Ok(target)
}

fn open_main(
    cx: &mut gpui::AsyncApp,
    app: Rc<Fixture>,
    layout: PathBuf,
    bounds: Bounds<gpui::Pixels>,
) -> Result<gpui::WindowHandle<Root>, String> {
    let mut failure = None;
    let main = cx
        .open_window(scene_window(bounds), |window, cx| {
            cx.new(|cx| match Desktop::new(app, layout, window, cx) {
                Ok(desktop) => Root(Some(desktop)),
                Err(error) => {
                    failure = Some(error);
                    Root(None)
                }
            })
        })
        .map_err(|error| error.to_string())?;
    if let Some(error) = failure {
        let _ = main.update(cx, |_, window, _| window.remove_window());
        return Err(error);
    }
    Ok(main)
}

async fn check_find_menu(
    main: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    use objc2::{
        class, msg_send,
        runtime::{AnyObject, Bool, Sel},
    };

    draw_scene(main.into(), cx)?;
    if probe("close-find").is_some() {
        return Err("Find opened before the Edit menu action".into());
    }
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let menu: *mut AnyObject = msg_send![app, mainMenu];
        let edit: *mut AnyObject =
            msg_send![class!(NSString), stringWithUTF8String: c"Edit".as_ptr()];
        let find: *mut AnyObject =
            msg_send![class!(NSString), stringWithUTF8String: c"Find in Conversation…".as_ptr()];
        let menu = menu.as_ref().ok_or("Missing Desktop menu")?;
        let edit: *mut AnyObject = msg_send![menu, itemWithTitle: edit];
        let edit = edit.as_ref().ok_or("Missing Edit menu")?;
        let submenu: *mut AnyObject = msg_send![edit, submenu];
        let submenu = submenu.as_ref().ok_or("Missing Edit actions")?;
        let item: *mut AnyObject = msg_send![submenu, itemWithTitle: find];
        let item = item.as_ref().ok_or("Missing Find in Conversation")?;
        let action: Option<Sel> = msg_send![item, action];
        let target: *mut AnyObject = msg_send![item, target];
        let enabled: Bool = msg_send![item, isEnabled];
        let action = action.ok_or("Missing Find action")?;
        if target.is_null() || !enabled.as_bool() {
            return Err("No active Find target".into());
        }
        let sent: Bool = msg_send![app, sendAction: action, to: target, from: item];
        if !sent.as_bool() {
            return Err("AppKit refused the Find action".into());
        }
    }
    let controls: &[&str] = if MIRROR_COMPOSER.get() {
        &["close-find", "app-field-find"]
    } else {
        &["close-find"]
    };
    real_backend::wait_for_probes(
        main,
        cx,
        std::time::Instant::now() + Duration::from_secs(3),
        "Edit > Find in Conversation…",
        controls,
    )
    .await?;
    let active = main
        .update(cx, |_, window, _| window.is_window_active())
        .map_err(|error| error.to_string())?;
    if active || activation_requests() != 0 {
        return Err("Find in Conversation activated the offscreen window".into());
    }
    Ok(())
}

async fn press(
    handle: gpui::WindowHandle<Root>,
    id: &str,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    draw_scene(handle.into(), cx)?;
    let [x, y, w, h] = probe(id).ok_or_else(|| format!("Missing {id}"))?;
    cx.update_window(handle.into(), |_, window, cx| {
        if w < 24.
            || h < 24.
            || x < 0.
            || y < 0.
            || px(x + w) > window.viewport_size().width
            || px(y + h) > window.viewport_size().height
        {
            return Err(format!("{id} outside the window: {x},{y} {w}x{h}"));
        }
        click_at(window, cx, x + w / 2., y + h / 2.);
        Ok(())
    })
    .map_err(|e| e.to_string())??;
    real_backend::settle_frames(handle, cx, 3).await;
    draw_scene(handle.into(), cx)
}

fn bounds<const N: usize>(controls: [&str; N]) -> Result<[[f32; 4]; N], String> {
    let mut rects = [[0.; 4]; N];
    for (id, rect) in controls.into_iter().zip(&mut rects) {
        *rect = probe(id)
            .filter(|[_, _, w, h]| *w >= 24. && *h >= 24.)
            .ok_or_else(|| format!("Missing or undersized {id}"))?;
    }
    Ok(rects)
}

pub(super) async fn setup_continuity(
    cx: &mut gpui::AsyncApp,
    output: &std::path::Path,
) -> Result<(), String> {
    use real_backend::settle_frames;
    const DRAFT: &str = "Keep this private · ร่างงาน";
    const POLICY: [&str; 2] = ["composer-approval", "composer-execution"];
    let mut chat = Scene::Streaming.state();
    chat.chat.session.as_mut().unwrap().running = false;
    chat.chat.tool_session = Some(crate::session_tools::Session {
        id: SESSION_ID.into(),
        directory: DIRECTORY.into(),
        workspace_id: None,
        parent_id: None,
        btw: false,
        standalone: false,
    });
    chat.models = pages::models(ui::ModelSource::Session(SESSION_ID.into()));
    let app = Rc::new(Fixture::new(chat.clone()));
    let layout = output.join("continuity/layout.json");
    let surface = cx.update(|cx| Bounds::centered(None, size(px(1440.), px(1000.)), cx));
    let main = open_main(cx, app.clone(), layout, surface)?;
    for (width, theme) in [(950., "light"), (1440., "dark")] {
        main.update(cx, |root, window, cx| {
            root.0.as_mut().unwrap().appearance.theme = theme;
            window.resize(size(px(width), px(900.)));
            cx.notify();
        })
        .map_err(|e| e.to_string())?;
        settle_frames(main, cx, 3).await;
        draw_scene(main.into(), cx)?;
        let controls = bounds(POLICY)?;
        let [footer] = bounds(["status-footer"])?;
        if footer[2] != width
            || controls[0][0] + controls[0][2] > controls[1][0]
            || controls[1][0] + controls[1][2] > width
        {
            return Err(format!(
                "Overlapping or clipped security controls at {width}: {controls:?}, {footer:?}"
            ));
        }
        let [model, chooser] = bounds(["composer-model", "composer-model-menu"])?;
        if model[1] < footer[1]
            || model[1] + model[3] > footer[1] + footer[3]
            || model[0] + model[2] > controls[0][0]
            || chooser[1] + chooser[3] > footer[1]
        {
            return Err(format!(
                "Expected separate model report in the footer and chooser above it at {width}: {model:?}, {chooser:?}, {footer:?}"
            ));
        }
        let approval = cx
            .update_window(main.into(), |_, window, cx| {
                keyboard_focus(POLICY[0], window, cx)
            })
            .map_err(|e| e.to_string())??;
        for (stage, models, expected) in [
            ("loading", Read::Loading, None),
            ("unavailable", Read::Unavailable, None),
            ("failed", Read::Failed("Catalog unavailable".into()), None),
            ("restored", chat.models.clone(), Some(model)),
        ] {
            let mut next = chat.clone();
            next.models = models;
            app.state.replace(Arc::new(next));
            settle_frames(main, cx, 2).await;
            draw_scene(main.into(), cx)?;
            let policy = bounds(POLICY)?;
            let reported = probe("composer-model");
            let [chooser] = bounds(["composer-model-menu"])?;
            let focused = main
                .update(cx, |_, window, _| approval.is_focused(window))
                .map_err(|e| e.to_string())?;
            if policy != controls
                || reported != expected
                || chooser[1] + chooser[3] > footer[1]
                || !focused
            {
                return Err(format!(
                    "Model {stage} at {width}: expected footer model {expected:?}, got {reported:?}; chooser {chooser:?}; policy {controls:?} → {policy:?}; Approval focused: {focused}"
                ));
            }
        }
    }
    main.update(cx, |root, window, cx| {
        let desktop = root.0.as_mut().unwrap();
        window.focus(&desktop.composer.focus_handle(cx), cx);
        if !desktop.composer.set_text(DRAFT) || !desktop.composer.set_selection(5, 4) {
            return Err("Could not select part of the private draft".to_owned());
        }
        desktop.read_composer();
        Ok(())
    })
    .map_err(|e| e.to_string())??;
    settle_frames(main, cx, 3).await;
    let check_draft = |cx: &mut gpui::AsyncApp| -> Result<(), String> {
        main.update(cx, |root, window, cx| {
            let desktop = root.0.as_ref().unwrap();
            if window.is_window_active()
                || !desktop.composer.focus_handle(cx).is_focused(window)
                || !desktop.composer.is_native_first_responder()
                || desktop.composer.selection() != (5, 4)
                || desktop.composer.text() != DRAFT
                || desktop.draft.text() != DRAFT
                || desktop.state.chat.selected_session.as_deref() != Some(SESSION_ID)
            {
                return Err(
                    "Dismissal changed the main Session, native editor focus, draft or selection"
                        .to_owned(),
                );
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?
    };
    check_draft(cx)?;
    press(main, "composer-commands", cx).await?;
    bounds(["composer-destination-18"])?;
    cx.update_window(main.into(), |_, window, cx| key("escape", window, cx))
        .map_err(|e| e.to_string())?;
    settle_frames(main, cx, 3).await;
    check_draft(cx)?;
    if probe("composer-destination-18").is_some() || !app.admissions.borrow().is_empty() {
        return Err("Escape did not dismiss only the composer shortcuts".into());
    }
    check_find_menu(main, cx).await?;
    main.update(cx, |_, window, _| window.remove_window())
        .map_err(|e| e.to_string())
}

fn focused_control(tab: Tab) -> &'static str {
    match tab {
        Tab::Activity => "companion-child-ses_compare",
        Tab::Running => "open-companion-child-ses_contrast",
        Tab::Review => "review-ses_cover-review_print",
        Tab::Changes => "companion-scope",
        Tab::Context => "companion-usage",
    }
}

fn waiting_only(state: &mut State) -> Result<(), String> {
    state
        .chat
        .session
        .as_mut()
        .ok_or("missing session")?
        .running = false;
    if let Read::Ready(rail) = &mut state.sessions {
        for row in &mut rail.value.items {
            row.running = false;
        }
    }
    if let Read::Ready(transcript) = &mut state.chat.transcript {
        for message in &mut transcript.value {
            message.streaming = false;
        }
    }
    let mut waiting = activity(Tab::Running, false);
    waiting.children.retain(|child| child.status == "waiting");
    waiting.total = 1;
    waiting.active_total = 1;
    waiting.shells.clear();
    waiting.subagent_next = None;
    state
        .companion
        .as_mut()
        .ok_or("missing inspector")?
        .activity = Read::Ready(waiting);
    Ok(())
}

fn journey(
    step: usize,
    root: &gpui::Entity<Root>,
    snapshots: &Snapshots,
    focus: &mut Option<FocusHandle>,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    let desktop = root.read(cx).0.as_ref().ok_or("no inspector")?;
    let tab = desktop.companion.state.tab;
    if let Some((before, after)) = [
        (Tab::Activity, Tab::Review),
        (Tab::Review, Tab::Changes),
        (Tab::Changes, Tab::Context),
        (Tab::Context, Tab::Running),
    ]
    .get(step)
    {
        if &tab != before {
            return Err(format!("expected {before:?}, got {tab:?}"));
        }
        let (x, y) = center(&format!("companion-tab-{}", after.label()), window)?;
        click_at(window, cx, x, y);
        return Ok(());
    }
    if tab != Tab::Running {
        return Err("Running selection lost".into());
    }
    if step == 4 {
        let sender = desktop.sender.clone();
        *focus = Some(keyboard_focus("companion-child-ses_contrast", window, cx)?);
        window.refresh();
        window.draw(cx).clear(cx);
        let before = sender.len();
        key("enter", window, cx);
        let sent = sender.len().saturating_sub(before);
        if sent != 1 {
            return Err(format!("one Enter dispatched {sent} actions, expected 1"));
        }
        return Ok(());
    }
    if !focus
        .as_ref()
        .is_some_and(|target| target.is_focused(window))
        || desktop.companion.expanded_child.as_deref() != Some("ses_contrast")
        || probe("open-companion-child-ses_contrast").is_none()
    {
        return Err(format!(
            "child disclosure or focus lost at step {step}: focused={}, expanded={:?}, opener={:?}",
            focus
                .as_ref()
                .is_some_and(|target| target.is_focused(window)),
            desktop.companion.expanded_child,
            probe("open-companion-child-ses_contrast")
        ));
    }
    if probe("companion-reconnecting").is_some() != (step == 7)
        || probe("refresh-companion-activity").is_some()
    {
        return Err(format!(
            "unexpected reconnect notice or Refresh at step {step}"
        ));
    }
    let mut next = snapshots.snapshot();
    let state = Arc::make_mut(&mut next);
    match step {
        5 => {
            let Read::Ready(rows) = &mut state.chat.transcript else {
                return Err("missing transcript".into());
            };
            let reply = rows.value.last_mut().ok_or("missing streaming response")?;
            reply.text.push_str(" Checking the final caption.");
            reply.parts = vec![ui::MessagePart::Text(reply.text.clone())];
        }
        6 => state.connection.phase = ui::ConnectionPhase::Reconnecting,
        7 => {
            state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 2,
                version: "synthetic fixture".into(),
                pid: 101,
            };
            let owner = model::Owner::current(state).ok_or("no reconnected owner")?;
            state
                .companion
                .as_mut()
                .ok_or("missing inspector")?
                .rebind_owner(owner);
        }
        8 => {
            waiting_only(state)?;
        }
        _ => unreachable!(),
    }
    *snapshots.0.borrow_mut() = next;
    root.update(cx, |root, cx| {
        root.0
            .as_mut()
            .expect("mounted inspector")
            .refresh(window, cx);
        cx.notify();
    });
    Ok(())
}

fn validate(
    desktop: &Desktop,
    tab: Tab,
    case: Case,
    focus: Option<&FocusHandle>,
    requested: gpui::Size<gpui::Pixels>,
    window: &Window,
    cx: &App,
) -> Result<(), String> {
    let [x, y, w, h] = probe("companion").ok_or("missing inspector")?;
    if window.viewport_size() != requested
        || x.abs() > 1.
        || y.abs() > 1.
        || (x + w - f32::from(requested.width)).abs() > 1.
        || (y + h - f32::from(requested.height)).abs() > 1.
    {
        return Err(format!(
            "expected {requested:?}, got window {:?}, inspector {:?}",
            window.viewport_size(),
            probe("companion")
        ));
    }
    let waiting_only = tab == Tab::Activity && matches!(case, Case::Journey | Case::Waiting);
    if waiting_only && probe("companion-tab-Running").is_some() {
        return Err(format!(
            "Running stayed visible after work ended: waiting-only child, active_total=1, total=1, no more pages, no shells, session idle; selected {:?}, expected Activity",
            desktop.companion.state.tab
        ));
    }
    if !desktop.companion.state.open
        || desktop.companion.state.tab != tab
        || desktop.atelier_view != crate::atelier::View::Focus
    {
        return Err(format!(
            "expected Focus {tab:?}, got {:?}",
            desktop.companion.state.tab
        ));
    }
    for visible in Tab::tabs(!waiting_only) {
        center(&format!("companion-tab-{}", visible.label()), window)?;
    }
    center("companion-close", window)?;
    if case == Case::Expanded
        && !focus.is_some_and(|handle| {
            handle.is_focused(window) && desktop.companion.focus.contains_focused(window, cx)
        })
    {
        return Err("expanded control lost focus".into());
    }
    if tab == Tab::Context {
        if case == Case::Summary {
            center("companion-policy", window)?;
        }
        if case == Case::Expanded {
            center("companion-context-category-chart", window)?;
            center("companion-usage", window)?;
        } else if probe("companion-context-category-chart").is_some() {
            return Err("unexpected context chart".into());
        }
    }
    if tab == Tab::Review
        && matches!(case, Case::Expanded | Case::Waiting)
        && desktop.request.is_none()
    {
        return Err("review editor did not open".into());
    }
    if tab == Tab::Review
        && desktop.inspector_review_open() != matches!(case, Case::Expanded | Case::Waiting)
    {
        return Err("Review editor does not match explicit activation".into());
    }
    Ok(())
}

fn scroll_context(
    root: &gpui::Entity<Root>,
    focus: Option<&FocusHandle>,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    let top = probe("companion-usage").ok_or("missing companion-usage")?[1];
    window.dispatch_event(
        gpui::PlatformInput::Scroll(gpui::ScrollEvent {
            position: gpui::point(px(120.), px(250.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-4000.))),
            ..Default::default()
        }),
        cx,
    );
    window.refresh();
    window.draw(cx).clear(cx);
    let desktop = root
        .read(cx)
        .0
        .as_ref()
        .ok_or("lost inspector after scrolling")?;
    let after = probe("companion-usage").ok_or("missing companion-usage")?[1];
    center("companion-policy", window)?;
    if after >= top
        || !window.last_input_was_keyboard()
        || !focus.is_some_and(|target| target.is_focused(window))
        || !desktop.companion.expanded.contains(&"Estimated input")
        || !desktop.companion.expanded.contains(&"Compaction history")
        || desktop.companion.state.tab != Tab::Context
    {
        return Err(format!(
            "Context scroll or retained focus/disclosures failed: usage top {top} -> {after}"
        ));
    }
    Ok(())
}

fn save(stem: &std::path::Path, tab: Tab, case: Case, window: &Window) -> Result<(), String> {
    let image = window
        .render_to_image()
        .map_err(|error| error.to_string())?;
    let size = window.viewport_size();
    let manifest = json!({
        "scene": stem.file_stem().and_then(|s| s.to_str()),
        "capture": "metal-content",
        "synthetic": true,
        "surface": "companion_panel",
        "tab": tab.label(),
        "viewport": [f32::from(size.width), f32::from(size.height)],
        "keyboardFocus": (case == Case::Expanded).then(|| focused_control(tab)),
        "backingScale": window.scale_factor(),
        "rasterSize": [image.width(), image.height()],
        "geometry": GEOMETRY.with(|geometry| geometry.borrow().clone())
    });
    image
        .save(stem.with_extension("png"))
        .map_err(|error| error.to_string())?;
    fs::write(stem.with_extension("json"), manifest.to_string()).map_err(|error| error.to_string())
}

fn request_window_display(field: &Input) -> Option<()> {
    use objc2::{
        class, msg_send,
        runtime::{AnyObject, Bool},
        sel,
    };
    let native = field.native_window().cast::<AnyObject>();
    unsafe {
        let content: *mut AnyObject = msg_send![native.as_ref()?, contentView];
        let children: *mut AnyObject = msg_send![content, subviews];
        let count: usize = msg_send![children, count];
        for index in 0..count {
            let view: *mut AnyObject = msg_send![children, objectAtIndex: index];
            let layer: *mut AnyObject = msg_send![view, layer];
            if let Some(layer) = layer.as_ref() {
                let metal: Bool = msg_send![layer, isKindOfClass: class!(CAMetalLayer)];
                if metal.as_bool() {
                    let _: () = msg_send![layer, setNeedsDisplay];
                    let _: () = msg_send![layer, performSelector: sel!(display), withObject: std::ptr::null::<AnyObject>(), afterDelay: 0.0_f64];
                    return Some(());
                }
            }
        }
    }
    None
}

fn input_step(
    step: usize,
    root: &gpui::Entity<Root>,
    snapshots: &Snapshots,
    extra: impl Fn(&str) -> PathBuf,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    use objc2::{msg_send, runtime::AnyObject};
    const DRAFT: &str = "Use the short caption";
    if step == 3 {
        let answer = ui::Answer {
            revision: 1,
            selected_session_id: SESSION_ID.into(),
            owner_session_id: "ses_contrast".into(),
            request_id: "review_caption".into(),
            decision: ui::Decision::Review(ui::ReviewDecision::Question(vec![vec![DRAFT.into()]])),
        };
        if snapshots.1.borrow().as_slice() != std::slice::from_ref(&answer)
            || probe("submit-answers").is_some()
        {
            return Err(
                "Expected one scoped Review answer from Enter and no duplicate action".into(),
            );
        }
        root.update(cx, |root, cx| {
            root.0
                .as_mut()
                .unwrap()
                .settle_review_answer(ui::ChildAnswerResult {
                    attempt: 1,
                    revision: answer.revision,
                    selected_session_id: answer.selected_session_id,
                    owner_session_id: answer.owner_session_id,
                    request_id: answer.request_id,
                    outcome: Err(workspace::WorkspaceError::NotSent("Connection lost")),
                });
            cx.notify();
        });
        return Ok(());
    }
    let desktop = root.read(cx).0.as_ref().ok_or("Missing inspector")?;
    let field = desktop
        .inputs
        .get("request-field-0")
        .ok_or("Missing Review input")?;
    if step == 1 {
        if !field.focus_handle(cx).is_focused(window) || !field.is_native_first_responder() {
            return Err("Review input did not receive GPUI and AppKit focus".into());
        }
        let native = field.native_window().cast::<AnyObject>();
        let draft = std::ffi::CString::new(DRAFT).unwrap();
        unsafe {
            let editor: *mut AnyObject = msg_send![native, firstResponder];
            let string: *mut AnyObject =
                msg_send![objc2::class!(NSString), stringWithUTF8String: draft.as_ptr()];
            let _: () = msg_send![editor, insertText: string];
        }
        return Ok(());
    }
    if field.text() != if step == 0 { "" } else { DRAFT }
        || snapshots.1.borrow().len() != usize::from(step > 3)
        || probe("disabled-Send answer").is_some() != (step == 0)
        || probe("submit-answers").is_some() != (step != 0)
    {
        return Err(format!("Unexpected Review draft or action at step {step}"));
    }
    if step == 4 {
        return Ok(());
    }
    let native = field.native_window().cast::<AnyObject>();
    if native.is_null() {
        return Err("Review input is not attached to its window".into());
    }
    let number: isize = unsafe { msg_send![native, windowNumber] };
    let path = extra(match step {
        0 => "review-input-blank",
        2 => "review-input-filled",
        _ => "review-input-not-sent",
    })
    .with_extension("png");
    if number <= 0 || path.exists() {
        return Err("Expected a visible Review fixture and a new capture path".into());
    }
    let status = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-o", &format!("-l{number}")])
        .arg(&path)
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() || !path.is_file() {
        return Err(format!("Review window capture failed: {status}"));
    }
    if step == 0 {
        window.focus(&field.focus_handle(cx), cx);
        return Ok(());
    }
    if step == 5 {
        let filled = extra("review-input-filled").with_extension("png");
        if fs::read(path).map_err(|error| error.to_string())?
            == fs::read(filled).map_err(|error| error.to_string())?
        {
            return Err("Review window still shows the frame before submission".into());
        }
        return Ok(());
    }
    save(
        &extra("review-input-metal"),
        Tab::Review,
        Case::Waiting,
        window,
    )?;
    center("submit-answers", window)?;
    if !field.is_native_first_responder() {
        return Err("Review field lost focus before Enter".into());
    }
    unsafe {
        let editor: *mut AnyObject = msg_send![native, firstResponder];
        let _: () = msg_send![editor, doCommandBySelector: objc2::sel!(insertNewline:)];
    }
    Ok(())
}

fn review_step(
    step: usize,
    root: &gpui::Entity<Root>,
    snapshots: &Snapshots,
    extra: impl Fn(&str) -> PathBuf,
    window: &mut Window,
    cx: &mut App,
) -> Result<(), String> {
    let stage = match step {
        2 => "review-sending",
        3 => "review-not-sent",
        4 => "review-retry",
        _ => "review-unconfirmed",
    };
    let sent = if step <= 3 { 1 } else { 2 };
    let answer = ui::Answer {
        revision: 1,
        selected_session_id: SESSION_ID.into(),
        owner_session_id: "ses_cover".into(),
        request_id: "review_print".into(),
        decision: ui::Decision::Review(ui::ReviewDecision::Permission(ui::Allow::Reject)),
    };
    if *snapshots.1.borrow() != vec![answer.clone(); sent] || probe("Deny").is_some() != (step == 3)
    {
        return Err(format!(
            "{stage}: unexpected submission count, target, or decision availability"
        ));
    }
    save(&extra(stage), Tab::Review, Case::Summary, window)?;
    if step == 3 {
        let (x, y) = center("Deny", window)?;
        click_at(window, cx, x, y);
    } else if step < 5 {
        let outcome = if step == 2 {
            workspace::WorkspaceError::NotSent("Connection lost")
        } else {
            workspace::WorkspaceError::NotConfirmed("Awaiting result")
        };
        root.update(cx, |root, cx| {
            root.0
                .as_mut()
                .unwrap()
                .settle_review_answer(ui::ChildAnswerResult {
                    attempt: sent as u64,
                    revision: answer.revision,
                    selected_session_id: answer.selected_session_id,
                    owner_session_id: answer.owner_session_id,
                    request_id: answer.request_id,
                    outcome: Err(outcome),
                });
            cx.notify();
        });
    }
    Ok(())
}

pub(super) fn capture(name: &str, output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let review_input = name == "review-input";
    let foreground = review_input
        .then(|| Foreground::require("focus-review-input"))
        .transpose()?;
    let (tab, case) = Case::parse(if review_input { "review-waiting" } else { name })?;
    let invalid = "Focus inspector needs 320xHEIGHT or 440xHEIGHT, 600–4000pt tall";
    let (width, height) = viewport
        .unwrap_or("440x1008")
        .split_once('x')
        .ok_or(invalid)?;
    let width = width.parse::<u16>().map_err(|_| invalid)?;
    let height = height.parse::<u16>().map_err(|_| invalid)?;
    if !matches!(width, 320 | 440) || !(600..=4000).contains(&height) {
        return Err(invalid.into());
    }
    let requested = size(px(f32::from(width)), px(f32::from(height)));
    fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let stem = output.join(format!("stitch-focus-{name}-{width}x{height}"));
    let bottom = output.join(format!(
        "stitch-focus-context-expanded-bottom-{width}x{height}"
    ));
    let mut initial = state(tab, case);
    if tab == Tab::Activity && case == Case::Waiting {
        waiting_only(&mut initial)?;
    }
    let snapshots = Rc::new(Snapshots(
        RefCell::new(Arc::new(initial)),
        RefCell::default(),
        RefCell::default(),
    ));
    fn fail(error: impl std::fmt::Display) -> ! {
        eprintln!("Focus inspector capture failed: {error}");
        std::process::exit(1);
    }
    let outcome = Rc::new(RefCell::new(Err("Focus fixture exited early".to_owned())));
    let result = outcome.clone();
    let start = move |cx: &mut App| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        cx.set_quit_mode(QuitMode::Explicit);
        let bounds = Bounds::centered(None, requested, cx);
        let app = snapshots.clone();
        let layout = output.join("fixture-preferences").join("layout.json");
        let window = cx.open_window(
            foreground.map_or_else(|| scene_window(bounds), |manual| manual.window(bounds)),
            move |window, cx| {
                window.resize(requested);
                let root = cx.new(|cx| match Desktop::new(app, layout, window, cx) {
                    Ok(mut desktop) => {
                        open(&mut desktop, tab, case, window, cx);
                        Root(Some(desktop))
                    }
                    Err(error) => fail(error),
                });
                cx.new(|_| Inspector(root))
            },
        );
        let window = match window {
            Ok(window) => window,
            Err(error) => fail(error),
        };
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let mut focus = None;
            let steps = match case {
                Case::Waiting if review_input => 5,
                Case::Journey => 9,
                Case::Error if tab == Tab::Context => 3,
                Case::Expanded if tab == Tab::Review => 5,
                Case::Expanded if tab == Tab::Changes => 4,
                Case::Expanded => 1,
                _ => 0,
            };
            for step in 0..=steps {
                if review_input && matches!(step, 0 | 2 | 5) {
                    let scheduled = cx.update_window(window.into(), |view, window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                        let inspector = view.downcast::<Inspector>().ok()?;
                        let field = inspector
                            .read(cx)
                            .0
                            .read(cx)
                            .0
                            .as_ref()?
                            .inputs
                            .get("request-field-0")?;
                        request_window_display(field)
                    });
                    if !matches!(scheduled, Ok(Some(()))) {
                        fail("Missing Review window backing layer");
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                let frame = cx.update_window(window.into(), |view, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                    let inspector = view
                        .downcast::<Inspector>()
                        .map_err(|_| "missing inspector view")?;
                    let root = inspector.read(cx).0.clone();
                    let extra = |suffix: &str| {
                        output.join(format!("stitch-focus-{suffix}-{width}x{height}"))
                    };
                    if tab == Tab::Context && case == Case::Error {
                        let desktop = root.read(cx).0.as_ref().ok_or("missing inspector")?;
                        validate(desktop, tab, case, focus.as_ref(), requested, window, cx)?;
                        let calls = snapshots.2.take();
                        let target = match step {
                            0 => {
                                save(&stem, tab, case, window)?;
                                "retry-context-report"
                            }
                            1 if calls == [Intent::Refresh] => "refresh-context",
                            2 if matches!(
                                calls.as_slice(),
                                [
                                    Intent::ReadCompanion(model::Request {
                                        query: model::Query::Activity,
                                        ..
                                    }),
                                    Intent::ReadCompanion(model::Request {
                                        query: model::Query::Context,
                                        ..
                                    }),
                                    Intent::Refresh
                                ]
                            ) =>
                            {
                                "companion-usage"
                            }
                            3 if calls == [Intent::Show(Page::Usage)] => return Ok(()),
                            _ => {
                                return Err(format!(
                                    "unexpected Context intents at step {step}: {calls:?}"
                                ));
                            }
                        };
                        let (x, y) = center(target, window)?;
                        click_at(window, cx, x, y);
                        return Ok(());
                    }
                    if case == Case::Journey && step < steps {
                        if let Some(stage) = match step {
                            6 => Some("running-streaming"),
                            7 => Some("running-reconnecting"),
                            8 => Some("running-reconnected"),
                            _ => None,
                        } {
                            save(&extra(stage), Tab::Running, case, window)?;
                        }
                        return journey(step, &root, &snapshots, &mut focus, window, cx);
                    }
                    if case == Case::Expanded && step == 0 {
                        focus = Some(keyboard_focus(focused_control(tab), window, cx)?);
                        return Ok(());
                    }
                    if case == Case::Expanded && step > 1 {
                        if tab == Tab::Review {
                            return review_step(step, &root, &snapshots, extra, window, cx);
                        }
                        if tab == Tab::Changes {
                            if step == 2 {
                                center("companion-turn-2", window)?;
                                save(&extra("changes-scope"), tab, Case::Summary, window)?;
                            }
                            if step == 4 {
                                center("captured-diff-unified", window)?;
                                return save(&extra("changes-view"), tab, Case::Summary, window);
                            }
                            let (x, y) = center(
                                if step == 2 {
                                    "companion-scope"
                                } else {
                                    "companion-changes-view"
                                },
                                window,
                            )?;
                            click_at(window, cx, x, y);
                            return Ok(());
                        }
                    }
                    let desktop = root
                        .read(cx)
                        .0
                        .as_ref()
                        .ok_or("inspector did not initialize")?;
                    validate(desktop, tab, case, focus.as_ref(), requested, window, cx)?;
                    if review_input {
                        return input_step(step, &root, &snapshots, extra, window, cx);
                    }
                    save(&stem, tab, case, window)?;
                    if case == Case::Expanded && matches!(tab, Tab::Review | Tab::Changes) {
                        let (x, y) = center(
                            if tab == Tab::Review {
                                "Deny"
                            } else {
                                "companion-scope"
                            },
                            window,
                        )?;
                        click_at(window, cx, x, y);
                    }
                    if tab == Tab::Context && case == Case::Expanded {
                        scroll_context(&root, focus.as_ref(), window, cx)?;
                        save(&bottom, tab, case, window)?;
                    }
                    Ok(())
                });
                match frame {
                    Err(error) => fail(error),
                    Ok(Err(error)) => fail(error),
                    Ok(Ok(())) if step == steps => break,
                    Ok(Ok(())) => {}
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            *result.borrow_mut() = Ok(());
            cx.update(|cx| cx.quit());
        })
        .detach();
    };
    if let Some(manual) = foreground {
        manual.run(start);
    } else {
        offscreen::run(outcome.clone(), start);
    }
    outcome.replace(Ok(()))
}

fn model_tasks(tasks: &serde_json::Value) -> Result<Vec<model::Todo>, String> {
    Ok(tasks
        .as_array()
        .ok_or("synthetic tasks")?
        .iter()
        .map(|task| model::Todo {
            status: task["status"].as_str().unwrap_or_default().into(),
            content: task["content"].as_str().unwrap_or_default().into(),
        })
        .collect())
}
