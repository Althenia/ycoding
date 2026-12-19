#![cfg(target_os = "macos")]

use gpui::{Context, TestAppContext, Window, prelude::*};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};
use ycoding_desktop::{
    gpui_view,
    mesh_artifact::{State as MeshState, parse_stl},
    presentation::Presentation,
    ui::{self, Intent},
};

const BICYCLE: &str = include_str!("../../schema/tests/fixtures/ui-v2/bicycle.md");
const TUBE: &str = r#""shape":{"type":"tube","points":[[-0.5,0.35,0],[0.05,0.35,0],[0.45,0.85,0],[-0.1,0.9,0],[-0.5,0.35,0]],"radius":0.02}"#;
const WIDE: &[u8] =
    b"solid wide\nvertex -50 -50 0\nvertex 50 -50 0\nvertex 0 50 0\nendsolid wide\n";

#[derive(Default)]
struct Sheet {
    state: ui::State,
    session: Vec<ui::Message>,
    interaction: gpui_view::TranscriptUi,
    sent: Rc<RefCell<Vec<Intent>>>,
}

impl Render for Sheet {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui_view::intelligent::observe_runtime(&self.interaction, &self.state);
        let units = ycoding_desktop::atelier::units(&self.session, true);
        let sent = self.sent.clone();
        let submit: Rc<dyn Fn(Intent)> = Rc::new(move |intent| sent.borrow_mut().push(intent));
        gpui_view::intelligent::sync_meshes(&self.interaction, &self.state, &submit);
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
    let mut state = ui::State::default();
    state.chat.selected_session = Some("ses_one".into());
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
fn a_mesh_part_is_requested_once_and_drawn_through_the_host_when_its_geometry_arrives(
    cx: &mut TestAppContext,
) {
    let answer = BICYCLE.replacen(TUBE, r#""shape":{"type":"mesh","artifact":"frame"}"#, 1);
    assert_ne!(answer, BICYCLE);
    let session = vec![
        message("msg_q", true, "Show me the bicycle"),
        message("msg_a", false, &answer),
    ];
    let (sheet, cx) = cx.add_window_view(move |_, _| Sheet {
        state: state(session.clone()),
        session,
        ..Default::default()
    });
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(2400.)));
    cx.run_until_parked();
    let wanted = Intent::LoadMeshes {
        connection: 4,
        session: "ses_one".into(),
        artifacts: BTreeSet::from(["frame".to_string()]),
    };
    let requests = |sheet: &gpui::Entity<Sheet>, cx: &mut gpui::VisualTestContext| {
        sheet.read_with(cx, |sheet, _| {
            sheet
                .sent
                .borrow()
                .iter()
                .filter(|intent| **intent == wanted)
                .count()
        })
    };
    assert_eq!(requests(&sheet, cx), 1, "the answer asks for its mesh once");
    sheet.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(requests(&sheet, cx), 1, "a repaint does not ask again");

    click(cx, "part-msg_a-bike-frame");
    click(cx, "isolate-msg_a-bike");
    let scene = cx.debug_bounds("scene-msg_a-bike").expect("3D viewport");
    cx.simulate_click(scene.center(), Default::default());
    cx.run_until_parked();
    assert!(
        !shows(cx, "part-detail-msg_a-bike-frame"),
        "before the mesh arrives there is nothing to pick"
    );

    let parsed = parse_stl(WIDE).unwrap();
    sheet.update(cx, |sheet, cx| {
        sheet.state.meshes = [("frame".to_string(), MeshState::Ready(Arc::new(parsed)))].into();
        sheet.state.meshes_session = "ses_one".into();
        sheet.state.meshes_connection = 4;
        cx.notify();
    });
    cx.run_until_parked();
    let scene = cx.debug_bounds("scene-msg_a-bike").expect("3D viewport");
    cx.simulate_click(scene.center(), Default::default());
    cx.run_until_parked();
    assert!(
        shows(cx, "part-detail-msg_a-bike-frame"),
        "the rendered mesh is picked at the centre of the isolated view"
    );
    assert_eq!(requests(&sheet, cx), 1);

    sheet.update(cx, |sheet, cx| {
        sheet.state.connection.phase = ui::ConnectionPhase::Ready {
            revision: 5,
            version: "test".into(),
            pid: 1,
        };
        cx.notify();
    });
    cx.run_until_parked();
    let scene = cx.debug_bounds("scene-msg_a-bike");
    if let Some(scene) = scene {
        cx.simulate_click(scene.center(), Default::default());
        cx.run_until_parked();
    }
    assert!(
        !shows(cx, "part-detail-msg_a-bike-frame"),
        "after a reconnect the old connection's geometry is never drawn"
    );
    let again = Intent::LoadMeshes {
        connection: 5,
        session: "ses_one".into(),
        artifacts: BTreeSet::from(["frame".to_string()]),
    };
    let asked = sheet.read_with(cx, |sheet, _| {
        sheet
            .sent
            .borrow()
            .iter()
            .filter(|intent| **intent == again)
            .count()
    });
    assert_eq!(asked, 1, "the new connection asks for the mesh once");
}
