use super::*;
use crate::interaction::{Call, Flow, Generation, Image, Output};
use crate::live_control::{Live, Phase, Report, Task};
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

fn view(status: Read<Status>, report: Option<Report>) -> View {
    View {
        owner: owner(),
        local: true,
        status,
        revealed: None,
        preview: Read::<Arc<Image>>::Unavailable,
        busy: None,
        notice: None,
        live: Some(Live {
            mode: Mode::WorkWithMe,
            task: Some(Task {
                intent: 2,
                step: Some("highlight".into()),
                outcome: Some(Phase::Dispatched),
                summary: Some("Moved Parallel jobs".into()),
                anchor: Some("msg_prompt".into()),
                decisions: 1,
                voice: None,
            }),
        }),
        report,
        pill_action: None,
        last_engaged: None,
    }
}

fn active() -> Read<Status> {
    Read::Ready(Status::Active {
        platform: Platform::Macos,
        generation: generation(),
        label: "Selected macOS window".into(),
    })
}

fn pill_report(pill: bool) -> Report {
    Report::parse(&json!({
        "pill": pill,
        "capabilities": {
            "accessibility": "granted",
            "helperAttended": "granted"
        }
    }))
}

#[test]
fn pill_available_requires_requestable_view_and_pill_capability() {
    assert!(pill_available(&view(
        Read::Ready(Status::Unavailable),
        Some(pill_report(true))
    )));
    assert!(!pill_available(&view(
        Read::Ready(Status::Unavailable),
        Some(pill_report(false))
    )));
    assert!(!pill_available(&view(
        Read::Ready(Status::Unavailable),
        None
    )));
    assert!(!pill_available(&view(
        Read::Loading,
        Some(pill_report(true))
    )));
    assert!(!pill_available(&view(active(), Some(pill_report(true)))));
}

#[test]
fn pill_unavailable_reason_explains_each_fallback_state() {
    assert_eq!(
        pill_unavailable_reason(&view(Read::Loading, Some(pill_report(false)))),
        "Live control is checking availability…"
    );
    assert_eq!(
        pill_unavailable_reason(&view(Read::Failed("timeout".into()), None)),
        "Live control status could not be read."
    );
    assert_eq!(
        pill_unavailable_reason(&view(active(), Some(pill_report(false)))),
        "Live control is already active on this Mac."
    );
    assert_eq!(
        pill_unavailable_reason(&view(
            Read::Ready(Status::Unavailable),
            Some(pill_report(false))
        )),
        "Live control is unavailable on this connection."
    );
}

#[test]
fn entry_tooltip_falls_back_to_unavailable_reason_before_voice_issue() {
    let voice_issue = "Voice is not configured.";
    let unavailable = view(Read::Ready(Status::Unavailable), Some(pill_report(false)));
    assert_eq!(
        entry_tooltip(&unavailable, false, voice_issue),
        "Live control. Live control is unavailable on this connection."
    );
    let available = view(Read::Ready(Status::Unavailable), Some(pill_report(true)));
    assert_eq!(
        entry_tooltip(&available, false, voice_issue),
        "Live control. Voice is not configured."
    );
    assert_eq!(entry_tooltip(&available, true, voice_issue), "Live control");
    let running = view(active(), Some(pill_report(false)));
    assert_eq!(entry_tooltip(&running, true, voice_issue), "Live control");
}

#[test]
fn missing_capability_notice_lists_missing_grant_and_settings_url() {
    let report = Report::parse(&json!({
        "pill": false,
        "capabilities": {
            "accessibility": "granted",
            "screenRecording": "missing"
        }
    }));
    let missing_view = view(
        Read::Ready(Status::Stopped {
            platform: Platform::Macos,
            generation: generation(),
            reason: crate::interaction::StopReason::Permission,
            cleanup: crate::interaction::Cleanup::Complete,
        }),
        Some(report),
    );
    let (notice, url) = missing_capability_notice(&missing_view).unwrap();
    assert!(notice.contains("Screen Recording"));
    assert!(notice.contains("not replayed"));
    assert_eq!(
        url,
        Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
    );
    let mic_report = Report::parse(&json!({
        "pill": false,
        "capabilities": {
            "microphone": "missing"
        }
    }));
    let mic_view = view(Read::Ready(Status::Unavailable), Some(mic_report));
    let (mic_notice, mic_url) = missing_capability_notice(&mic_view).unwrap();
    assert!(mic_notice.contains("Microphone"));
    assert_eq!(
        mic_url,
        Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
    );
}

#[test]
fn screen_target_maps_all_seven_live_control_screens_and_excludes_others() {
    assert_eq!(screen_target_for_id(31), Some(ScreenTarget::Pill));
    assert_eq!(screen_target_for_id(32), Some(ScreenTarget::ActivePill));
    assert_eq!(screen_target_for_id(33), Some(ScreenTarget::DrawOnScreen));
    assert_eq!(screen_target_for_id(43), Some(ScreenTarget::DrawingTools));
    assert_eq!(screen_target_for_id(48), Some(ScreenTarget::MacAccessOff));
    assert_eq!(screen_target_for_id(115), Some(ScreenTarget::MacSetup));
    assert_eq!(
        screen_target_for_id(116),
        Some(ScreenTarget::ManualTakeover)
    );
    for other in [0, 28, 30, 34, 42, 44, 47, 49, 58, 114, 117] {
        assert_eq!(screen_target_for_id(other), None);
    }
}

#[test]
fn background_window_pause_never_labels_the_operator_as_taking_over() {
    let mut held = view(
        Read::Ready(Status::Paused {
            platform: Platform::Macos,
            generation: generation(),
            label: "Synthetic window".into(),
            reason: PauseReason::ForegroundRequired,
        }),
        Some(pill_report(true)),
    );
    held.live.as_mut().unwrap().mode = Mode::Background;
    assert_ne!(pill_visual_state(&held), PillVisual::Takeover);
    assert_eq!(pill_status_copy(&held), "Paused · Window needs attention");
}

#[test]
fn pill_visual_state_never_fakes_active_or_verified_for_unconfirmed_outcomes() {
    let idle = view(Read::Ready(Status::Unavailable), Some(pill_report(true)));
    assert_eq!(pill_visual_state(&idle), PillVisual::Idle);

    let pending = view(
        Read::Ready(Status::Pending {
            platform: Platform::Macos,
            generation: generation(),
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&pending), PillVisual::Active);

    let running = view(active(), Some(pill_report(true)));
    assert_eq!(pill_visual_state(&running), PillVisual::Active);
    assert!(pill_status_copy(&running).contains("Sent, not verified"));
    assert!(!pill_status_copy(&running).contains("Verified"));

    let takeover = view(
        Read::Ready(Status::Paused {
            platform: Platform::Macos,
            generation: generation(),
            label: "VS Code".into(),
            reason: PauseReason::UserTakeover,
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&takeover), PillVisual::Takeover);
    assert!(pill_status_copy(&takeover).contains("You have control"));

    let captcha = view(
        Read::Ready(Status::Paused {
            platform: Platform::Macos,
            generation: generation(),
            label: "Chrome".into(),
            reason: PauseReason::Captcha,
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&captcha), PillVisual::Paused);

    let revoked = view(
        Read::Ready(Status::Stopped {
            platform: Platform::Macos,
            generation: generation(),
            reason: crate::interaction::StopReason::Permission,
            cleanup: crate::interaction::Cleanup::Complete,
        }),
        Some(Report::parse(&json!({
            "pill": false,
            "capabilities": { "screenRecording": "missing" }
        }))),
    );
    assert_eq!(pill_visual_state(&revoked), PillVisual::Blocked);
    assert!(pill_status_copy(&revoked).contains("Screen Recording"));
    assert_eq!(pill_title(&revoked), "Screen access is off");

    let uncertain = view(
        Read::Ready(Status::Stopped {
            platform: Platform::Macos,
            generation: generation(),
            reason: crate::interaction::StopReason::Uncertain,
            cleanup: crate::interaction::Cleanup::Complete,
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&uncertain), PillVisual::Blocked);
    assert!(pill_status_copy(&uncertain).contains("not replayed"));

    let failed = view(Read::Failed("disconnected".into()), None);
    assert_eq!(pill_visual_state(&failed), PillVisual::Blocked);

    let stopped = view(
        Read::Ready(Status::Stopped {
            platform: Platform::Macos,
            generation: generation(),
            reason: crate::interaction::StopReason::Stopped,
            cleanup: crate::interaction::Cleanup::Complete,
        }),
        Some(pill_report(true)),
    );
    assert_eq!(pill_visual_state(&stopped), PillVisual::Done);
}

#[test]
fn pill_right_button_shows_send_when_text_present_and_mic_when_empty() {
    assert!(!pill_has_draft(""));
    assert!(!pill_has_draft("   \n\t "));
    assert!(pill_has_draft("Highlight the editor"));
}

#[gpui::test]
fn done_returns_keyboard_focus_and_the_first_display_binding_keeps_the_pen_active(
    cx: &mut gpui::TestAppContext,
) {
    struct Drawing {
        panel: Panel,
        opener: FocusHandle,
        done: FocusHandle,
    }
    impl gpui::Render for Drawing {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .child(div().track_focus(&self.opener).child("Editor"))
                .when(self.panel.draw_mode, |body| {
                    body.child(div().track_focus(&self.done).child("Done"))
                })
        }
    }
    let (scene, cx) = cx.add_window_view(|_, cx| Drawing {
        panel: Panel::default(),
        opener: cx.focus_handle(),
        done: cx.focus_handle(),
    });
    cx.update(|window, cx| {
        scene.update(cx, |drawing, cx| {
            window.focus(&drawing.opener, cx);
            drawing.panel.set_drawing(true, window, cx);
            drawing
                .panel
                .sync_scope(None, (1440., 0.), 2., (1280., 800.));
            assert!(drawing.panel.draw_mode);
            drawing.panel.ink.begin(Point { x: 0.1, y: 0.3 });
            drawing.panel.ink.extend(Point { x: 0.7, y: 0.6 });
            cx.notify();
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        scene.update(cx, |drawing, cx| {
            window.focus(&drawing.done, cx);
            assert!(drawing.done.is_focused(window));
            drawing.panel.set_drawing(false, window, cx);
            assert!(!drawing.panel.draw_mode && !drawing.panel.ink.drawing);
            assert_eq!(drawing.panel.ink.strokes[0].len(), 2);
            assert!(drawing.opener.is_focused(window));
            cx.notify();
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| assert!(scene.read(cx).opener.is_focused(window)));
}

#[gpui::test]
fn target_loss_and_the_pill_stop_dispatch_retire_ink_without_stopping_a_replacement(
    cx: &mut gpui::TestAppContext,
) {
    let mut menu = PillMenu::new();
    let mark = |panel: &mut Panel| {
        panel.draw_mode = true;
        panel.ink.begin(Point { x: 0.2, y: 0.3 });
        panel.ink.extend(Point { x: 0.6, y: 0.7 });
    };
    menu.panel.sync_target(Some(&menu.flow.view));
    mark(&mut menu.panel);
    menu.panel.sync_target(Some(&menu.flow.view));
    assert!(menu.panel.draw_mode && menu.panel.ink.drawing);
    menu.flow.changed(None);
    let read = menu.flow.next().unwrap();
    assert!(matches!(read, Call::Status));
    menu.flow.finish(
        read,
        Output::Status(Ok((
            Status::Stopped {
                platform: Platform::Macos,
                generation: generation(),
                reason: StopReason::TargetLost,
                cleanup: Cleanup::Complete,
            },
            None,
        ))),
    );
    menu.panel.sync_target(Some(&menu.flow.view));
    assert!(!menu.panel.draw_mode && !menu.panel.ink.drawing && menu.panel.ink.strokes.is_empty());
    assert!(menu.flow.view.stoppable().is_none());
    let mut current = PillMenu::new();
    current.panel.sync_target(Some(&current.flow.view));
    mark(&mut current.panel);
    let (sender, receiver) = async_channel::unbounded();
    let shown = current.flow.view.clone();
    let (_, cx) = cx.add_window_view(move |_, _| StopSurface {
        view: shown,
        surface: Surface::Pill,
        sender,
    });
    let stop = cx.debug_bounds("live-pill-stop").unwrap();
    cx.simulate_click(stop.center(), Default::default());
    let Ok(HostAction::Live(Action::Stop(owner, grant))) = receiver.try_recv() else {
        panic!("missing Stop")
    };
    assert!(receiver.try_recv().is_err());
    let mut stale = owner.clone();
    stale.revision += 1;
    assert!(
        current
            .panel
            .stop(&current.flow.view, stale, grant.clone())
            .is_none()
    );
    assert!(
        current
            .panel
            .stop(
                &current.flow.view,
                owner.clone(),
                Generation("stale".into())
            )
            .is_none()
    );
    assert!(current.panel.draw_mode && current.panel.ink.drawing);
    let (recipient, command) = current
        .panel
        .stop(&current.flow.view, owner, grant)
        .unwrap();
    assert_eq!(recipient, current.flow.view.owner);
    current.flow.command(command);
    assert!(
        !current.panel.draw_mode
            && !current.panel.ink.drawing
            && current.panel.ink.strokes.is_empty()
    );
    assert!(
        matches!(current.flow.next(),Some(Call::Mutation(Command::Stop(sent))) if sent==generation())
    );
    assert!(current.flow.next().is_none());
}

#[test]
fn panel_clears_ink_and_draw_mode_on_stop_pause_or_revocation() {
    let mut panel = Panel::default();
    panel.draw_mode = true;
    panel.ink.set_scope(Some("gen-1|0,0@1.00|1280x800".into()));
    panel
        .ink
        .begin(crate::live_control::Point { x: 0.2, y: 0.2 });
    panel
        .ink
        .extend(crate::live_control::Point { x: 0.5, y: 0.5 });
    panel.ink.end();
    assert_eq!(panel.ink.strokes.len(), 1);
    panel.clear_annotations();
    assert!(panel.ink.strokes.is_empty());
    assert!(!panel.draw_mode);
}

#[test]
fn pill_visual_state_blocks_non_clean_stops_and_mid_run_revocation() {
    let mid_run_revoked = view(
        active(),
        Some(Report::parse(&json!({
            "pill": false,
            "capabilities": {
                "accessibility": "granted",
                "screenRecording": "missing"
            }
        }))),
    );
    assert_eq!(
        pill_visual_state(&mid_run_revoked),
        PillVisual::Blocked,
        "mid-run capability revocation must switch pill visual state to Blocked immediately"
    );
    assert!(pill_status_copy(&mid_run_revoked).contains("Screen Recording"));

    for reason in [
        crate::interaction::StopReason::Rejected,
        crate::interaction::StopReason::Expired,
        crate::interaction::StopReason::Disconnected,
        crate::interaction::StopReason::TargetLost,
        crate::interaction::StopReason::Shutdown,
    ] {
        let stopped = view(
            Read::Ready(Status::Stopped {
                platform: Platform::Macos,
                generation: generation(),
                reason,
                cleanup: crate::interaction::Cleanup::Complete,
            }),
            Some(pill_report(true)),
        );
        assert_eq!(
            pill_visual_state(&stopped),
            PillVisual::Blocked,
            "non-clean stop reason {reason:?} must never render as Done"
        );
    }
}

#[test]
fn rechecking_a_paused_mac_grant_blocks_resume_after_revocation_and_preserves_stop() {
    let mut menu = PillMenu::new();
    let flow = &mut menu.flow;
    let paused = Status::Paused {
        platform: Platform::Macos,
        generation: generation(),
        label: "Synthetic target".into(),
        reason: PauseReason::UserTakeover,
    };
    flow.view.status = Read::Ready(paused.clone());
    flow.view.report = Some(pill_report(true));
    let command = menu
        .panel
        .refresh_on_return(&flow.view)
        .expect("paused session must recheck");
    flow.command(command);
    let status = flow.next().unwrap();
    assert!(matches!(status, Call::Status));
    flow.finish(status, Output::Status(Ok((paused, None))));
    let access = flow.next().unwrap();
    assert!(matches!(access, Call::Capabilities));
    flow.finish(access, Output::Capabilities(Some(Report::parse(&json!({
        "pill":true, "capabilities":{"accessibility":"granted","screenRecording":"missing","helperAttended":"granted"}
    })))));
    assert_eq!(pill_visual_state(&flow.view), PillVisual::Blocked);
    flow.command(Command::Resume(generation()));
    assert!(flow.next().is_none());
    assert_stop_is_sent(flow);
}

#[test]
fn panel_sync_scope_clears_draw_mode_and_strokes_on_display_or_scale_change() {
    let mut panel = Panel::default();
    panel.sync_scope(Some("gen-1"), (0.0, 0.0), 2.0, (1280.0, 800.0));
    panel.draw_mode = true;
    panel
        .ink
        .begin(crate::live_control::Point { x: 0.2, y: 0.3 });
    panel
        .ink
        .extend(crate::live_control::Point { x: 0.6, y: 0.7 });
    panel.ink.end();
    assert_eq!(panel.ink.strokes.len(), 1);
    assert!(panel.draw_mode);

    panel.sync_scope(Some("gen-1"), (0.0, 0.0), 2.0, (1280.0, 800.0));
    assert_eq!(panel.ink.strokes.len(), 1);
    assert!(panel.draw_mode);

    panel.sync_scope(Some("gen-1"), (1440.0, 0.0), 1.0, (1280.0, 800.0));
    assert!(
        panel.ink.strokes.is_empty(),
        "moving to a secondary display with different origin/scale must clear stale strokes"
    );
    assert!(!panel.draw_mode);
}

#[test]
fn mac_takeover_distinguishes_an_unverified_step_from_a_target_and_ignores_unrelated_grants() {
    let mut paused = view(
        Read::Ready(Status::Paused {
            platform: Platform::Macos,
            generation: generation(),
            label: "Editor".into(),
            reason: PauseReason::UserTakeover,
        }),
        Some(Report::parse(
            &json!({"capabilities":{"microphone":"missing","extensionAttended":"missing"}}),
        )),
    );
    assert_eq!(pill_visual_state(&paused), PillVisual::Takeover);
    assert!(pill_status_copy(&paused).contains("Sent, not verified"));
    paused.live = None;
    assert!(!pill_status_copy(&paused).contains("Last step"));
}

struct More(async_channel::Sender<HostAction>);

impl gpui::Render for More {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        pill_more_button(self.0.clone(), false)
    }
}

#[gpui::test]
fn the_pill_more_button_opens_by_pointer_and_keyboard(cx: &mut gpui::TestAppContext) {
    let (sender, receiver) = async_channel::unbounded();
    let (_, cx) = cx.add_window_view(move |_, _| More(sender));
    let more = cx.debug_bounds("live-pill-more").unwrap();
    cx.simulate_click(more.center(), Default::default());
    cx.update(|window, cx| window.focus_next(cx));
    cx.simulate_keystrokes("enter");
    let actions: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
    assert!(matches!(
        actions.as_slice(),
        [
            HostAction::Live(Action::ToggleMore),
            HostAction::Live(Action::ToggleMore)
        ]
    ));
}

struct PillMenu {
    flow: Flow,
    panel: Panel,
    sender: async_channel::Sender<HostAction>,
    receiver: async_channel::Receiver<HostAction>,
}

impl gpui::Render for PillMenu {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        let overflow = pill_overflow(&self.sender, &self.flow.view);
        let offered = !overflow.is_empty();
        gpui::div()
            .size_full()
            .children(offered.then(|| pill_more_button(self.sender.clone(), self.panel.more_open)))
            .children(
                (offered && self.panel.more_open).then(|| pill_more_menu(overflow, (0., 80.))),
            )
    }
}

impl PillMenu {
    fn new() -> Self {
        let (sender, receiver) = async_channel::unbounded();
        let mut flow = Flow::new(owner(), true);
        let read = flow.next().unwrap();
        flow.finish(read, Output::Status(Ok((active_status(), None))));
        while let Some(call) = flow.next() {
            flow.finish(call, Output::Capabilities(None));
        }
        Self {
            flow,
            panel: Panel::default(),
            sender,
            receiver,
        }
    }

    fn apply(&mut self) -> usize {
        let mut chosen = 0;
        while let Ok(HostAction::Live(action)) = self.receiver.try_recv() {
            chosen += 1;
            if matches!(action, Action::ToggleMore) {
                self.panel.more_open = !self.panel.more_open;
            } else if let Some((_, command)) = self.panel.choose_overflow(action) {
                self.flow.command(command);
            }
        }
        chosen
    }
}

fn active_status() -> Status {
    Status::Active {
        platform: Platform::Macos,
        generation: Generation(GENERATION.into()),
        label: "Synthetic target".into(),
    }
}

fn press(cx: &mut gpui::VisualTestContext, menu: &gpui::Entity<PillMenu>, stops: usize) -> usize {
    for _ in 0..stops {
        cx.update(|window, cx| window.focus_next(cx));
    }
    cx.simulate_keystrokes("enter");
    let chosen = menu.update(cx, |menu, cx| {
        cx.notify();
        menu.apply()
    });
    cx.run_until_parked();
    chosen
}

#[gpui::test]
fn choosing_pause_from_more_pauses_once_and_sends_nothing_else(cx: &mut gpui::TestAppContext) {
    let (menu, cx) = cx.add_window_view(|_, _| PillMenu::new());
    assert_eq!(press(cx, &menu, 1), 1);
    let pause = cx.debug_bounds("live-pill-pause").unwrap();
    assert_eq!(press(cx, &menu, 1), 1);
    assert!(cx.debug_bounds("live-pill-more-menu").is_none());
    cx.simulate_click(pause.center(), Default::default());
    menu.update(cx, |menu, _| {
        assert_eq!(menu.apply(), 0);
        menu.flow
            .command(Command::Pause(Generation(GENERATION.into())));
        let call = menu.flow.next().unwrap();
        assert!(matches!(&call, Call::Mutation(Command::Pause(_))));
        assert!(menu.flow.next().is_none());
        menu.flow.finish(call, Output::Mutation(Ok(())));
        assert!(menu.flow.view.stoppable().is_some());
        let read = menu.flow.next().unwrap();
        assert!(matches!(read, Call::Status));
        menu.flow.finish(
            read,
            Output::Status(Ok((
                Status::Paused {
                    platform: Platform::Macos,
                    generation: Generation(GENERATION.into()),
                    label: "Synthetic target".into(),
                    reason: PauseReason::UserTakeover,
                },
                None,
            ))),
        );
        assert!(matches!(
            menu.flow.view.status,
            Read::Ready(Status::Paused { .. })
        ));
        assert!(menu.flow.next().is_none());
    });
}

#[gpui::test]
fn choosing_cut_step_from_more_stops_the_step_once(cx: &mut gpui::TestAppContext) {
    let (menu, cx) = cx.add_window_view(|_, _| PillMenu::new());
    assert_eq!(press(cx, &menu, 1), 1);
    let cut = cx.debug_bounds("live-pill-stop-action").unwrap();
    assert_eq!(press(cx, &menu, 2), 1);
    cx.simulate_click(cut.center(), Default::default());
    menu.update(cx, |menu, _| {
        assert_eq!(menu.apply(), 0);
        menu.flow
            .command(Command::StopAction(Generation(GENERATION.into())));
        let call = menu.flow.next().unwrap();
        assert!(matches!(&call, Call::Mutation(Command::StopAction(_))));
        menu.flow
            .command(Command::StopAction(Generation(GENERATION.into())));
        assert!(menu.flow.next().is_none());
    });
}

#[gpui::test]
fn closing_more_changes_nothing_else(cx: &mut gpui::TestAppContext) {
    let (menu, cx) = cx.add_window_view(|_, _| PillMenu::new());
    assert_eq!(press(cx, &menu, 1), 1);
    menu.update(cx, |menu, cx| {
        assert!(menu.panel.close_more());
        assert!(!menu.panel.close_more());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("live-pill-more-menu").is_none());
    menu.update(cx, |menu, _| {
        assert_eq!(menu.apply(), 0);
        assert!(menu.flow.next().is_none());
        assert!(matches!(
            menu.flow.view.status,
            Read::Ready(Status::Active { .. })
        ));
    });
}

#[test]
fn stop_stays_available_while_the_status_cannot_be_read() {
    let mut menu = PillMenu::new();
    menu.flow.command(Command::Refresh);
    let read = menu.flow.next().unwrap();
    menu.flow.finish(
        read,
        Output::Status(Err(crate::workspace::WorkspaceError::NotSent(
            "Unavailable",
        ))),
    );
    assert!(menu.flow.view.engaged().is_none());
    let generation = Generation(GENERATION.into());
    assert_eq!(menu.flow.view.stoppable(), Some(&generation));
    menu.flow.command(Command::Stop(generation.clone()));
    let call = menu.flow.next().unwrap();
    assert!(matches!(&call, Call::Mutation(Command::Stop(sent)) if *sent == generation));
    menu.flow.finish(call, Output::Mutation(Ok(())));
    assert!(menu.flow.view.stoppable().is_none());
}

#[test]
fn the_more_menu_opens_above_a_pill_at_the_bottom_edge() {
    assert_eq!(
        more_menu_origin((100., 20.), (444., 110.), 800., 2),
        (412., 136.)
    );
    assert_eq!(
        more_menu_origin((100., 675.), (444., 110.), 800., 2),
        (412., 599.)
    );
}

fn assert_stop_is_sent(flow: &mut Flow) {
    let generation = Generation(GENERATION.into());
    assert_eq!(flow.view.stoppable(), Some(&generation));
    flow.command(Command::Stop(generation.clone()));
    let call = flow.next().unwrap();
    assert!(matches!(&call, Call::Mutation(Command::Stop(sent)) if *sent == generation));
}

#[test]
fn stop_stays_available_after_resume_until_the_status_is_read() {
    let mut menu = PillMenu::new();
    menu.flow.view.status = Read::Ready(Status::Paused {
        platform: Platform::Macos,
        generation: Generation(GENERATION.into()),
        label: "Synthetic target".into(),
        reason: PauseReason::UserTakeover,
    });
    menu.flow
        .command(Command::Resume(Generation(GENERATION.into())));
    let call = menu.flow.next().unwrap();
    assert!(matches!(&call, Call::Mutation(Command::Resume(_))));
    menu.flow.finish(call, Output::Mutation(Ok(())));
    assert!(menu.flow.view.engaged().is_none());
    assert_stop_is_sent(&mut menu.flow);
}

#[test]
fn stop_stays_available_after_an_instruction_until_the_status_is_read() {
    let mut menu = PillMenu::new();
    menu.flow.command(Command::Steer {
        generation: Generation(GENERATION.into()),
        text: "Show me only".into(),
        spoken: false,
    });
    let call = menu.flow.next().unwrap();
    assert!(matches!(&call, Call::Steer(_)));
    menu.flow.finish(call, Output::Mutation(Ok(())));
    assert!(menu.flow.view.engaged().is_none());
    assert_stop_is_sent(&mut menu.flow);
}

#[test]
fn double_escape_during_the_status_reread_stops_control() {
    let mut menu = PillMenu::new();
    menu.flow.changed(None);
    let first = std::time::Instant::now();
    assert!(menu.panel.double_escape(&menu.flow.view, first).is_none());
    assert_eq!(
        menu.panel.double_escape(
            &menu.flow.view,
            first + std::time::Duration::from_millis(100)
        ),
        Some(Generation(GENERATION.into()))
    );
    assert_stop_is_sent(&mut menu.flow);
}

#[test]
fn a_reload_keeps_stop_and_a_new_grant_replaces_it() {
    let mut menu = PillMenu::new();
    menu.flow.changed(None);
    assert!(menu.flow.view.stoppable().is_some());
    menu.flow.changed(Some(&Generation(
        "04a77723-36c4-4cbf-9a5a-9b83f665c123".into(),
    )));
    assert_eq!(
        menu.flow.view.stoppable(),
        Some(&Generation("04a77723-36c4-4cbf-9a5a-9b83f665c123".into()))
    );
}

#[test]
fn a_returned_connection_keeps_stop_for_the_session() {
    let memory = PillMenu::new().flow.memory();
    let mut next = owner();
    next.revision += 1;
    let mut flow = Flow::new(next, true);
    flow.recall(memory);
    assert_stop_is_sent(&mut flow);
}

#[test]
fn a_change_event_during_an_unread_status_keeps_stop() {
    let mut menu = PillMenu::new();
    menu.flow.changed(None);
    menu.flow.changed(Some(&Generation(GENERATION.into())));
    assert_stop_is_sent(&mut menu.flow);
}

#[derive(Clone, Copy)]
enum Surface {
    Pill,
    Card,
}

struct StopSurface {
    view: View,
    surface: Surface,
    sender: async_channel::Sender<HostAction>,
}

impl gpui::Render for StopSurface {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        let button = match self.surface {
            Surface::Pill => Some(pill_stop_or_close(&self.sender, &self.view)),
            Surface::Card => card_stop("takeover-stop", &self.sender, Some(&self.view)),
        };
        gpui::div().size_full().children(button)
    }
}

fn click_stop(cx: &mut gpui::TestAppContext, view: View, surface: Surface, id: &'static str) {
    let (sender, receiver) = async_channel::unbounded();
    let (_, cx) = cx.add_window_view(move |_, _| StopSurface {
        view,
        surface,
        sender,
    });
    let stop = cx.debug_bounds(id).unwrap();
    cx.simulate_click(stop.center(), Default::default());
    assert!(matches!(
        receiver.try_recv(),
        Ok(HostAction::Live(Action::Stop(_, sent))) if sent == Generation(GENERATION.into())
    ));
}

#[gpui::test]
fn a_card_still_offers_stop_after_resume_while_the_status_is_unread(cx: &mut gpui::TestAppContext) {
    let mut menu = PillMenu::new();
    menu.flow.changed(None);
    click_stop(cx, menu.flow.view.clone(), Surface::Card, "takeover-stop");
}

#[test]
fn resuming_leaves_the_takeover_card() {
    let mut panel = Panel::default();
    assert!(panel.open_surface.is_none());
    panel.open_surface = Some(ScreenTarget::ManualTakeover);
    panel.leave_takeover();
    assert!(panel.open_surface.is_none());
}

#[gpui::test]
fn the_pill_shows_stop_not_close_while_a_stop_is_unconfirmed(cx: &mut gpui::TestAppContext) {
    let mut menu = PillMenu::new();
    menu.flow
        .command(Command::Pause(Generation(GENERATION.into())));
    let pause = menu.flow.next().unwrap();
    menu.flow
        .command(Command::Stop(Generation(GENERATION.into())));
    let stop = menu.flow.next().unwrap();
    assert!(matches!(&stop, Call::Mutation(Command::Stop(_))));
    menu.flow.finish(pause, Output::Mutation(Ok(())));
    let late = menu.flow.view.clone();
    menu.flow.finish(stop, Output::Mutation(Ok(())));
    assert!(menu.flow.view.stoppable().is_none());
    click_stop(cx, late, Surface::Pill, "live-pill-stop");
}

struct Eater {
    focus: gpui::FocusHandle,
}

impl gpui::Render for Eater {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::div()
            .track_focus(&self.focus)
            .size_full()
            .on_key_down(|_, _, cx| cx.stop_propagation())
    }
}

#[gpui::test]
fn double_escape_is_seen_while_a_menu_eats_the_key(cx: &mut gpui::TestAppContext) {
    let (sender, receiver) = async_channel::unbounded();
    let _watch = cx.update(|cx| watch_escape(sender, || false, || None, cx));
    let (eater, cx) = cx.add_window_view(|_, cx| Eater {
        focus: cx.focus_handle(),
    });
    cx.update(|window, cx| eater.read(cx).focus.clone().focus(window, cx));
    cx.simulate_keystrokes("escape escape");
    let mut menu = PillMenu::new();
    let mut stopped = None;
    while let Ok(HostAction::Live(Action::StopKey)) = receiver.try_recv() {
        stopped = menu
            .panel
            .double_escape(&menu.flow.view, std::time::Instant::now());
    }
    assert_eq!(stopped, Some(Generation(GENERATION.into())));
}

fn presses(receiver: &async_channel::Receiver<HostAction>) -> usize {
    std::iter::from_fn(|| receiver.try_recv().ok())
        .filter(|action| matches!(action, HostAction::Live(Action::StopKey)))
        .count()
}

fn watched(
    cx: &mut gpui::TestAppContext,
    spent: fn() -> bool,
    current_press: fn() -> Option<u64>,
) -> (gpui::Subscription, async_channel::Receiver<HostAction>) {
    let (sender, receiver) = async_channel::unbounded();
    let watch = cx.update(|cx| watch_escape(sender, spent, current_press, cx));
    (watch, receiver)
}

fn type_escape(cx: &mut gpui::TestAppContext) {
    let (eater, cx) = cx.add_window_view(|_, cx| Eater {
        focus: cx.focus_handle(),
    });
    cx.update(|window, cx| eater.read(cx).focus.clone().focus(window, cx));
    cx.simulate_keystrokes("escape");
}

#[gpui::test]
fn each_physical_escape_from_a_text_field_counts_once(cx: &mut gpui::TestAppContext) {
    let (_watch, receiver) = watched(cx, || false, || None);
    assert!(crate::gpui_input::press_field_escape(false, false, Some(1)));
    assert!(crate::gpui_input::press_field_escape(false, false, Some(1)));
    assert_eq!(presses(&receiver), 1);
    assert!(crate::gpui_input::press_field_escape(false, false, Some(2)));
    assert!(crate::gpui_input::press_field_escape(false, false, None));
    assert!(crate::gpui_input::press_field_escape(false, false, None));
    assert_eq!(presses(&receiver), 3);
}

#[gpui::test]
fn one_escape_seen_by_the_window_and_the_field_counts_once(cx: &mut gpui::TestAppContext) {
    let (_watch, receiver) = watched(cx, || false, || Some(7));
    type_escape(cx);
    assert!(crate::gpui_input::press_field_escape(false, false, Some(7)));
    assert_eq!(presses(&receiver), 1);
}

#[gpui::test]
fn a_spent_escape_sends_nothing(cx: &mut gpui::TestAppContext) {
    let (_watch, receiver) = watched(cx, || true, || Some(7));
    type_escape(cx);
    assert!(crate::gpui_input::press_field_escape(false, true, Some(8)));
    assert!(!crate::gpui_input::press_field_escape(true, false, Some(9)));
    assert_eq!(presses(&receiver), 0);
}

#[test]
fn a_grant_named_by_an_event_and_never_read_can_be_stopped() {
    let mut flow = Flow::new(owner(), true);
    flow.changed(Some(&Generation(GENERATION.into())));
    assert_stop_is_sent(&mut flow);
}

#[test]
fn a_replaced_grant_keeps_stop_when_its_status_cannot_be_read() {
    let replacement = Generation("04a77723-36c4-4cbf-9a5a-9b83f665c123".into());
    let mut menu = PillMenu::new();
    menu.flow.changed(Some(&replacement));
    let read = menu.flow.next().unwrap();
    menu.flow.finish(
        read,
        Output::Status(Err(crate::workspace::WorkspaceError::NotSent(
            "Unavailable",
        ))),
    );
    assert_eq!(menu.flow.view.stoppable(), Some(&replacement));
}

#[test]
fn a_late_event_for_an_ended_grant_does_not_bring_stop_back() {
    let generation = Generation(GENERATION.into());
    let mut menu = PillMenu::new();
    menu.flow.command(Command::Stop(generation.clone()));
    let stop = menu.flow.next().unwrap();
    menu.flow.finish(stop, Output::Mutation(Ok(())));
    menu.flow.changed(Some(&generation));
    assert!(menu.flow.view.stoppable().is_none());
}

#[test]
fn a_late_event_for_a_replaced_grant_leaves_stop_on_the_live_one() {
    let replaced = Generation(GENERATION.into());
    let live = Generation("04a77723-36c4-4cbf-9a5a-9b83f665c123".into());
    let mut menu = PillMenu::new();
    menu.flow.changed(Some(&live));
    let read = menu.flow.next().unwrap();
    menu.flow.finish(
        read,
        Output::Status(Ok((
            Status::Active {
                platform: Platform::Macos,
                generation: live.clone(),
                label: "Synthetic target".into(),
            },
            None,
        ))),
    );
    while let Some(call) = menu.flow.next() {
        menu.flow.finish(call, Output::Capabilities(None));
    }
    menu.flow.changed(Some(&replaced));
    let read = menu.flow.next().unwrap();
    menu.flow.finish(
        read,
        Output::Status(Err(crate::workspace::WorkspaceError::NotSent(
            "Unavailable",
        ))),
    );
    assert_eq!(menu.flow.view.stoppable(), Some(&live));
    menu.flow.command(Command::Stop(live.clone()));
    let call = menu.flow.next().unwrap();
    assert!(matches!(&call, Call::Mutation(Command::Stop(sent)) if *sent == live));
}

#[test]
fn a_late_event_for_a_grant_ended_before_a_reconnect_offers_no_stop() {
    let generation = Generation(GENERATION.into());
    let mut menu = PillMenu::new();
    menu.flow.command(Command::Stop(generation.clone()));
    let stop = menu.flow.next().unwrap();
    menu.flow.finish(stop, Output::Mutation(Ok(())));
    let mut next = owner();
    next.revision += 1;
    let mut flow = Flow::new(next, true);
    flow.recall(menu.flow.memory());
    flow.changed(Some(&generation));
    assert!(flow.view.stoppable().is_none());
}

#[test]
fn the_mac_access_card_title_and_text_say_the_same_state() {
    use super::super::access::MacGrants;
    let grants = |accessibility, screen_recording| {
        Some(MacGrants {
            accessibility,
            screen_recording,
            microphone: Access::Granted,
        })
    };
    let (title, text) = mac_access_copy(None, grants(Access::Granted, Access::Granted));
    assert_eq!(title, "Mac access on");
    assert!(
        text.starts_with("No missing Mac permissions reported."),
        "{text}"
    );
    let (title, text) = mac_access_copy(None, grants(Access::Granted, Access::Missing));
    assert_eq!(title, "Mac access off");
    assert!(text.starts_with("Mac access is off:"), "{text}");
    assert!(!text.contains("No missing"), "{text}");
    for unread in [None, grants(Access::Unknown, Access::Granted)] {
        let (title, text) = mac_access_copy(None, unread);
        assert_eq!(title, "Mac access");
        assert!(
            text.starts_with("Mac access is not reported yet."),
            "{text}"
        );
    }
    let (title, text) = mac_access_copy(
        Some("Mac access is off: Accessibility.".into()),
        grants(Access::Granted, Access::Granted),
    );
    assert_eq!(
        (title, text.as_str()),
        ("Mac access off", "Mac access is off: Accessibility.")
    );
}
