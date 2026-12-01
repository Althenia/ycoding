#![cfg(target_os = "macos")]

use gpui::{Context, TestAppContext, Window, div, prelude::*};
use std::{cell::RefCell, rc::Rc};
use ycoding_desktop::{
    gpui_view,
    ui::{self, Intent, Page},
    usage::{Control, View},
};

struct Usage {
    actions: Rc<RefCell<Vec<Intent>>>,
}

impl Render for Usage {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let actions = self.actions.clone();
        let state = ui::State {
            page: Page::Usage,
            ..Default::default()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(gpui_view::workspace_rows(
                &state,
                Rc::new(move |intent| actions.borrow_mut().push(intent)),
                window.viewport_size().width,
                None,
                None,
                ycoding_desktop::presentation::shell_palette("light", false),
            ))
    }
}

#[gpui::test]
fn usage_tabs_are_clickable_for_all_thirteen_views(cx: &mut TestAppContext) {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let observed = actions.clone();
    let (_, cx) = cx.add_window_view(move |_, _| Usage { actions: observed });
    for selector in [
        "usage-Overview",
        "usage-Usage",
        "usage-Models",
        "usage-Daily",
        "usage-Hourly",
        "usage-Monthly",
        "usage-Sessions",
        "usage-Projects",
        "usage-Stats",
        "usage-Agents",
        "usage-Prompts",
        "usage-Tasks",
        "usage-Incidents",
    ] {
        let bounds = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(bounds.center(), Default::default());
    }
    assert_eq!(
        *actions.borrow(),
        View::ALL.map(|view| Intent::Usage(Control::Select(view)))
    );
}

#[gpui::test]
fn retained_session_and_project_rows_open_and_close_details_without_a_request(
    cx: &mut TestAppContext,
) {
    struct RetainedUsage {
        state: ui::State,
        actions: Rc<RefCell<Vec<Intent>>>,
    }

    impl Render for RetainedUsage {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let actions = self.actions.clone();
            div().size_full().child(gpui_view::workspace_rows(
                &self.state,
                Rc::new(move |intent| actions.borrow_mut().push(intent)),
                window.viewport_size().width,
                None,
                None,
                ycoding_desktop::presentation::shell_palette("light", false),
            ))
        }
    }

    for (view, key, label) in [
        (View::Sessions, "ses_deleted", "Session ses_deleted"),
        (View::Projects, "prj_example", "Measured project"),
    ] {
        let actions = Rc::new(RefCell::new(Vec::new()));
        let observe = actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = ui::State {
                page: Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = view;
            state.connection.phase = ui::ConnectionPhase::Ready {
                revision: 1,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = ui::Read::Ready(ui::AtRevision {
                revision: 1,
                value: ycoding_desktop::usage::Report {
                    rows: vec![ycoding_desktop::usage::Row {
                        label: label.into(),
                        detail: Some(ycoding_desktop::usage::RowDetail {
                            key: key.into(),
                            lines: vec!["Cost $10.00 partial".into()],
                        }),
                        lines: vec![],
                        incident: None,
                        quota: None,
                        accounting: None,
                    }],
                    ..Default::default()
                },
            });
            RetainedUsage {
                state,
                actions: observe,
            }
        });
        assert!(cx.debug_bounds("usage-close-retained-details").is_none());
        let row = cx.debug_bounds("usage-retained-details-0").unwrap();
        cx.simulate_click(row.center(), Default::default());
        let close = cx.debug_bounds("usage-close-retained-details").unwrap();
        cx.simulate_click(close.center(), Default::default());
        assert!(cx.debug_bounds("usage-close-retained-details").is_none());
        assert!(actions.borrow().is_empty());
    }
}
