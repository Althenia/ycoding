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
