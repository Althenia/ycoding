use super::*;
use crate::interaction::{Generation, Image};
use crate::live_control::{Live, Report, Task};
use serde_json::json;

const GENERATION: &str = "cf3aa01e-85ca-42fd-af3a-dd706075cb34";

fn owner() -> Owner {
    Owner {
        revision: 7,
        session: crate::session_tools::Session {
            id: "ses_fixture".into(),
            directory: "/synthetic".into(),
            workspace_id: None,
            parent_id: None,
            btw: false,
            standalone: false,
        },
    }
}

fn generation() -> Generation {
    Generation(GENERATION.into())
}

fn view(status: Status, busy: Option<Mutation>, report: Option<Report>) -> View {
    View {
        owner: owner(),
        local: true,
        status: Read::Ready(status),
        revealed: None,
        preview: Read::<Arc<Image>>::Unavailable,
        busy,
        notice: None,
        live: Some(Live {
            mode: Mode::WorkWithMe,
            machine: Some("Synthetic Mac".into()),
            task: Some(Task {
                intent: 2,
                step: Some("highlight".into()),
                outcome: Some(Phase::Dispatched),
                summary: Some("Moved Parallel jobs".into()),
                anchor: Some("msg_prompt".into()),
                agent: Some("build".into()),
                decisions: 1,
                voice: None,
            }),
            unsupported: false,
        }),
        report,
        pill_action: None,
    }
}

fn active() -> Status {
    Status::Active {
        platform: Platform::Macos,
        generation: generation(),
        label: "Selected macOS window".into(),
    }
}

struct Harness {
    view: View,
    open: bool,
    voice: Voice,
    transcript: Transcript,
    focus: FocusHandle,
    trace: Rc<RefCell<Vec<Action>>>,
    voice_ready: bool,
    voice_route: String,
    voice_setup_issue: Option<String>,
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let trace = self.trace.clone();
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .child(div().relative().w_full().h(px(48.)).child(panel(
                &Model {
                    view: &self.view,
                    open: self.open,
                    target: Target::MacWindow,
                    mode: Mode::WorkWithMe,
                    voice: &self.voice,
                    transcript: &self.transcript,
                    microphone: Access::Unknown,
                    height: px(600.),
                    voice_ready: self.voice_ready,
                    voice_route: self.voice_route.clone(),
                    voice_setup_issue: self.voice_setup_issue.clone(),
                },
                None,
                presentation::shell_palette("dark", true),
                Rc::new(move |action| trace.borrow_mut().push(action)),
            )))
    }
}

fn mount(
    cx: &mut gpui::TestAppContext,
    view: View,
    open: bool,
) -> (
    gpui::Entity<Harness>,
    &mut gpui::VisualTestContext,
    Rc<RefCell<Vec<Action>>>,
) {
    let trace = Rc::new(RefCell::new(vec![]));
    let actions = trace.clone();
    let (harness, cx) = cx.add_window_view(move |window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Harness {
            view,
            open,
            voice: Voice::Off,
            transcript: Transcript::default(),
            focus,
            trace: actions,
            voice_ready: true,
            voice_route: "OpenAI Live · work".into(),
            voice_setup_issue: None,
        }
    });
    cx.run_until_parked();
    (harness, cx, trace)
}

fn sent(trace: &Rc<RefCell<Vec<Action>>>) -> Vec<Command> {
    trace
        .borrow()
        .iter()
        .filter_map(|action| match action {
            Action::Send(sent, command) if *sent == owner() => Some(command.clone()),
            _ => None,
        })
        .collect()
}

fn click(cx: &mut gpui::VisualTestContext, id: &'static str) {
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("{id} is not rendered"));
    cx.simulate_click(bounds.center(), Default::default());
}

#[gpui::test]
fn stop_control_stays_reachable_without_a_shortcut_in_every_engaged_state(
    cx: &mut gpui::TestAppContext,
) {
    let paused = Status::Paused {
        platform: Platform::Macos,
        generation: generation(),
        label: "Selected macOS window".into(),
        reason: PauseReason::UserTakeover,
    };
    let pending = Status::Pending {
        platform: Platform::Macos,
        generation: generation(),
    };
    for (status, busy, open) in [
        (pending, None, false),
        (active(), None, false),
        (active(), Some(Mutation::Steer), true),
        (active(), Some(Mutation::Pause), true),
        (active(), Some(Mutation::StopAction), true),
        (paused, None, true),
    ] {
        let (_, cx, trace) = mount(cx, view(status, busy, None), open);
        click(cx, "live-stop-control");
        assert_eq!(sent(&trace), [Command::Stop(generation())]);
    }
    let (_, cx, _) = mount(cx, view(active(), Some(Mutation::Stop), None), true);
    assert!(
        cx.debug_bounds("live-stop-control").is_none(),
        "Stop control is not offered twice while it is settling"
    );
}

#[gpui::test]
fn the_hidden_strip_reaches_stop_control_by_keyboard(cx: &mut gpui::TestAppContext) {
    let (_, cx, trace) = mount(cx, view(active(), None, None), false);
    for _ in 0..3 {
        cx.update(|window, cx| window.focus_next(cx));
    }
    cx.simulate_keystrokes("enter");
    assert_eq!(sent(&trace), [Command::Stop(generation())]);
    assert!(cx.debug_bounds("live-takeover").is_none());
    assert!(cx.debug_bounds("live-mode-attended").is_none());
}

#[gpui::test]
fn takeover_pauses_and_a_paused_task_needs_an_explicit_resume(cx: &mut gpui::TestAppContext) {
    let (harness, cx, trace) = mount(cx, view(active(), None, None), true);
    assert!(cx.debug_bounds("live-resume").is_none());
    assert!(cx.debug_bounds("live-decision").is_some());
    assert!(cx.debug_bounds("live-outcome").is_some());
    click(cx, "live-takeover");
    assert_eq!(sent(&trace), [Command::Pause(generation())]);
    cx.update(|_, cx| {
        harness.update(cx, |harness, cx| {
            harness.view.status = Read::Ready(Status::Paused {
                platform: Platform::Macos,
                generation: generation(),
                label: "Selected macOS window".into(),
                reason: PauseReason::UserTakeover,
            });
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("live-takeover").is_none());
    trace.borrow_mut().clear();
    click(cx, "live-resume");
    assert_eq!(sent(&trace), [Command::Resume(generation())]);
    trace.borrow_mut().clear();
    click(cx, "live-stop-action");
    assert_eq!(sent(&trace), [Command::StopAction(generation())]);
}

#[gpui::test]
fn setup_names_missing_permissions_and_blocks_start_only_for_control_gaps(
    cx: &mut gpui::TestAppContext,
) {
    let missing = Report::parse(&json!({
        "capabilities": {"accessibility": "missing", "helperAttended": "granted"},
        "destinations": {"planner": {"kind": "local"}, "visual": {"kind": "off"}},
        "machine": "Synthetic Mac"
    }));
    let (_, cx, trace) = mount(cx, view(Status::Unavailable, None, Some(missing)), true);
    assert!(cx.debug_bounds("live-gaps").is_some());
    assert!(cx.debug_bounds("live-stop-control").is_none());
    click(cx, "live-start");
    assert!(sent(&trace).is_empty(), "a missing permission blocks Start");
    let granted = Report::parse(&json!({
        "capabilities": {"accessibility": "granted", "helperAttended": "granted"}
    }));
    let (_, cx, trace) = mount(cx, view(Status::Unavailable, None, Some(granted)), true);
    assert!(cx.debug_bounds("live-gaps").is_none());
    click(cx, "live-mode-show-me");
    click(cx, "live-start");
    assert!(
        trace
            .borrow()
            .iter()
            .any(|action| matches!(action, Action::Mode(Mode::ShowMe)))
    );
    assert_eq!(
        sent(&trace),
        [Command::Live(Request::Macos, Mode::WorkWithMe)]
    );
}

#[test]
fn status_lines_name_the_mode_target_and_who_has_control() {
    let line = |status, busy| {
        let view = view(status, busy, None);
        let model = Model {
            view: &view,
            open: true,
            target: Target::MacWindow,
            mode: Mode::WorkWithMe,
            voice: &Voice::Off,
            transcript: &Transcript::default(),
            microphone: Access::Unknown,
            height: px(600.),
            voice_ready: true,
            voice_route: "OpenAI Live · work".into(),
            voice_setup_issue: None,
        };
        status_line(&model).0
    };
    assert_eq!(line(active(), None), "Work with me · Mac window · Active");
    assert_eq!(
        line(
            Status::Paused {
                platform: Platform::Chrome,
                generation: generation(),
                label: "Selected Chrome tab".into(),
                reason: PauseReason::UserTakeover,
            },
            None
        ),
        "Work with me · Chrome tab · Stepped back"
    );
    assert_eq!(line(active(), Some(Mutation::Stop)), "Stopping control…");
}

#[gpui::test]
fn disabled_voice_blocks_listen_and_keeps_stop_controls_reachable(cx: &mut gpui::TestAppContext) {
    let issue = "voice.openai.profile is not set. Add an OpenAI API-key profile in Integrations, then set voice.openai.profile in ycoding.json.";
    let (harness, cx, trace) = mount(cx, view(active(), None, None), true);
    harness.update(cx, |harness, cx| {
        harness.voice_ready = false;
        harness.voice_route = format!("Disabled · {issue}");
        harness.voice_setup_issue = Some(issue.into());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("live-voice-route").is_some());
    assert!(cx.debug_bounds("live-listen").is_some());
    assert!(cx.debug_bounds("live-stop-control").is_some());
    click(cx, "live-listen");
    assert!(
        !trace
            .borrow()
            .iter()
            .any(|action| matches!(action, Action::Listen(_))),
        "disabled voice must never emit Action::Listen"
    );
}
