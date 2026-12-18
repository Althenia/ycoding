#![cfg(target_os = "macos")]

use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{cell::Cell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    presentation::Presentation,
    ui::{self, Intent},
};

const COOLER: &str = include_str!("../../schema/tests/fixtures/ui-v2/cooler.md");
const BICYCLE: &str = include_str!("../../schema/tests/fixtures/ui-v2/bicycle.md");

#[derive(Default)]
struct FocusSheet {
    state: ui::State,
    session: Vec<ui::Message>,
    interaction: gpui_view::TranscriptUi,
    outbound: Rc<Cell<usize>>,
}

impl Render for FocusSheet {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui_view::intelligent::observe_runtime(&self.interaction, &self.state);
        let units = ycoding_desktop::atelier::units(&self.session, true);
        gpui::div()
            .size_full()
            .flex()
            .flex_col()
            .child(gpui_view::focus_sheet(
                &self.state,
                &units,
                None,
                None,
                Presentation::default(),
                ycoding_desktop::presentation::shell_palette("dark", true),
                false,
                {
                    let outbound = self.outbound.clone();
                    Rc::new(move |_: Intent| outbound.set(outbound.get() + 1))
                },
                {
                    let outbound = self.outbound.clone();
                    Rc::new(move |_, _, _, _| outbound.set(outbound.get() + 1))
                },
                &self.interaction,
            ))
    }
}

fn message(id: &str, from_user: bool, text: &str) -> ui::Message {
    ui::Message {
        id: id.into(),
        created: 1,
        streaming: false,
        author: if from_user { "You" } else { "Assistant" }.into(),
        text: text.into(),
        from_user,
        delivery: ui::DeliveryStatus::Sent,
        parts: vec![],
        rating: None,
    }
}

fn state(messages: Vec<ui::Message>) -> ui::State {
    session_state("ses_one", messages)
}

fn session_state(session: &str, messages: Vec<ui::Message>) -> ui::State {
    let mut state = ui::State::default();
    state.chat.selected_session = Some(session.into());
    state.connection.phase = ui::ConnectionPhase::Ready {
        revision: 4,
        version: "test".into(),
        pid: 1,
    };
    state.chat.transcript = ui::Read::Ready(ui::AtRevision {
        revision: 4,
        value: messages,
    });
    state
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    answer: &str,
    streaming: bool,
) -> (gpui::Entity<FocusSheet>, &'a mut gpui::VisualTestContext) {
    let mut reply = message("msg_a", false, answer);
    reply.streaming = streaming;
    let session = vec![
        message("msg_q", true, "Show me how the cooler works"),
        reply,
    ];
    let (sheet, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state: state(session.clone()),
        session,
        ..Default::default()
    });
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(2400.)));
    cx.run_until_parked();
    (sheet, cx)
}

fn click(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is rendered"));
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
}

fn shows(cx: &mut gpui::VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

#[gpui::test]
fn focus_places_the_interactive_block_between_the_paragraphs_that_introduce_and_follow_it(
    cx: &mut TestAppContext,
) {
    let (_, cx) = open(cx, COOLER, false);
    let block = cx
        .debug_bounds("intelligent-msg_a-cooler")
        .expect("the v2 simulator renders natively");
    let before = cx.debug_bounds("segment-msg_a-0").expect("leading prose");
    let after = cx.debug_bounds("segment-msg_a-2").expect("closing prose");
    assert!(before.bottom() <= block.top(), "intro above the block");
    assert!(
        after.top() >= block.bottom(),
        "interpretation below the block"
    );
    assert!(shows(cx, "scene-msg_a-cooler"), "real 3D viewport");
    assert!(shows(cx, "readout-msg_a-cooler-temp=60.5 °C"));
    assert!(shows(cx, "scenario-msg_a-cooler-workload=Build preset"));
}

#[gpui::test]
fn presets_time_and_separation_update_one_coherent_result(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, COOLER, false);
    click(cx, "preset-msg_a-cooler-workload-0");
    assert!(shows(cx, "readout-msg_a-cooler-temp=33.7 °C"));
    click(cx, "preset-msg_a-cooler-workload-2");
    assert!(shows(cx, "readout-msg_a-cooler-temp=68.2 °C"));
    let time = cx.debug_bounds("slider-msg_a-cooler-time").unwrap();
    cx.simulate_click(
        gpui::point(time.left() + gpui::px(2.), time.center().y),
        Default::default(),
    );
    cx.run_until_parked();
    assert!(shows(cx, "readout-msg_a-cooler-time=0 s"));
    assert!(shows(cx, "readout-msg_a-cooler-temp=24.0 °C"));
    let separation = cx.debug_bounds("explode-msg_a-cooler").unwrap();
    cx.simulate_click(
        gpui::point(separation.right() - gpui::px(2.), separation.center().y),
        Default::default(),
    );
    cx.run_until_parked();
    assert!(shows(cx, "explode-value-msg_a-cooler=100 %"));
    assert!(
        shows(cx, "readout-msg_a-cooler-temp=24.0 °C"),
        "separation changes no result"
    );
}

#[gpui::test]
fn picking_the_scene_selects_the_same_part_as_the_parts_list(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, COOLER, false);
    assert!(!shows(cx, "part-detail-msg_a-cooler"));
    let scene = cx.debug_bounds("scene-msg_a-cooler").unwrap();
    cx.simulate_click(scene.center(), Default::default());
    cx.run_until_parked();
    assert!(
        shows(cx, "part-detail-msg_a-cooler"),
        "a click on geometry selects a part"
    );
    click(cx, "part-msg_a-cooler-plate");
    assert!(shows(cx, "part-detail-msg_a-cooler-plate"));
    click(cx, "isolate-msg_a-cooler");
    click(cx, "restore-msg_a-cooler");
    assert!(
        shows(cx, "part-detail-msg_a-cooler-plate"),
        "restore keeps the selection"
    );
    cx.simulate_click(
        gpui::point(scene.left() + gpui::px(3.), scene.top() + gpui::px(3.)),
        Default::default(),
    );
    cx.run_until_parked();
    assert!(
        !shows(cx, "part-detail-msg_a-cooler"),
        "empty space clears the selection"
    );
}

#[gpui::test]
fn saved_scenario_stays_fixed_while_live_moves_and_restore_copies_it(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, COOLER, false);
    click(cx, "part-msg_a-cooler-plate");
    for _ in 0..20 {
        click(cx, "more-msg_a-cooler-power");
    }
    for _ in 0..15 {
        click(cx, "more-msg_a-cooler-fan");
    }
    assert!(shows(cx, "readout-msg_a-cooler-temp=65.8 °C"));
    click(cx, "save-msg_a-cooler");
    assert!(shows(cx, "saved-msg_a-cooler-1"));
    click(cx, "preset-msg_a-cooler-workload-2");
    assert!(shows(cx, "readout-msg_a-cooler-temp=68.2 °C"));
    click(cx, "view-saved-msg_a-cooler-1");
    assert!(shows(cx, "readout-msg_a-cooler-temp=65.8 °C"));
    assert!(
        shows(cx, "live-msg_a-cooler"),
        "historical view is labeled with a way back"
    );
    click(cx, "live-msg_a-cooler");
    assert!(
        shows(cx, "readout-msg_a-cooler-temp=68.2 °C"),
        "live state untouched"
    );
    click(cx, "restore-saved-msg_a-cooler-1");
    assert!(shows(cx, "readout-msg_a-cooler-temp=65.8 °C"));
    assert!(shows(cx, "part-detail-msg_a-cooler-plate"));
    assert!(
        !shows(cx, "saved-msg_a-cooler-2"),
        "restoring a copy adds no history"
    );
}

#[gpui::test]
fn streaming_shows_the_block_before_the_answer_ends_and_keeps_user_edits(cx: &mut TestAppContext) {
    let split = COOLER.find("Moving the workload").unwrap();
    let (sheet, cx) = open(cx, &COOLER[..split + 6], true);
    let first = cx
        .debug_bounds("intelligent-msg_a-cooler")
        .expect("block appears while the closing prose streams");
    click(cx, "preset-msg_a-cooler-workload-2");
    sheet.update(cx, |sheet, cx| {
        sheet.session[1].text = COOLER.into();
        sheet.session[1].streaming = false;
        sheet.state = state(sheet.session.clone());
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        cx.debug_bounds("intelligent-msg_a-cooler").unwrap().origin,
        first.origin
    );
    assert!(
        shows(cx, "readout-msg_a-cooler-temp=68.2 °C"),
        "edit survives completion"
    );
}

#[gpui::test]
fn bicycle_gear_choice_snaps_and_updates_speed(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, BICYCLE, false);
    assert!(shows(cx, "intelligent-msg_a-bike"), "bicycle block renders");
    assert!(shows(cx, "scene-msg_a-bike"), "bicycle scene renders");
    assert!(shows(cx, "readout-msg_a-bike-speed=20.16 km/h"));
    assert!(shows(cx, "part-msg_a-bike-sprocket-4"));
    click(cx, "option-msg_a-bike-gear-2");
    assert!(!shows(cx, "readout-msg_a-bike-speed=20.16 km/h"));
    click(cx, "option-msg_a-bike-gear-4");
    assert!(shows(cx, "readout-msg_a-bike-speed=20.16 km/h"));
}

#[gpui::test]
fn expand_inline_and_ask_about_this_preview_context_without_sending(cx: &mut TestAppContext) {
    let (sheet, cx) = open(cx, BICYCLE, false);
    let inline = cx.debug_bounds("scene-msg_a-bike").unwrap();
    let prose = cx.debug_bounds("segment-msg_a-0").unwrap();
    click(cx, "expand-msg_a-bike");
    let expanded = cx.debug_bounds("scene-msg_a-bike").unwrap();
    assert!(expanded.size.height > inline.size.height);
    assert!(expanded.size.width >= inline.size.width);
    assert_eq!(cx.debug_bounds("segment-msg_a-0").unwrap(), prose);
    click(cx, "option-msg_a-bike-gear-7");
    assert!(shows(cx, "readout-msg_a-bike-speed=30.24 km/h"));
    click(cx, "expand-msg_a-bike");
    assert_eq!(
        cx.debug_bounds("scene-msg_a-bike").unwrap().size,
        inline.size
    );
    assert!(shows(cx, "readout-msg_a-bike-speed=30.24 km/h"));

    assert!(!shows(cx, "ask-preview-msg_a-bike"));
    click(cx, "ask-msg_a-bike");
    assert!(shows(cx, "ask-preview-msg_a-bike"));
    assert!(shows(cx, "ask-chip-msg_a-bike/scenario"));
    click(cx, "part-msg_a-bike-sprocket-7");
    click(cx, "ask-part-msg_a-bike");
    assert!(shows(cx, "ask-chip-msg_a-bike/part"));
    click(cx, "ask-remove-msg_a-bike/part");
    assert!(!shows(cx, "ask-chip-msg_a-bike/part"));
    assert!(shows(cx, "ask-chip-msg_a-bike/scenario"));
    click(cx, "ask-clear-msg_a-bike");
    assert!(!shows(cx, "ask-preview-msg_a-bike"));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.outbound.get()), 0);
}

#[test]
fn saved_scenario_reads_on_board_and_timeline_and_reopens_in_focus() {
    let fixture = std::env::current_exe()
        .expect("test executable")
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|example| example.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene");
    for viewport in ["1440x1400", "1000x700"] {
        let result = std::process::Command::new(&fixture)
            .args(["--offscreen", "--intelligent-journey", viewport])
            .output()
            .expect("run the intelligent journey");
        assert!(
            result.status.success(),
            "{viewport}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            String::from_utf8_lossy(&result.stdout).contains("inspected and restored as a copy")
        );
    }
}

#[gpui::test]
fn sliders_take_a_typed_value_with_unit_range_check_and_snap(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, COOLER, false);
    assert!(shows(cx, "entry-msg_a-cooler-power=60"));
    assert!(shows(cx, "entry-unit-msg_a-cooler-power=W"));
    click(cx, "entry-msg_a-cooler-power");
    cx.simulate_keystrokes("8 0 . 3 7");
    assert!(shows(cx, "entry-msg_a-cooler-power=80.37"));
    assert!(
        shows(cx, "readout-msg_a-cooler-power=60 W"),
        "typing alone changes nothing"
    );
    cx.simulate_keystrokes("enter");
    assert!(shows(cx, "readout-msg_a-cooler-power=80 W"));
    assert!(shows(cx, "entry-msg_a-cooler-power=80"));
    assert!(shows(cx, "entry-note-msg_a-cooler-power=Snapped to 80 W"));
    click(cx, "entry-msg_a-cooler-power");
    cx.simulate_keystrokes("2 0 0 enter");
    assert!(shows(
        cx,
        "entry-note-msg_a-cooler-power=Enter a value from 0 to 150 W"
    ));
    assert!(shows(cx, "readout-msg_a-cooler-power=80 W"));
    cx.simulate_keystrokes("escape");
    assert!(shows(cx, "entry-msg_a-cooler-power=80"));
    click(cx, "entry-msg_a-cooler-fan");
    cx.simulate_keystrokes("7 5 enter");
    assert!(shows(cx, "readout-msg_a-cooler-temp=65.8 °C"));
}

#[gpui::test]
fn selection_draft_and_saved_scenarios_survive_a_session_switch(cx: &mut TestAppContext) {
    let (sheet, cx) = open(cx, COOLER, false);
    click(cx, "part-msg_a-cooler-plate");
    click(cx, "preset-msg_a-cooler-workload-0");
    click(cx, "save-msg_a-cooler");
    click(cx, "preset-msg_a-cooler-workload-2");
    let show = |cx: &mut gpui::VisualTestContext, session: &str, id: &str| {
        let messages = vec![
            message("msg_q", true, "Show me how the cooler works"),
            message(id, false, COOLER),
        ];
        sheet.update(cx, |sheet, cx| {
            sheet.state = session_state(session, messages.clone());
            sheet.session = messages;
            cx.notify();
        });
        cx.run_until_parked();
    };
    show(cx, "ses_two", "msg_a");
    assert!(
        shows(cx, "readout-msg_a-cooler-temp=60.5 °C"),
        "another Session starts from the answer's defaults"
    );
    assert!(!shows(cx, "saved-msg_a-cooler-1"));
    assert!(!shows(cx, "part-detail-msg_a-cooler-plate"));
    show(cx, "ses_one", "msg_a");
    assert!(shows(cx, "readout-msg_a-cooler-temp=68.2 °C"));
    assert!(shows(cx, "part-detail-msg_a-cooler-plate"));
    assert!(shows(cx, "saved-msg_a-cooler-1"));
}

#[gpui::test]
fn a_hundred_slider_updates_and_session_cycles_send_nothing(cx: &mut TestAppContext) {
    let (sheet, cx) = open(cx, COOLER, false);
    for index in 0..100 {
        click(
            cx,
            if index % 2 == 0 {
                "more-msg_a-cooler-power"
            } else {
                "less-msg_a-cooler-fan"
            },
        );
    }
    assert!(shows(cx, "readout-msg_a-cooler-power=110 W"));
    for cycle in 0..100 {
        let session = format!("ses_{cycle}");
        let messages = vec![
            message("msg_q", true, "Show me how the cooler works"),
            message("msg_a", false, COOLER),
        ];
        sheet.update(cx, |sheet, cx| {
            sheet.state = session_state(&session, messages.clone());
            sheet.session = messages;
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "preset-msg_a-cooler-workload-2");
        assert!(shows(cx, "readout-msg_a-cooler-temp=68.2 °C"));
        sheet.update(cx, |sheet, cx| {
            sheet.session.truncate(1);
            sheet.state = session_state(&session, sheet.session.clone());
            cx.notify();
        });
        cx.run_until_parked();
    }
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.outbound.get()), 0);
}

fn launch<'a>(
    cx: &'a mut TestAppContext,
    scenarios: &std::path::Path,
    mode: ui::Mode,
) -> &'a mut gpui::VisualTestContext {
    let session = vec![
        message("msg_q", true, "Show me how the cooler works"),
        message("msg_a", false, COOLER),
    ];
    let interaction = gpui_view::TranscriptUi::default();
    gpui_view::intelligent::persist_scenarios(&interaction, scenarios.to_path_buf());
    let mut state = state(session.clone());
    state.connection.mode = Some(mode);
    let (_, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state,
        session,
        interaction,
        ..Default::default()
    });
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(2400.)));
    cx.run_until_parked();
    cx
}

#[gpui::test]
fn saved_scenarios_and_typed_values_return_after_a_relaunch_on_the_same_runtime(
    cx: &mut TestAppContext,
) {
    let directory = std::env::temp_dir().join(format!("ycoding-relaunch-{}", std::process::id()));
    let scenarios = directory.join("scenarios.json");
    {
        let first = launch(cx, &scenarios, ui::Mode::Own);
        click(first, "more-msg_a-cooler-power");
        click(first, "save-msg_a-cooler");
        click(first, "more-msg_a-cooler-power");
        assert!(shows(first, "readout-msg_a-cooler-power=62 W"));
    }
    let relaunched = launch(cx, &scenarios, ui::Mode::Own);
    assert!(shows(relaunched, "readout-msg_a-cooler-power=62 W"));
    assert!(shows(relaunched, "saved-msg_a-cooler-1"));
    let other = launch(cx, &scenarios, ui::Mode::Shared);
    assert!(shows(other, "readout-msg_a-cooler-power=60 W"));
    assert!(!shows(other, "saved-msg_a-cooler-1"));
    std::fs::remove_dir_all(directory).unwrap();
}
