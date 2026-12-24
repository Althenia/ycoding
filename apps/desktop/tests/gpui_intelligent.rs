#![cfg(target_os = "macos")]

use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};
use ycoding_desktop::{
    gpui_view,
    presentation::Presentation,
    scenario_sync::{Action, Block, Entry, Key},
    ui::{self, Intent},
};

const COOLER: &str = include_str!("../../schema/tests/fixtures/ui-v2/cooler.md");
const BICYCLE: &str = include_str!("../../schema/tests/fixtures/ui-v2/bicycle.md");
const LENS: &str = include_str!("../../schema/tests/fixtures/ui-v2/lens.md");
const QUEUE: &str = include_str!("../../schema/tests/fixtures/ui-v2/queue.md");
const WORKERS: &str = include_str!("../../schema/tests/fixtures/ui-v2/workers.md");
const NEW_SUBJECT: &str = include_str!("../../schema/tests/fixtures/ui-v2/new-subject.md");

const RAIN: &str = r####"Rain on a roof is a volume you can plan around.

```ycoding-ui
{"v":2,"op":"create","id":"rain","kind":"simulator","title":"Rooftop rainwater harvest","layout":"split","fallback":"An 80 m² tile roof with the first 1 mm diverted collects 2,312 L from 35 mm of rain; a 3,000 L tank keeps 2,312 L and that lasts 16.5 days at 140 L/day. A 120 mm storm would collect 8,092 L, keep 3,000 L and overflow 5,092 L.","inputs":[{"id":"profile","type":"scenario","label":"Weather","scenarios":["dry","typical","storm"],"default":1},{"id":"area","type":"slider","label":"Roof area","min":10,"max":500,"step":1,"default":80,"unit":"m²"},{"id":"rain","type":"slider","label":"Rainfall","min":0,"max":150,"step":1,"default":35,"unit":"mm"},{"id":"surface","type":"segmented","label":"Roof surface","options":[{"value":0.95,"label":"Metal"},{"value":0.85,"label":"Tile"},{"value":0.6,"label":"Gravel"}],"default":0.85},{"id":"flush","type":"toggle","label":"Divert first 1 mm","default":true},{"id":"tank","type":"slider","label":"Tank size","min":500,"max":10000,"step":100,"default":3000,"unit":"L"},{"id":"use","type":"slider","label":"Daily use","min":20,"max":600,"step":10,"default":140,"unit":"L/day"}],"scenarios":[{"id":"dry","label":"Dry spell","values":{"rain":8}},{"id":"typical","label":"Typical week","values":{"rain":35}},{"id":"storm","label":"Storm","values":{"rain":120}}],"nodes":[{"id":"usable","label":"Usable rain","unit":"mm","round":0,"expr":{"op":"sub","args":[{"ref":"rain"},{"op":"if","args":[{"ref":"flush"},{"op":"min","args":[{"ref":"rain"},1]},0]}]}},{"id":"yield","label":"Collected","unit":"L","round":0,"expr":{"op":"mul","args":[{"ref":"area"},{"ref":"usable"},{"ref":"surface"}]}},{"id":"stored","label":"Stored","unit":"L","round":0,"expr":{"op":"min","args":[{"ref":"yield"},{"ref":"tank"}]}},{"id":"overflow","label":"Overflow","unit":"L","round":0,"expr":{"op":"sub","args":[{"ref":"yield"},{"ref":"stored"}]}},{"id":"days","label":"Supply lasts","unit":"days","round":1,"expr":{"op":"div","args":[{"ref":"stored"},{"ref":"use"}]}},{"id":"full","label":"Tank fills","expr":{"op":"ge","args":[{"ref":"yield"},{"ref":"tank"}]}}],"views":[{"id":"summary","type":"values","items":["stored","overflow","days","full","yield"]},{"id":"curve","type":"chart","title":"Water kept by rainfall","x":"rain","points":31,"series":[{"node":"stored","label":"Stored"},{"node":"overflow","label":"Overflow"}]},{"id":"story","type":"text","template":"{profile}: {rain} on {area} collects {yield}; the tank keeps {stored}, {overflow} overflows and it lasts {days}."},{"id":"surfaces","type":"table","columns":["Surface","Runoff share"],"rows":[["Metal","95 %"],["Tile","85 %"],["Gravel","60 %"]]},{"id":"how","type":"steps","steps":[{"id":"catch","title":"Catch","text":"Roof area times usable rain times the surface share."},{"id":"keep","title":"Keep","text":"The tank holds at most its size; the rest overflows."}]}]}
```

These are estimates from a flat-roof model, not gauge readings.
```ycoding-ui
{"v": 2, "op": "finalize", "id": "rain", "base": 1}
```
"####;
const BROKEN_RAIN: &str = r####"A broken estimate.

```ycoding-ui
{"v":2,"op":"create","id":"broken","kind":"simulator","title":"Rooftop rainwater harvest","layout":"split","fallback":"An 80 m² tile roof with the first 1 mm diverted collects 2,312 L from 35 mm of rain; a 3,000 L tank keeps 2,312 L and that lasts 16.5 days at 140 L/day. A 120 mm storm would collect 8,092 L, keep 3,000 L and overflow 5,092 L.","inputs":[{"id":"profile","type":"scenario","label":"Weather","scenarios":["dry","typical","storm"],"default":1},{"id":"area","type":"slider","label":"Roof area","min":10,"max":500,"step":1,"default":80,"unit":"m²"},{"id":"rain","type":"slider","label":"Rainfall","min":0,"max":150,"step":1,"default":35,"unit":"mm"},{"id":"surface","type":"segmented","label":"Roof surface","options":[{"value":0.95,"label":"Metal"},{"value":0.85,"label":"Tile"},{"value":0.6,"label":"Gravel"}],"default":0.85},{"id":"flush","type":"toggle","label":"Divert first 1 mm","default":true},{"id":"tank","type":"slider","label":"Tank size","min":500,"max":10000,"step":100,"default":3000,"unit":"L"},{"id":"use","type":"slider","label":"Daily use","min":20,"max":600,"step":10,"default":140,"unit":"L/day"}],"scenarios":[{"id":"dry","label":"Dry spell","values":{"rain":8}},{"id":"typical","label":"Typical week","values":{"rain":35}},{"id":"storm","label":"Storm","values":{"rain":120}}],"nodes":[{"id":"usable","label":"Usable rain","unit":"mm","round":0,"expr":{"op":"div","args":[{"ref":"nowhere"},2]}}],"views":[{"id":"summary","type":"values","items":["stored","overflow","days","full","yield"]},{"id":"curve","type":"chart","title":"Water kept by rainfall","x":"rain","points":31,"series":[{"node":"stored","label":"Stored"},{"node":"overflow","label":"Overflow"}]},{"id":"story","type":"text","template":"{profile}: {rain} on {area} collects {yield}; the tank keeps {stored}, {overflow} overflows and it lasts {days}."},{"id":"surfaces","type":"table","columns":["Surface","Runoff share"],"rows":[["Metal","95 %"],["Tile","85 %"],["Gravel","60 %"]]},{"id":"how","type":"steps","steps":[{"id":"catch","title":"Catch","text":"Roof area times usable rain times the surface share."},{"id":"keep","title":"Keep","text":"The tank holds at most its size; the rest overflows."}]}]}
```

Plain words stay readable.
```ycoding-ui
{"v": 2, "op": "finalize", "id": "broken", "base": 1}
```
"####;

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
            .children(gpui_view::intelligent::answer_tray(
                &self.interaction,
                &self.state,
                ycoding_desktop::presentation::shell_palette("dark", true),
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

fn click_visible(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let height = cx.update(|window, _| f32::from(window.viewport_size().height));
    let width = cx.update(|window, _| f32::from(window.viewport_size().width));
    for _ in 0..16 {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is rendered"));
        let (top, bottom) = (f32::from(bounds.top()), f32::from(bounds.bottom()));
        if top >= 0. && bottom <= height {
            return click(cx, selector);
        }
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(gpui::px(width / 2.), gpui::px(height / 2.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(
                gpui::px(0.),
                gpui::px(height / 2. - (top + bottom) / 2.),
            )),
            ..Default::default()
        });
        cx.run_until_parked();
    }
    panic!("{selector} cannot be scrolled into the {height}px viewport");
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
fn an_answer_opens_exploded_assembles_on_request_and_explodes_again_without_changing_a_result(
    cx: &mut TestAppContext,
) {
    let (_, cx) = open(cx, COOLER, false);
    assert!(
        shows(cx, "explode-value-msg_a-cooler=100 %"),
        "a new answer opens exploded"
    );
    assert!(shows(cx, "readout-msg_a-cooler-temp=60.5 °C"));
    click(cx, "assemble-msg_a-cooler");
    assert!(shows(cx, "explode-value-msg_a-cooler=0 %"), "assembled");
    click(cx, "save-msg_a-cooler");
    assert!(shows(cx, "saved-msg_a-cooler-1"));
    click(cx, "assemble-msg_a-cooler");
    assert!(
        shows(cx, "explode-value-msg_a-cooler=100 %"),
        "explode again"
    );
    click(cx, "restore-saved-msg_a-cooler-1");
    assert!(
        shows(cx, "explode-value-msg_a-cooler=0 %"),
        "restoring a saved scenario restores the saved separation"
    );
    assert!(shows(cx, "readout-msg_a-cooler-temp=60.5 °C"));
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
fn saved_scenario_stays_fixed_while_live_moves_and_restore_appends_a_revision(
    cx: &mut TestAppContext,
) {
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
        shows(cx, "saved-msg_a-cooler-2"),
        "restoring appends a revision"
    );
    assert!(
        shows(cx, "saved-msg_a-cooler-1"),
        "the restored snapshot is preserved"
    );
}

#[gpui::test]
fn a_saved_scenario_header_keeps_its_title_on_at_most_two_lines_at_every_width(
    cx: &mut TestAppContext,
) {
    let (_, cx) = open(cx, COOLER, false);
    click(cx, "save-msg_a-cooler");
    click(cx, "view-saved-msg_a-cooler-1");
    for width in (400..=1200).rev().step_by(6) {
        cx.simulate_resize(gpui::size(gpui::px(width as f32), gpui::px(2400.)));
        cx.run_until_parked();
        let title = cx
            .debug_bounds("block-title-msg_a-cooler")
            .unwrap_or_else(|| panic!("the block title is rendered at {width}px"));
        assert!(
            title.size.width >= gpui::px(159.) && title.size.height <= gpui::px(60.),
            "title is {:?} at a {width}px window",
            title.size
        );
    }
}

#[gpui::test]
fn comparing_forking_and_moving_a_control_follow_the_preview_rules(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, COOLER, false);
    for _ in 0..20 {
        click(cx, "more-msg_a-cooler-power");
    }
    click(cx, "save-msg_a-cooler");
    click(cx, "preset-msg_a-cooler-workload-2");
    click(cx, "view-saved-msg_a-cooler-1");
    assert!(shows(cx, "live-msg_a-cooler"));
    assert!(
        shows(cx, "compare-msg_a-cooler-1-CPU temperature"),
        "the preview lists what differs from live"
    );
    click(cx, "more-msg_a-cooler-time");
    assert!(
        !shows(cx, "live-msg_a-cooler"),
        "moving a control leaves the preview for live"
    );
    click(cx, "fork-saved-msg_a-cooler-1");
    assert!(shows(cx, "saved-msg_a-cooler-2"));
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
fn an_ask_whose_answer_left_the_conversation_stays_removable_until_cleared(
    cx: &mut TestAppContext,
) {
    let (sheet, cx) = open(cx, BICYCLE, false);
    click(cx, "part-msg_a-bike-sprocket-7");
    click(cx, "ask-part-msg_a-bike");
    assert!(shows(cx, "ask-chip-msg_a-bike/part"));
    assert!(!shows(cx, "ask-detached"));

    sheet.update(cx, |sheet, cx| {
        let session = vec![
            message("msg_q", true, "Show me how the cooler works"),
            message("msg_b", false, BICYCLE),
        ];
        sheet.state = state(session.clone());
        sheet.session = session;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shows(cx, "ask-detached"));
    assert!(shows(cx, "ask-chip-msg_a-bike/part"));
    assert!(shows(cx, "ask-stale-msg_a-bike/part"));

    click(cx, "ask-remove-msg_a-bike/part");
    assert!(!shows(cx, "ask-detached"));
    assert!(!shows(cx, "ask-chip-msg_a-bike/part"));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.outbound.get()), 0);
}

#[gpui::test]
fn stale_context_empty_revision_missing_part_and_valid_sibling_stay_removable_once_at_composer(
    cx: &mut TestAppContext,
) {
    let gearbox_v1 = concat!(
        "A two-part gearbox.\n\n```ycoding-ui\n",
        r#"{"v":2,"op":"create","id":"gearbox","kind":"assembly","title":"Gearbox","fallback":"Gearbox","scene":{"units":"mm","parts":[{"id":"base","label":"Base","shape":{"type":"box","size":[80,20,60]}},{"id":"cap","label":"Top Cap","shape":{"type":"box","size":[80,12,60]},"position":[0,18,0]}]},"views":[{"id":"model","type":"scene","yaw":20,"pitch":15}]}"#,
        "\n```"
    );
    let gearbox_v2 = format!(
        "{gearbox_v1}\n```ycoding-ui\n{}\n```",
        r#"{"v":2,"op":"patch","id":"gearbox","base":1,"title":"Gearbox v2"}"#
    );
    let gearbox_missing_cap = concat!(
        "A two-part gearbox.\n\n```ycoding-ui\n",
        r#"{"v":2,"op":"create","id":"gearbox","kind":"assembly","title":"Gearbox","fallback":"Gearbox","scene":{"units":"mm","parts":[{"id":"base","label":"Base","shape":{"type":"box","size":[80,20,60]}}]},"views":[{"id":"model","type":"scene","yaw":20,"pitch":15}]}"#,
        "\n```"
    );

    let initial = vec![
        message("msg_q1", true, "Show gearbox"),
        message("msg_a", false, gearbox_v1),
        message("msg_q2", true, "Show cooler"),
        message("msg_b", false, COOLER),
    ];
    let (sheet, cx) = cx.add_window_view(move |_, _| FocusSheet {
        state: state(initial.clone()),
        session: initial,
        ..Default::default()
    });
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(2400.)));
    cx.run_until_parked();

    click_visible(cx, "part-msg_a-gearbox-cap");
    click_visible(cx, "ask-part-msg_a-gearbox");
    click_visible(cx, "part-msg_b-cooler-plate");
    click_visible(cx, "ask-part-msg_b-cooler");
    assert!(shows(cx, "ask-preview-msg_a-gearbox"));
    assert!(shows(cx, "ask-preview-msg_b-cooler"));
    assert!(!shows(cx, "ask-detached"));

    let edited = vec![
        message("msg_q1", true, "Show gearbox"),
        message("msg_a", false, &gearbox_v2),
        message("msg_q2", true, "Show cooler"),
        message("msg_b", false, COOLER),
    ];
    sheet.update(cx, |sheet, cx| {
        sheet.state = state(edited.clone());
        sheet.session = edited;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shows(cx, "ask-detached"));
    assert!(!shows(cx, "ask-preview-msg_a-gearbox"));
    assert!(shows(cx, "ask-chip-msg_a-gearbox/part"));
    assert!(shows(cx, "ask-stale-msg_a-gearbox/part"));
    assert!(shows(cx, "ask-detached-changed"));
    assert!(!shows(cx, "ask-detached-unavailable"));
    assert!(shows(cx, "ask-preview-msg_b-cooler"));
    assert!(shows(cx, "ask-chip-msg_b-cooler/part"));
    assert!(!shows(cx, "ask-stale-msg_b-cooler/part"));
    click(cx, "ask-remove-msg_a-gearbox/part");
    assert!(!shows(cx, "ask-detached"));
    assert!(!shows(cx, "ask-chip-msg_a-gearbox/part"));
    assert!(shows(cx, "ask-preview-msg_b-cooler"));
    assert!(shows(cx, "ask-chip-msg_b-cooler/part"));
    assert!(!shows(cx, "ask-stale-msg_b-cooler/part"));

    let reset = vec![
        message("msg_q1", true, "Show gearbox"),
        message("msg_a", false, gearbox_v1),
        message("msg_q2", true, "Show cooler"),
        message("msg_b", false, COOLER),
    ];
    sheet.update(cx, |sheet, cx| {
        sheet.state = state(reset.clone());
        sheet.session = reset;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shows(cx, "part-detail-msg_a-gearbox-cap"));
    click_visible(cx, "ask-part-msg_a-gearbox");
    assert!(shows(cx, "ask-preview-msg_a-gearbox"));
    assert!(!shows(cx, "ask-detached"));

    let missing_part = vec![
        message("msg_q1", true, "Show gearbox"),
        message("msg_a", false, gearbox_missing_cap),
        message("msg_q2", true, "Show cooler"),
        message("msg_b", false, COOLER),
    ];
    sheet.update(cx, |sheet, cx| {
        sheet.state = state(missing_part.clone());
        sheet.session = missing_part;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shows(cx, "ask-detached"));
    assert!(!shows(cx, "ask-preview-msg_a-gearbox"));
    assert!(shows(cx, "ask-chip-msg_a-gearbox/part"));
    assert!(shows(cx, "ask-stale-msg_a-gearbox/part"));
    assert!(shows(cx, "ask-detached-changed"));
    assert!(!shows(cx, "ask-detached-unavailable"));
    assert!(shows(cx, "ask-preview-msg_b-cooler"));
    assert!(!shows(cx, "ask-stale-msg_b-cooler/part"));

    let restored_part = vec![
        message("msg_q1", true, "Show gearbox"),
        message("msg_a", false, gearbox_v1),
        message("msg_q2", true, "Show cooler"),
        message("msg_b", false, COOLER),
    ];
    sheet.update(cx, |sheet, cx| {
        sheet.state = state(restored_part.clone());
        sheet.session = restored_part;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!shows(cx, "ask-detached"));
    assert!(shows(cx, "ask-preview-msg_a-gearbox"));
    assert!(shows(cx, "ask-chip-msg_a-gearbox/part"));
    assert!(!shows(cx, "ask-stale-msg_a-gearbox/part"));

    sheet.update(cx, |sheet, cx| {
        sheet.state = state(Vec::new());
        sheet.session = Vec::new();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(shows(cx, "ask-detached"));
    assert!(shows(cx, "ask-detached-unavailable"));
    assert!(!shows(cx, "ask-detached-changed"));
    assert!(!shows(cx, "ask-preview-msg_a-gearbox"));
    assert!(!shows(cx, "ask-preview-msg_b-cooler"));
    assert!(shows(cx, "ask-chip-msg_a-gearbox/part"));
    assert!(shows(cx, "ask-stale-msg_a-gearbox/part"));
    assert!(shows(cx, "ask-chip-msg_b-cooler/part"));
    assert!(shows(cx, "ask-stale-msg_b-cooler/part"));
    click(cx, "ask-remove-msg_a-gearbox/part");
    assert!(shows(cx, "ask-detached"));
    assert!(!shows(cx, "ask-chip-msg_a-gearbox/part"));
    assert!(shows(cx, "ask-chip-msg_b-cooler/part"));
    click(cx, "ask-remove-msg_b-cooler/part");
    assert!(!shows(cx, "ask-detached"));
    assert!(!shows(cx, "ask-chip-msg_b-cooler/part"));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.outbound.get()), 0);
}

#[gpui::test]
fn coalesced_release_rotates_without_selecting_and_preserves_the_next_pick(
    cx: &mut TestAppContext,
) {
    use gpui::{MouseButton, point, px};
    let (_, cx) = open(cx, COOLER, false);
    let center = cx.debug_bounds("scene-msg_a-cooler").unwrap().center();
    let start = center - point(px(50.), px(0.));
    cx.simulate_mouse_down(start, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(center, MouseButton::Right, Default::default());
    cx.run_until_parked();
    assert!(!shows(cx, "part-detail-msg_a-cooler"));
    cx.simulate_mouse_up(center, MouseButton::Left, Default::default());
    cx.run_until_parked();
    assert!(!shows(cx, "part-detail-msg_a-cooler"));
    cx.simulate_keystrokes("0");
    cx.simulate_click(center, Default::default());
    cx.run_until_parked();
    assert!(shows(cx, "part-detail-msg_a-cooler"));
}

#[gpui::test]
fn a_scrolled_assembly_keeps_its_opener_after_drag_pick_and_window_resize(cx: &mut TestAppContext) {
    use gpui::{MouseButton, point, px, size};
    let answer = format!(
        "{}{}",
        "Before handling the camera, disconnect the battery.\n\n".repeat(12),
        concat!(
            "```ycoding-ui\n",
            r#"{"v":2,"op":"create","id":"camera","kind":"assembly","title":"Compact camera","fallback":"Camera body","scene":{"units":"mm","parts":[{"id":"body","label":"Body","shape":{"type":"box","size":[100,50,24]}}]},"views":[{"id":"model","type":"scene","yaw":0,"pitch":0}]}"#,
            "\n```",
        )
    );
    let (sheet, cx) = open(cx, &answer, false);
    let viewport = size(px(1363.), px(630.));
    cx.simulate_resize(viewport);
    cx.run_until_parked();
    cx.simulate_event(gpui::ScrollEvent {
        position: point(px(680.), px(350.)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-1400.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("focus-prompt-msg_q").unwrap().top() < px(0.));
    let opener = cx.debug_bounds("expand-msg_a-camera").unwrap();
    assert!(opener.top() >= px(0.) && opener.bottom() < viewport.height);
    let stage = cx.debug_bounds("scene-msg_a-camera").unwrap();
    click(cx, "expand-msg_a-camera");
    let center = cx.debug_bounds("scene-msg_a-camera").unwrap().center();
    let end = center + point(px(72.), px(36.));
    let home = "camera-msg_a-camera=yaw:0.00,pitch:0.00";
    assert!(shows(cx, home));
    cx.simulate_mouse_down(center, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(end, MouseButton::Left, Default::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    cx.run_until_parked();
    assert!(!shows(cx, home));
    assert!(!shows(cx, "part-detail-msg_a-camera-body"));
    cx.simulate_keystrokes("0");
    assert!(shows(cx, home));
    cx.simulate_mouse_down(center, MouseButton::Left, Default::default());
    cx.simulate_mouse_move(
        center + point(px(1.), px(0.)),
        MouseButton::Left,
        Default::default(),
    );
    cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
    cx.run_until_parked();
    assert!(!shows(cx, home));
    assert!(!shows(cx, "part-detail-msg_a-camera-body"));
    cx.simulate_keystrokes("0");
    assert!(shows(cx, home));
    cx.simulate_click(center, Default::default());
    cx.run_until_parked();
    assert!(shows(cx, "part-detail-msg_a-camera-body"));
    cx.simulate_resize(size(px(1363.), px(1800.)));
    cx.run_until_parked();
    cx.simulate_resize(viewport);
    cx.run_until_parked();
    click(cx, "expand-msg_a-camera");
    assert_eq!(cx.debug_bounds("expand-msg_a-camera").unwrap(), opener);
    assert_eq!(cx.debug_bounds("scene-msg_a-camera").unwrap(), stage);
    assert!(shows(cx, "part-detail-msg_a-camera-body"));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.outbound.get()), 0);
}

#[gpui::test]
fn expanded_scene_is_window_relative_and_escape_preserves_part_and_transcript(
    cx: &mut TestAppContext,
) {
    let (sheet, cx) = open(cx, BICYCLE, false);
    cx.simulate_resize(gpui::size(gpui::px(950.), gpui::px(816.)));
    cx.run_until_parked();
    click_visible(cx, "expand-msg_a-bike");
    let expanded = cx.debug_bounds("scene-msg_a-bike").unwrap();
    assert!(
        expanded.size.width > gpui::px(850.) && expanded.bottom() <= gpui::px(816.),
        "{expanded:?}"
    );
    let prose = cx.debug_bounds("segment-msg_a-0").unwrap();
    cx.simulate_keystrokes("1 right");
    assert!(shows(cx, "part-detail-msg_a-bike"));
    cx.simulate_keystrokes("escape");
    assert!(shows(cx, "part-detail-msg_a-bike"));
    assert!(cx.debug_bounds("scene-msg_a-bike").unwrap().size.width < expanded.size.width);
    assert_eq!(cx.debug_bounds("segment-msg_a-0").unwrap(), prose);
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.outbound.get()), 0);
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
        assert!(
            String::from_utf8_lossy(&result.stdout)
                .contains("Board scope pressed: Prompt, then Project"),
            "{viewport}: the Board scope selector must expose the active scope as pressed"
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

#[derive(Default)]
struct SyncSheet {
    state: ui::State,
    session: Vec<ui::Message>,
    interaction: gpui_view::TranscriptUi,
    intents: Rc<RefCell<Vec<Intent>>>,
}

impl Render for SyncSheet {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let submit: Rc<dyn Fn(Intent)> = {
            let intents = self.intents.clone();
            Rc::new(move |intent| intents.borrow_mut().push(intent))
        };
        gpui_view::intelligent::sync_scenarios(&self.interaction, &self.state, &submit);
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
                submit,
                Rc::new(|_, _, _, _| {}),
                &self.interaction,
            ))
    }
}

fn answer_with(text: &str) -> Vec<ui::Message> {
    vec![
        message("msg_q", true, "Show me how the cooler works"),
        message("msg_a", false, text),
    ]
}

fn loads(
    sheet: &gpui::Entity<SyncSheet>,
    cx: &mut gpui::VisualTestContext,
) -> Vec<(u64, String, u64)> {
    sheet.read_with(cx, |sheet, _| {
        sheet
            .intents
            .borrow()
            .iter()
            .filter_map(|intent| match intent {
                Intent::LoadScenarios {
                    connection,
                    epoch,
                    session,
                } => Some((*connection, session.clone(), *epoch)),
                _ => None,
            })
            .collect()
    })
}

fn frames(sheet: &gpui::Entity<SyncSheet>, cx: &mut gpui::VisualTestContext, count: usize) {
    for _ in 0..count {
        sheet.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
}

fn shown(
    sheet: &gpui::Entity<SyncSheet>,
    cx: &mut gpui::VisualTestContext,
    session: &str,
    epoch: u64,
    text: &str,
    loaded: BTreeMap<Key, Block>,
) {
    sheet.update(cx, |sheet, _| {
        let messages = answer_with(text);
        sheet.state = session_state(session, messages.clone());
        sheet.state.scenarios_epoch = epoch;
        if !loaded.is_empty() {
            sheet.state.scenarios_session = session.into();
            sheet.state.scenarios = loaded;
        }
        sheet.session = messages;
    });
    frames(sheet, cx, 2);
}

fn saved_by_another_client(part: u64) -> BTreeMap<Key, Block> {
    BTreeMap::from([(
        Key {
            message: "msg_a".into(),
            part,
            block: "cooler".into(),
        },
        Block {
            head: 1,
            current: Some("scn_other".into()),
            entries: vec![Entry {
                id: "scn_other".into(),
                action: Action::Save,
                from: None,
                label: "Saved 80 W".into(),
                revision: 0,
                content: serde_json::json!({"values": {"power": 80.0}, "selected": null}),
                created: 1,
            }],
        },
    )])
}

#[gpui::test]
fn saved_scenarios_load_on_first_render_and_on_every_reopen_without_a_user_event(
    cx: &mut TestAppContext,
) {
    let (sheet, cx) = cx.add_window_view(|_, _| {
        let session = answer_with(COOLER);
        let mut state = session_state("ses_one", session.clone());
        state.scenarios_epoch = 1;
        SyncSheet {
            state,
            session,
            ..Default::default()
        }
    });
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(2400.)));
    cx.run_until_parked();
    frames(&sheet, cx, 3);
    assert_eq!(
        loads(&sheet, cx),
        vec![(4, "ses_one".to_owned(), 1)],
        "the first render asks once, however many frames follow"
    );
    assert!(!shows(cx, "saved-msg_a-cooler-1"));

    shown(&sheet, cx, "ses_one", 1, COOLER, saved_by_another_client(1));
    assert!(
        !shows(cx, "saved-msg_a-cooler-1"),
        "a saved scenario keyed to another part of the message is not this block's"
    );
    shown(&sheet, cx, "ses_one", 1, COOLER, saved_by_another_client(0));
    assert!(
        shows(cx, "saved-msg_a-cooler-1"),
        "the loaded scenario appears without another user event"
    );
    assert_eq!(
        loads(&sheet, cx).len(),
        1,
        "applying a result asks for nothing"
    );

    let stale = saved_by_another_client(0);
    shown(&sheet, cx, "ses_two", 2, COOLER, BTreeMap::new());
    sheet.update(cx, |sheet, _| {
        sheet.state.scenarios_session = "ses_one".into();
        sheet.state.scenarios = stale;
    });
    frames(&sheet, cx, 2);
    assert_eq!(
        loads(&sheet, cx).last(),
        Some(&(4, "ses_two".to_owned(), 2)),
        "another Session asks for its own scenarios"
    );
    assert!(
        !shows(cx, "saved-msg_a-cooler-1"),
        "a result loaded for the previous Session never reaches this one"
    );

    shown(&sheet, cx, "ses_one", 3, COOLER, BTreeMap::new());
    assert_eq!(
        loads(&sheet, cx).last(),
        Some(&(4, "ses_one".to_owned(), 3)),
        "reopening a Session asks again under its new epoch"
    );
    assert_eq!(loads(&sheet, cx).len(), 3);
    shown(&sheet, cx, "ses_one", 3, COOLER, saved_by_another_client(0));
    assert!(shows(cx, "saved-msg_a-cooler-1"));
    assert!(
        !shows(cx, "saved-msg_a-cooler-2"),
        "the same saved scenario never appears twice"
    );
    assert_eq!(loads(&sheet, cx).len(), 3);
}

#[gpui::test]
fn a_transcript_without_interactive_blocks_never_loads_until_one_arrives(cx: &mut TestAppContext) {
    let (sheet, cx) = cx.add_window_view(|_, _| {
        let session = answer_with("Plain words only.");
        let mut state = session_state("ses_one", session.clone());
        state.scenarios_epoch = 1;
        SyncSheet {
            state,
            session,
            ..Default::default()
        }
    });
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(2400.)));
    frames(&sheet, cx, 3);
    assert!(loads(&sheet, cx).is_empty());
    shown(&sheet, cx, "ses_one", 1, COOLER, BTreeMap::new());
    assert_eq!(loads(&sheet, cx), vec![(4, "ses_one".to_owned(), 1)]);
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
    launch_answer(cx, COOLER, scenarios, mode)
}

fn launch_answer<'a>(
    cx: &'a mut TestAppContext,
    answer: &str,
    scenarios: &std::path::Path,
    mode: ui::Mode,
) -> &'a mut gpui::VisualTestContext {
    let session = vec![
        message("msg_q", true, "Show me how the cooler works"),
        message("msg_a", false, answer),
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

fn preset(answer: &str, label: &str) -> &'static str {
    let block = answer
        .split("```ycoding-ui\n")
        .nth(1)
        .and_then(|rest| rest.split("\n```").next())
        .expect("the answer carries a ycoding-ui block");
    let spec: serde_json::Value = serde_json::from_str(block).expect("the block is JSON");
    let choice = spec["inputs"]
        .as_array()
        .and_then(|inputs| inputs.iter().find(|input| input["type"] == "scenario"))
        .expect("the answer declares a scenario input");
    let position = choice["scenarios"]
        .as_array()
        .and_then(|ids| {
            ids.iter().position(|id| {
                spec["scenarios"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|scenario| scenario["id"] == *id && scenario["label"] == label)
            })
        })
        .unwrap_or_else(|| panic!("the scenario input offers a {label} preset"));
    Box::leak(
        format!(
            "preset-msg_a-{}-{}-{position}",
            spec["id"].as_str().unwrap(),
            choice["id"].as_str().unwrap()
        )
        .into_boxed_str(),
    )
}

fn scenario_probe(answer: &str, label: &str) -> &'static str {
    let selector = preset(answer, label).replacen("preset-", "scenario-", 1);
    let stem = selector.rsplit_once('-').unwrap().0.to_owned();
    Box::leak(format!("{stem}={label} preset").into_boxed_str())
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

#[gpui::test]
fn lens_opens_at_f2_8_and_the_stop_updates_opening_light_and_depth(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, LENS, false);
    assert!(shows(cx, "intelligent-msg_a-lens"), "lens block renders");
    assert!(shows(cx, "scene-msg_a-lens"), "real 3D lens viewport");
    assert!(shows(cx, "readout-msg_a-lens-opening=17.9 mm"));
    assert!(shows(cx, "readout-msg_a-lens-light=41.3 %"));
    assert!(shows(cx, "readout-msg_a-lens-depth=26 cm"));
    assert!(
        shows(cx, "value-msg_a-lens-stop=f-number 2.8"),
        "stop index 4 reads as its f-number, not as 4"
    );
    for _ in 0..9 {
        click(cx, "more-msg_a-lens-stop");
    }
    assert!(shows(cx, "value-msg_a-lens-stop=f-number 8.0"));
    assert!(shows(cx, "readout-msg_a-lens-opening=6.3 mm"));
    assert!(shows(cx, "readout-msg_a-lens-light=5.1 %"));
    assert!(shows(cx, "readout-msg_a-lens-depth=77 cm"));
}

#[gpui::test]
fn lens_parts_and_rays_answer_to_the_same_controls(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, LENS, false);
    assert!(
        shows(cx, "part-detail-msg_a-lens-iris"),
        "the scene opens with its selected iris"
    );
    assert!(
        shows(cx, "value-dial-msg_a-lens"),
        "one dial leads the values group that holds the iris's bound readout"
    );
    assert!(
        !shows(cx, "part-dial-msg_a-lens"),
        "the selected part's detail does not repeat the dial"
    );
    click(cx, "part-msg_a-lens-iris");
    assert!(
        !shows(cx, "part-detail-msg_a-lens"),
        "choosing the chosen part clears it"
    );
    assert!(
        shows(cx, "value-dial-msg_a-lens") && shows(cx, "part-msg_a-lens-front-element"),
        "a cleared selection leaves the dial and the part list usable"
    );
    click(cx, "part-msg_a-lens-iris");
    assert!(shows(cx, "part-detail-msg_a-lens-iris"));
    click(cx, "toggle-msg_a-lens-rays");
    assert!(
        shows(cx, "part-detail-msg_a-lens-iris"),
        "rays keep the selected part"
    );
}

#[gpui::test]
fn lens_dial_sizes_match_the_reference_cascade(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, LENS, false);
    for (window_w, window_h, expected) in [
        (1200., 900., 63.),
        (1200., 800., 54.),
        (910., 800., 49.),
        (635., 800., 39.),
        (635., 900., 39.),
    ] {
        cx.simulate_resize(gpui::size(gpui::px(window_w), gpui::px(window_h)));
        cx.run_until_parked();
        let bounds = cx
            .debug_bounds("value-dial-msg_a-lens")
            .expect("value dial should remain visible");
        assert_eq!(
            f32::from(bounds.size.width),
            expected,
            "dial width at {window_w}x{window_h}"
        );
        assert_eq!(
            f32::from(bounds.size.height),
            expected,
            "dial height at {window_w}x{window_h}"
        );
    }
}

#[gpui::test]
fn workers_count_changes_its_readout(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, WORKERS, false);
    assert!(shows(cx, "intelligent-msg_a-workers"));
    assert!(shows(cx, "entry-msg_a-workers-workers=4"));
    assert!(shows(cx, "readout-msg_a-workers-capacity=80 items/s"));
    click(cx, "more-msg_a-workers-workers");
    assert!(shows(cx, "entry-msg_a-workers-workers=5"));
    assert!(
        shows(cx, "readout-msg_a-workers-capacity=100 items/s"),
        "five 50 ms workers serve 100 items/s"
    );
}

#[gpui::test]
fn queue_plans_compare_the_baseline_with_both_alternatives_in_one_block(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, QUEUE, false);
    assert!(shows(cx, "readout-msg_a-queue-capacity=80 items/s"));
    assert!(shows(cx, "readout-msg_a-queue-peak=1,200 items"));
    assert!(shows(cx, "readout-msg_a-queue-latency=15,050 ms"));
    assert!(shows(cx, "readout-msg_a-queue-clear=90 s"));
    click(cx, "preset-msg_a-queue-plan-1");
    assert!(shows(cx, "readout-msg_a-queue-capacity=120 items/s"));
    assert!(shows(cx, "readout-msg_a-queue-peak=0 items"));
    assert!(shows(cx, "readout-msg_a-queue-latency=50 ms"));
    assert!(shows(cx, "readout-msg_a-queue-clear=30 s"));
    assert!(shows(cx, "scenario-msg_a-queue-plan=Six workers preset"));
    click(cx, "preset-msg_a-queue-plan-2");
    assert!(shows(cx, "readout-msg_a-queue-capacity=133 items/s"));
    assert!(shows(cx, "readout-msg_a-queue-peak=0 items"));
    assert!(shows(cx, "readout-msg_a-queue-latency=30 ms"));
    assert!(shows(cx, "scenario-msg_a-queue-plan=Faster service preset"));
    click(cx, "preset-msg_a-queue-plan-0");
    assert!(shows(cx, "readout-msg_a-queue-latency=15,050 ms"));
    assert!(shows(cx, "readout-msg_a-queue-clear=90 s"));
    assert!(shows(cx, "scenario-msg_a-queue-plan=Baseline preset"));
}

#[gpui::test]
fn worker_profiles_match_the_golden_plans(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, WORKERS, false);
    assert!(shows(cx, "readout-msg_a-workers-capacity=80 items/s"));
    assert!(shows(cx, "readout-msg_a-workers-peak=800 items"));
    assert!(shows(cx, "readout-msg_a-workers-peak-wait=10,050 ms"));
    assert!(shows(cx, "readout-msg_a-workers-drain=40 s"));
    click(cx, "preset-msg_a-workers-profile-1");
    assert!(shows(cx, "readout-msg_a-workers-capacity=120 items/s"));
    assert!(shows(cx, "readout-msg_a-workers-peak=400 items"));
    assert!(shows(cx, "readout-msg_a-workers-peak-wait=3,383 ms"));
    assert!(shows(cx, "readout-msg_a-workers-drain=7 s"));
    click(cx, "preset-msg_a-workers-profile-2");
    assert!(shows(cx, "readout-msg_a-workers-capacity=133 items/s"));
    assert!(shows(cx, "readout-msg_a-workers-peak=267 items"));
    assert!(shows(cx, "readout-msg_a-workers-peak-wait=2,030 ms"));
    assert!(shows(cx, "readout-msg_a-workers-drain=4 s"));
}

#[gpui::test]
fn the_portrait_preset_sets_f1_8_and_turns_the_rays_off_after_an_f8_save_and_restore(
    cx: &mut TestAppContext,
) {
    let (_, cx) = open(cx, LENS, false);
    for _ in 0..9 {
        click_visible(cx, "more-msg_a-lens-stop");
    }
    click_visible(cx, "toggle-msg_a-lens-rays");
    assert!(shows(cx, "readout-msg_a-lens-aperture=8.0"));
    click_visible(cx, "save-msg_a-lens");
    assert!(shows(cx, "saved-msg_a-lens-1"));
    click_visible(cx, preset(LENS, "Portrait"));
    assert!(shows(cx, scenario_probe(LENS, "Portrait")));
    assert!(shows(cx, "readout-msg_a-lens-aperture=1.8"));
    assert!(shows(cx, "readout-msg_a-lens-opening=27.8 mm"));
    assert!(shows(cx, "readout-msg_a-lens-light=100.0 %"));
    assert!(shows(cx, "readout-msg_a-lens-depth=17 cm"));
    click_visible(cx, "restore-saved-msg_a-lens-1");
    assert!(shows(cx, "readout-msg_a-lens-aperture=8.0"));
    assert!(shows(cx, "readout-msg_a-lens-opening=6.3 mm"));
    assert!(shows(cx, "readout-msg_a-lens-light=5.1 %"));
    assert!(shows(cx, "readout-msg_a-lens-depth=77 cm"));
    assert!(!shows(cx, scenario_probe(LENS, "Portrait")));
    assert!(
        shows(cx, "saved-msg_a-lens-2"),
        "restore appends a revision"
    );
}

const LENS_F4_PATCH: &str = r#"{"v":2,"op":"patch","id":"lens","base":1,"inputs":[{"id":"stop","type":"slider","label":"Aperture stop","min":0,"max":19,"step":1,"default":7}]}"#;

fn follow_up(sheet: &gpui::Entity<FocusSheet>, cx: &mut gpui::VisualTestContext, reply: &str) {
    let messages = vec![
        message("msg_q", true, "Show me how the lens works"),
        message("msg_a", false, LENS),
        message("msg_t", true, "Set aperture to f/4"),
        message("msg_r", false, reply),
    ];
    sheet.update(cx, |sheet, cx| {
        sheet.state = state(messages.clone());
        sheet.session = messages;
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn an_unqualified_patch_in_a_later_answer_cannot_change_an_earlier_answers_block(
    cx: &mut TestAppContext,
) {
    let (sheet, cx) = open(cx, LENS, false);
    assert!(shows(cx, "readout-msg_a-lens-aperture=2.8"));
    let reply = format!("Set to f/4.\n```ycoding-ui\n{LENS_F4_PATCH}\n```\n");
    follow_up(&sheet, cx, &reply);
    assert!(shows(cx, "intelligent-msg_a-lens"));
    assert!(shows(cx, "readout-msg_a-lens-aperture=2.8"));
    assert!(shows(cx, "readout-msg_a-lens-depth=26 cm"));
    assert!(!shows(cx, "readout-msg_a-lens-aperture=4.0"));
    assert!(!shows(cx, "intelligent-msg_r-lens"));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.outbound.get()), 0);
}

fn lens_f4_reply() -> String {
    let slider = "\"label\":\"Aperture stop\",\"min\":0,\"max\":19,\"step\":1,\"default\":4";
    let everyday = "{\"id\":\"everyday\",\"label\":\"Everyday\",\"values\":{\"stop\":4,";
    assert!(
        LENS.contains(slider) && LENS.contains(everyday),
        "the fixture declares the f/2.8 slider default and the Everyday preset it blends in"
    );
    LENS.replacen(slider, &slider.replace("\"default\":4", "\"default\":7"), 1)
        .replacen(everyday, &everyday.replace("\"stop\":4", "\"stop\":7"), 1)
}

fn reply_in(
    sheet: &gpui::Entity<FocusSheet>,
    cx: &mut gpui::VisualTestContext,
    session: &str,
    (prompt, said): (&str, &str),
    (reply, text): (&str, &str),
) {
    let messages = vec![
        message("msg_q", true, "Show me how the lens works"),
        message("msg_a", false, LENS),
        message(prompt, true, said),
        message(reply, false, text),
    ];
    sheet.update(cx, |sheet, cx| {
        sheet.state = session_state(session, messages.clone());
        sheet.session = messages;
        cx.notify();
    });
    cx.run_until_parked();
}

fn ask_with_front_element_and_rays(cx: &mut gpui::VisualTestContext) {
    click_visible(cx, "toggle-msg_a-lens-rays");
    click_visible(cx, "part-msg_a-lens-front-element");
    click_visible(cx, "ask-part-msg_a-lens");
    click_visible(cx, "ask-msg_a-lens");
    assert!(shows(cx, "ask-chip-msg_a-lens/part"));
    assert!(shows(cx, "ask-chip-msg_a-lens/scenario"));
}

fn submit(sheet: &gpui::Entity<FocusSheet>, cx: &mut gpui::VisualTestContext, id: &str) {
    sheet.read_with(cx, |sheet, _| {
        gpui_view::intelligent::record_submission(&sheet.interaction, id)
    });
}

#[gpui::test]
fn after_an_explicit_ask_a_complete_typed_reply_shows_f4_in_its_own_answer_and_leaves_the_source_alone(
    cx: &mut TestAppContext,
) {
    let (sheet, cx) = open(cx, LENS, false);
    ask_with_front_element_and_rays(cx);
    submit(&sheet, cx, "msg_sent");
    let reply = lens_f4_reply();
    reply_in(
        &sheet,
        cx,
        "ses_one",
        ("msg_sent", "Make the background softer?"),
        ("msg_r", &reply),
    );
    assert!(
        shows(cx, "intelligent-msg_r-lens"),
        "the reply is its own block"
    );
    assert!(shows(cx, "readout-msg_r-lens-aperture=4.0"));
    assert!(shows(cx, "readout-msg_r-lens-opening=12.5 mm"));
    assert!(shows(cx, "readout-msg_r-lens-light=20.3 %"));
    assert!(shows(cx, "readout-msg_r-lens-depth=38 cm"));
    assert!(
        shows(cx, "part-detail-msg_r-lens-front-element"),
        "the submitted part chip carries the selected front element"
    );
    assert!(
        shows(cx, "readout-msg_a-lens-aperture=2.8"),
        "the asked answer is unchanged"
    );
    assert!(shows(cx, "readout-msg_a-lens-opening=17.9 mm"));
    assert!(shows(cx, "part-detail-msg_a-lens-front-element"));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.outbound.get()), 0);
}

#[gpui::test]
fn a_typed_reply_after_a_message_that_was_not_submitted_with_the_chips_starts_clean(
    cx: &mut TestAppContext,
) {
    let reply = lens_f4_reply();
    let (sheet, cx) = open(cx, LENS, false);
    ask_with_front_element_and_rays(cx);
    submit(&sheet, cx, "msg_sent");
    reply_in(
        &sheet,
        cx,
        "ses_one",
        ("msg_other", "Set aperture to f/4"),
        ("msg_r", &reply),
    );
    assert!(shows(cx, "readout-msg_r-lens-aperture=4.0"));
    assert!(
        !shows(cx, "part-detail-msg_r-lens-front-element"),
        "a prompt that was not submitted with the chips inherits nothing, whatever it says"
    );
}

#[gpui::test]
fn a_typed_reply_with_the_same_message_id_in_another_session_starts_clean(cx: &mut TestAppContext) {
    let reply = lens_f4_reply();
    let (sheet, cx) = open(cx, LENS, false);
    ask_with_front_element_and_rays(cx);
    submit(&sheet, cx, "msg_sent");
    reply_in(
        &sheet,
        cx,
        "ses_two",
        ("msg_sent", "Set aperture to f/4"),
        ("msg_r", &reply),
    );
    assert!(shows(cx, "readout-msg_r-lens-aperture=4.0"));
    assert!(
        !shows(cx, "part-detail-msg_r-lens-front-element"),
        "the same message ID in another Session inherits nothing"
    );
}

fn lens_compare_reply() -> String {
    let preset = "\"scenarios\":[\"portrait\",\"everyday\",\"landscape\"],\"default\":1";
    let reading = "\"items\":[\"aperture\",\"opening\",\"light\",\"depth\",\"near-m\",\"far-m\"]";
    assert!(
        LENS.contains(preset) && LENS.contains(reading),
        "the fixture opens on the Everyday preset (f/2.8) with a reading that lacks the light ratio"
    );
    LENS.replacen(preset, &preset.replace("\"default\":1", "\"default\":2"), 1)
        .replacen(
            reading,
            &reading.replace("\"light\",", "\"light\",\"light-ratio\","),
            1,
        )
}

#[gpui::test]
fn a_typed_compare_reply_reads_f8_and_f1_8_with_the_19_8_light_ratio_and_leaves_the_source_alone(
    cx: &mut TestAppContext,
) {
    let reply = lens_compare_reply();
    let (sheet, cx) = open(cx, LENS, false);
    submit(&sheet, cx, "msg_compare");
    reply_in(
        &sheet,
        cx,
        "ses_one",
        ("msg_compare", "Compare f/1.8 and f/8"),
        ("msg_r", &reply),
    );
    assert!(
        shows(cx, "intelligent-msg_r-lens"),
        "the reply is its own block"
    );
    let f8 = [
        "readout-msg_r-lens-aperture=8.0",
        "readout-msg_r-lens-opening=6.3 mm",
        "readout-msg_r-lens-light=5.1 %",
        "readout-msg_r-lens-depth=77 cm",
        "readout-msg_r-lens-light-ratio=19.8 ×",
    ];
    let f1_8 = [
        "readout-msg_r-lens-aperture=1.8",
        "readout-msg_r-lens-opening=27.8 mm",
        "readout-msg_r-lens-light=100.0 %",
        "readout-msg_r-lens-depth=17 cm",
        "readout-msg_r-lens-light-ratio=1.0 ×",
    ];
    assert!(
        f8.iter().all(|reading| shows(cx, reading)),
        "the reply opens at f/8"
    );
    click_visible(cx, "less-msg_r-lens-stop");
    assert!(
        shows(cx, "readout-msg_r-lens-aperture=7.1"),
        "one click on its own stop control moves the reply from f/8 to f/7.1"
    );
    for _ in 0..12 {
        click_visible(cx, "less-msg_r-lens-stop");
    }
    assert!(
        f1_8.iter().all(|reading| shows(cx, reading)),
        "its own stop control moves it to f/1.8"
    );
    for _ in 0..13 {
        click_visible(cx, "more-msg_r-lens-stop");
    }
    assert!(
        f8.iter().all(|reading| shows(cx, reading)),
        "and back to f/8"
    );
    assert!(
        [
            "readout-msg_a-lens-aperture=2.8",
            "readout-msg_a-lens-opening=17.9 mm",
            "readout-msg_a-lens-light=41.3 %",
            "readout-msg_a-lens-depth=26 cm",
        ]
        .iter()
        .all(|reading| shows(cx, reading)),
        "the source answer keeps its f/2.8 readings"
    );
    assert!(!shows(cx, "readout-msg_a-lens-light-ratio=19.8 ×"));
    assert_eq!(sheet.read_with(cx, |sheet, _| sheet.outbound.get()), 0);
}

#[gpui::test]
fn lens_selection_and_the_f8_save_return_after_a_relaunch_on_the_same_runtime(
    cx: &mut TestAppContext,
) {
    let directory =
        std::env::temp_dir().join(format!("ycoding-lens-relaunch-{}", std::process::id()));
    let scenarios = directory.join("scenarios.json");
    {
        let first = launch_answer(cx, LENS, &scenarios, ui::Mode::Own);
        for _ in 0..9 {
            click_visible(first, "more-msg_a-lens-stop");
        }
        click_visible(first, "save-msg_a-lens");
        click_visible(first, preset(LENS, "Portrait"));
        assert!(shows(first, "readout-msg_a-lens-aperture=1.8"));
    }
    let relaunched = launch_answer(cx, LENS, &scenarios, ui::Mode::Own);
    assert!(shows(relaunched, "readout-msg_a-lens-aperture=1.8"));
    assert!(shows(relaunched, scenario_probe(LENS, "Portrait")));
    assert!(shows(relaunched, "saved-msg_a-lens-1"));
    assert!(
        !shows(relaunched, "saved-msg_a-lens-2"),
        "no duplicate save"
    );
    click_visible(relaunched, "view-saved-msg_a-lens-1");
    assert!(shows(relaunched, "readout-msg_a-lens-aperture=8.0"));
    let other = launch_answer(cx, LENS, &scenarios, ui::Mode::Shared);
    assert!(shows(other, "readout-msg_a-lens-aperture=2.8"));
    assert!(!shows(other, "saved-msg_a-lens-1"));
    std::fs::remove_dir_all(directory).unwrap();
}

#[gpui::test]
fn an_unseen_subject_composes_controls_from_data(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, NEW_SUBJECT, false);
    assert!(shows(cx, "intelligent-msg_a-paint"));
    assert!(shows(cx, "slider-msg_a-paint-width"));
}

fn harvest(
    cx: &mut gpui::VisualTestContext,
    collected: &str,
    stored: &str,
    overflow: &str,
    lasts: &str,
    fills: &str,
) {
    for (node, shown) in [
        ("yield", collected),
        ("stored", stored),
        ("overflow", overflow),
        ("days", lasts),
        ("full", fills),
    ] {
        assert!(
            shows(
                cx,
                Box::leak(format!("readout-msg_a-rain-{node}={shown}").into_boxed_str())
            ),
            "{node} reads {shown}"
        );
    }
}

fn type_value(cx: &mut gpui::VisualTestContext, input: &'static str, digits: &'static str) {
    click(cx, input);
    cx.simulate_keystrokes(digits);
    cx.simulate_keystrokes("enter");
}

#[gpui::test]
fn a_held_out_rainwater_answer_composes_its_controls_and_every_input_matches_an_independent_model(
    cx: &mut TestAppContext,
) {
    let (sheet, cx) = open(cx, RAIN, false);
    assert!(shows(cx, "intelligent-msg_a-rain"));
    for control in [
        "preset-msg_a-rain-profile-0",
        "preset-msg_a-rain-profile-1",
        "preset-msg_a-rain-profile-2",
        "entry-msg_a-rain-area=80",
        "entry-msg_a-rain-rain=35",
        "entry-msg_a-rain-tank=3000",
        "entry-msg_a-rain-use=140",
        "entry-unit-msg_a-rain-area=m²",
        "entry-unit-msg_a-rain-rain=mm",
        "entry-unit-msg_a-rain-tank=L",
        "entry-unit-msg_a-rain-use=L/day",
        "options-msg_a-rain-surface",
        "option-msg_a-rain-surface-0.95",
        "option-msg_a-rain-surface-0.85",
        "option-msg_a-rain-surface-0.6",
        "toggle-msg_a-rain-flush",
        "chart-msg_a-rain-curve",
        "scenario-msg_a-rain-profile=Typical week preset",
    ] {
        assert!(shows(cx, control), "{control} is composed from the data");
    }
    harvest(cx, "2,312 L", "2,312 L", "0 L", "16.5 days", "no");

    click(cx, "preset-msg_a-rain-profile-2");
    harvest(cx, "8,092 L", "3,000 L", "5,092 L", "21.4 days", "yes");
    assert!(shows(cx, "entry-msg_a-rain-rain=120"));
    assert!(shows(cx, "scenario-msg_a-rain-profile=Storm preset"));
    click(cx, "preset-msg_a-rain-profile-0");
    harvest(cx, "476 L", "476 L", "0 L", "3.4 days", "no");
    assert!(shows(cx, "entry-msg_a-rain-rain=8"));

    click(cx, "entry-msg_a-rain-rain");
    cx.simulate_keystrokes("6 3");
    assert!(shows(cx, "entry-msg_a-rain-rain=63"));
    harvest(cx, "476 L", "476 L", "0 L", "3.4 days", "no");
    cx.simulate_keystrokes("enter");
    harvest(cx, "4,216 L", "3,000 L", "1,216 L", "21.4 days", "yes");

    click(cx, "more-msg_a-rain-area");
    assert!(shows(cx, "entry-msg_a-rain-area=81"));
    harvest(cx, "4,269 L", "3,000 L", "1,269 L", "21.4 days", "yes");
    click(cx, "option-msg_a-rain-surface-0.95");
    harvest(cx, "4,771 L", "3,000 L", "1,771 L", "21.4 days", "yes");
    click(cx, "toggle-msg_a-rain-flush");
    harvest(cx, "4,848 L", "3,000 L", "1,848 L", "21.4 days", "yes");
    click(cx, "option-msg_a-rain-surface-0.6");
    harvest(cx, "3,062 L", "3,000 L", "62 L", "21.4 days", "yes");
    type_value(cx, "entry-msg_a-rain-tank", "3 1 0 0");
    harvest(cx, "3,062 L", "3,062 L", "0 L", "21.9 days", "no");
    type_value(cx, "entry-msg_a-rain-use", "1 5 0");
    harvest(cx, "3,062 L", "3,062 L", "0 L", "20.4 days", "no");

    click(cx, "entry-msg_a-rain-rain");
    cx.simulate_keystrokes("9 9 9 enter");
    assert!(shows(
        cx,
        "entry-note-msg_a-rain-rain=Enter a value from 0 to 150 mm"
    ));
    harvest(cx, "3,062 L", "3,062 L", "0 L", "20.4 days", "no");
    cx.simulate_keystrokes("escape");
    assert!(shows(cx, "entry-msg_a-rain-rain=63"));

    click(cx, "table-msg_a-rain-curve");
    assert!(shows(cx, "chart-msg_a-rain-curve"));
    harvest(cx, "3,062 L", "3,062 L", "0 L", "20.4 days", "no");
    assert_eq!(
        sheet.read_with(cx, |sheet, _| sheet.outbound.get()),
        0,
        "local input sends nothing"
    );
}

#[gpui::test]
fn a_held_out_answer_keeps_its_state_saved_view_and_restore_across_a_session_switch(
    cx: &mut TestAppContext,
) {
    let (sheet, cx) = open(cx, RAIN, false);
    click(cx, "option-msg_a-rain-surface-0.6");
    click(cx, "toggle-msg_a-rain-flush");
    type_value(cx, "entry-msg_a-rain-rain", "6 3");
    type_value(cx, "entry-msg_a-rain-tank", "3 1 0 0");
    type_value(cx, "entry-msg_a-rain-use", "1 5 0");
    harvest(cx, "3,024 L", "3,024 L", "0 L", "20.2 days", "no");
    click(cx, "save-msg_a-rain");
    assert!(shows(cx, "saved-msg_a-rain-1"));
    click(cx, "preset-msg_a-rain-profile-2");
    harvest(cx, "5,760 L", "3,100 L", "2,660 L", "20.7 days", "yes");

    click(cx, "view-saved-msg_a-rain-1");
    harvest(cx, "3,024 L", "3,024 L", "0 L", "20.2 days", "no");
    assert!(
        shows(cx, "live-msg_a-rain"),
        "the saved view labels the way back"
    );
    click(cx, "live-msg_a-rain");
    harvest(cx, "5,760 L", "3,100 L", "2,660 L", "20.7 days", "yes");

    let show = |cx: &mut gpui::VisualTestContext, session: &str| {
        let messages = vec![
            message(
                "msg_q",
                true,
                "How much rainwater can my roof actually save?",
            ),
            message("msg_a", false, RAIN),
        ];
        sheet.update(cx, |sheet, cx| {
            sheet.state = session_state(session, messages.clone());
            sheet.session = messages;
            cx.notify();
        });
        cx.run_until_parked();
    };
    show(cx, "ses_two");
    harvest(cx, "2,312 L", "2,312 L", "0 L", "16.5 days", "no");
    assert!(!shows(cx, "saved-msg_a-rain-1"));
    show(cx, "ses_one");
    harvest(cx, "5,760 L", "3,100 L", "2,660 L", "20.7 days", "yes");
    assert!(shows(cx, "saved-msg_a-rain-1"));

    click(cx, "restore-saved-msg_a-rain-1");
    harvest(cx, "3,024 L", "3,024 L", "0 L", "20.2 days", "no");
    assert!(
        shows(cx, "saved-msg_a-rain-2"),
        "restore appends a revision"
    );
    assert!(
        shows(cx, "saved-msg_a-rain-1"),
        "the original snapshot is kept"
    );
}

#[gpui::test]
fn a_held_out_malformed_block_keeps_the_words_and_the_original_response_without_controls(
    cx: &mut TestAppContext,
) {
    let (_, cx) = open(cx, BROKEN_RAIN, false);
    assert!(
        shows(cx, "segment-msg_a-0"),
        "the words before the block stay"
    );
    assert!(
        shows(cx, "segment-msg_a-1"),
        "the broken block is reported in place"
    );
    assert!(
        shows(cx, "segment-msg_a-2"),
        "the words after the block stay"
    );
    assert!(
        shows(cx, "model-ui-source"),
        "the original response is retained"
    );
    assert!(!shows(cx, "intelligent-msg_a-broken"));
    assert!(!shows(cx, "entry-msg_a-broken-area=80"));
    assert!(!shows(cx, "preset-msg_a-broken-profile-0"));
}

#[test]
fn lens_bicycle_and_workers_journeys_run_in_the_native_fixture() {
    let fixture = std::env::current_exe()
        .expect("test executable")
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|example| example.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene");
    for journey in ["--lens-journey", "--bicycle-journey", "--workers-journey"] {
        let result = std::process::Command::new(&fixture)
            .args(["--offscreen", journey, "1440x1400"])
            .output()
            .expect("run the journey");
        assert!(
            result.status.success(),
            "{journey}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

static FIXTURE_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn visual_scene() -> std::path::PathBuf {
    std::env::current_exe()
        .expect("test executable")
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|example| example.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene")
}

struct Scene {
    view: String,
    viewport: [f32; 2],
    geometry: BTreeMap<String, [f32; 4]>,
}

impl Scene {
    fn rect(&self, name: &str) -> [f32; 4] {
        *self
            .geometry
            .get(name)
            .unwrap_or_else(|| panic!("{name} is rendered in the {} scene", self.view))
    }

    fn named(&self, prefix: &str) -> (&str, [f32; 4]) {
        let mut found = self
            .geometry
            .iter()
            .filter(|(name, _)| name.starts_with(prefix));
        let (name, rect) = found
            .next()
            .unwrap_or_else(|| panic!("a {prefix}* probe is rendered in the {} scene", self.view));
        assert!(found.next().is_none(), "exactly one {prefix}* probe");
        (name, *rect)
    }
}

fn render_scene(scene: &str, viewport: &str) -> Scene {
    let _serial = FIXTURE_SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let output = std::env::temp_dir().join(format!(
        "ycoding-gpui-intelligent-{}-{scene}-{viewport}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&output);
    let result = std::process::Command::new(visual_scene())
        .args(["--offscreen", scene])
        .arg(&output)
        .arg(viewport)
        .output()
        .expect("run the visual_scene fixture");
    assert!(
        result.status.success(),
        "{scene} at {viewport} failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let manifest = std::fs::read_dir(&output)
        .expect("fixture output directory")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .expect("scene manifest");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest).expect("read manifest"))
            .expect("manifest");
    let _ = std::fs::remove_dir_all(&output);
    let number = |value: &serde_json::Value| value.as_f64().expect("number") as f32;
    Scene {
        view: manifest["atelierView"].as_str().expect("view").to_owned(),
        viewport: [
            number(&manifest["viewport"][0]),
            number(&manifest["viewport"][1]),
        ],
        geometry: manifest["geometry"]
            .as_object()
            .expect("geometry")
            .iter()
            .map(|(name, rect)| {
                let rect = rect
                    .as_array()
                    .filter(|rect| rect.len() == 4)
                    .expect("rect");
                (name.clone(), [0, 1, 2, 3].map(|index| number(&rect[index])))
            })
            .collect(),
    }
}

fn bottom_of(rect: [f32; 4]) -> f32 {
    rect[1] + rect[3]
}

fn right_of(rect: [f32; 4]) -> f32 {
    rect[0] + rect[2]
}

#[test]
fn the_live_lens_setup_reads_on_the_timeline_above_the_composer_at_every_size() {
    const KEY: &str = "msg_candidate-lens";
    for viewport in ["1000x600", "1100x760", "1440x900"] {
        let scene = render_scene("atelier-intelligent-lens-timeline", viewport);
        assert_eq!(scene.view, "Timeline", "{viewport}");
        let dock = scene.rect("composer-dock");
        let visible = |label: &str, rect: [f32; 4], least: [f32; 2]| {
            assert!(
                rect[2] >= least[0] && rect[3] >= least[1],
                "{viewport}: {label} {rect:?} is smaller than {least:?}"
            );
            assert!(
                rect[0] >= 0. && right_of(rect) <= scene.viewport[0],
                "{viewport}: {label} {rect:?} leaves the window"
            );
            assert!(
                rect[1] >= 0. && bottom_of(rect) <= dock[1],
                "{viewport}: {label} {rect:?} is not above the composer {dock:?}"
            );
        };
        let (name, live) = scene.named(&format!("timeline-live-{KEY}="));
        for reading in ["2.8", "17.9 mm", "41.3 %", "26 cm"] {
            assert!(name.contains(reading), "{viewport}: {reading} in {name}");
        }
        visible("the live setup", live, [1., 1.]);
        let inspector = scene.rect(&format!("timeline-inspector-{KEY}"));
        visible("the live inspector", inspector, [1., 1.]);
        let (_, stage) = scene.named(&format!("scene-{KEY}"));
        visible("the live lens scene", stage, [120., 120.]);
        assert!(
            stage[1] >= inspector[1],
            "{viewport}: the scene {stage:?} starts above its inspector {inspector:?}"
        );
        let (aperture, _) = scene.named(&format!("value-{KEY}-stop="));
        assert_eq!(
            aperture,
            format!("value-{KEY}-stop=f-number 2.8"),
            "{viewport}: the aperture control reads its mapped f-number, not its raw stop index"
        );
        for control in ["less", "more"] {
            visible(
                &format!("the aperture {control} control"),
                scene.rect(&format!("{control}-{KEY}-stop")),
                [20., 20.],
            );
        }
        let (_, save) = scene.named(&format!("save-{KEY}"));
        visible("Save to Board", save, [40., 20.]);
    }
}

#[test]
fn the_compact_focus_shows_the_whole_lens_stage_above_the_composer() {
    let scene = render_scene("atelier-intelligent-lens", "1000x600");
    assert_eq!(scene.view, "Focus");
    let stage = scene.rect("scene-msg_candidate-lens");
    let controls = scene.rect("controls-msg_candidate-lens");
    let dock = scene.rect("composer-dock");
    let reading = scene.rect("transcript-scroll");
    assert!(
        stage[2] >= 300. && stage[3] >= 200.,
        "the stage {stage:?} is too small to read the model"
    );
    assert!(
        stage[1] >= reading[1] && bottom_of(stage) <= bottom_of(reading),
        "the stage {stage:?} is not inside the visible reading area {reading:?}"
    );
    assert!(
        bottom_of(stage) <= dock[1],
        "the stage {stage:?} reaches under the composer {dock:?}"
    );
    assert!(
        stage[0] >= 0. && right_of(stage) <= controls[0],
        "the stage {stage:?} is clipped or covered by the controls {controls:?}"
    );
}

#[test]
fn the_lens_journey_dials_saves_compares_and_restores_in_compact_windows() {
    let _serial = FIXTURE_SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    const SUCCESS: &str = "Lens opened at \u{192}/2.8, saved at \u{192}/8 with rays, set to the Portrait preset (\u{192}/1.8, rays off) and saved, compared on Board (19.8\u{d7}) and Timeline, then the \u{192}/8 original restored as a new entry with the draft intact.";
    const FRAMES: [&str; 7] = [
        "lens-focus-f2-8",
        "lens-focus-f8-rays",
        "lens-board-comparison",
        "lens-timeline",
        "lens-timeline-compare",
        "lens-inspecting-f8",
        "lens-restored",
    ];
    for viewport in ["1000x600", "1100x760"] {
        let output = std::env::temp_dir().join(format!(
            "ycoding-lens-journey-{}-{viewport}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&output);
        let result = std::process::Command::new(visual_scene())
            .args(["--offscreen", "--lens-journey", viewport])
            .arg(&output)
            .output()
            .expect("run the lens journey");
        let frames: Vec<_> = FRAMES
            .iter()
            .filter(|frame| !output.join(format!("{frame}.png")).is_file())
            .collect();
        let _ = std::fs::remove_dir_all(&output);
        assert!(
            result.status.success(),
            "{viewport}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            String::from_utf8_lossy(&result.stdout).contains(SUCCESS),
            "{viewport}: the journey did not report its dial, save, compare and restore"
        );
        assert!(frames.is_empty(), "{viewport}: missing frames {frames:?}");
    }
}
