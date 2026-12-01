use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Div, Role, SharedString, Stateful, Window, WindowAppearance, div, prelude::*,
    px, rgb,
};

use crate::{
    gpui_input::{Input, InputCommand, InputEvent},
    ui::{Intent, Read, State},
    usage::{ActivityDay, Control, FILTER_LABELS, View},
    view::safe_text,
};

use super::action_button;

fn button(
    id: &str,
    label: &str,
    active: Option<bool>,
    action: Control,
    submit: &Rc<dyn Fn(Intent)>,
) -> Stateful<Div> {
    let submit = submit.clone();
    let id = format!("usage-{id}");
    let selector = id.clone();
    action_button(
        id,
        label.to_owned(),
        label.to_owned(),
        active,
        Rc::new(move || submit(Intent::Usage(action.clone()))),
    )
    .debug_selector(move || selector)
}

#[derive(IntoElement)]
pub(super) struct Page {
    pub(super) state: State,
    pub(super) submit: Rc<dyn Fn(Intent)>,
}

impl RenderOnce for Page {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        render(&self.state, self.submit, window, cx)
    }
}

fn editor(
    label: &'static str,
    initial: &str,
    control: fn(String) -> Control,
    submit: &Rc<dyn Fn(Intent)>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let submit = submit.clone();
    let text = Rc::new(RefCell::new(initial.to_owned()));
    let input = window.use_keyed_state(
        SharedString::from(format!("usage-input-{label}")),
        cx,
        move |window, cx| {
            let value = text.clone();
            let input = Input::attach(
                window,
                cx,
                label,
                false,
                Rc::new(move |event| match event {
                    InputEvent::Changed(text) => {
                        *value.borrow_mut() = text;
                        true
                    }
                    InputEvent::Command {
                        command: InputCommand::Enter,
                        ..
                    } => {
                        submit(Intent::Usage(control(value.borrow().clone())));
                        true
                    }
                    _ => false,
                }),
            );
            if let Ok(input) = &input {
                let initial = text.borrow().clone();
                input.set_text(&initial);
            }
            input
        },
    );
    let input = match input.read(cx) {
        Ok(input) => div()
            .w_full()
            .h(px(29.))
            .child(input.view())
            .into_any_element(),
        Err(error) => div()
            .id(format!("usage-input-error-{label}"))
            .role(Role::Alert)
            .child(safe_text(error))
            .into_any_element(),
    };
    div()
        .flex()
        .flex_col()
        .w(px(148.))
        .child(label)
        .child(input)
        .into_any_element()
}

fn activity_grid(days: &[ActivityDay], window: &Window) -> impl IntoElement {
    let colors = match window.appearance() {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => {
            [0x303b2e, 0x226f49, 0x55a67a, 0x9ac8ac, 0x23d08c]
        }
        _ => [0xded4c1, 0xd6e7dc, 0x85bd9c, 0x088955, 0x045e39],
    };
    div()
        .id("usage-activity")
        .role(Role::Group)
        .aria_label("Activity graph")
        .flex()
        .flex_col()
        .gap_1()
        .child("Activity graph · last 52 weeks")
        .child(div().flex().gap_1().children(days.chunks(7).map(|week| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .children(week.iter().map(|day| {
                    div()
                        .id(day.date.clone())
                        .size(px(6.))
                        .role(Role::Group)
                        .aria_label(format!("{} UTC, {} tokens", day.date, day.tokens))
                        .bg(rgb(colors[day.level as usize]))
                }))
        })))
        .child("Less to more · shade represents tokens per UTC day")
}

fn render(
    state: &State,
    submit: Rc<dyn Fn(Intent)>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let query = &state.usage_query;
    let selected = View::ALL
        .iter()
        .position(|view| *view == query.view)
        .unwrap_or(0);
    let keyboard = submit.clone();
    let navigation = div()
        .id("usage-navigation")
        .role(Role::Group)
        .aria_label("Usage views")
        .flex()
        .flex_wrap()
        .gap_1()
        .children(View::ALL.map(|view| {
            button(
                view.label(),
                view.label(),
                Some(query.view == view),
                Control::Select(view),
                &submit,
            )
        }))
        .on_key_down(move |event, _, cx| {
            let target = match event.keystroke.key.as_str() {
                "left" => (selected + View::ALL.len() - 1) % View::ALL.len(),
                "right" => (selected + 1) % View::ALL.len(),
                _ => return,
            };
            keyboard(Intent::Usage(Control::Select(View::ALL[target])));
            cx.stop_propagation();
        });

    let report = match &state.usage {
        Read::Ready(report) if state.connection.revision() == Some(report.revision) => {
            Some(&report.value)
        }
        _ => None,
    };
    let controls = div()
        .flex()
        .flex_wrap()
        .gap_1()
        .child(button(
            "refresh",
            "Refresh",
            None,
            Control::Refresh,
            &submit,
        ))
        .when(query.controls(), |controls| {
            let range = match (query.custom, query.days) {
                (Some(_), _) => "Custom UTC range",
                (None, Some(7)) => "Last 7 days",
                (None, Some(30)) => "Last 30 days",
                _ => "All retained history",
            };
            controls.child(button("range", range, None, Control::CycleRange, &submit))
        })
        .when(query.report_controls(), |controls| {
            let group = format!("Group by {}", query.group_key().unwrap_or("model"));
            controls.child(button("group", &group, None, Control::CycleGroup, &submit))
        })
        .when(query.sort_controls(), |controls| {
            let order = format!("Sort by {}", query.sort_key());
            controls
                .child(button("sort", &order, None, Control::CycleSort, &submit))
                .child(button(
                    "order",
                    "Reverse sort",
                    None,
                    Control::ToggleOrder,
                    &submit,
                ))
        })
        .when(query.view == View::Incidents, |controls| {
            let label = if query.group_incidents_by_agent {
                "Group by model and agent"
            } else {
                "Group by model"
            };
            controls.child(button(
                "group",
                label,
                None,
                Control::ToggleIncidentGroup,
                &submit,
            ))
        })
        .when(query.offset > 0, |controls| {
            controls.child(button(
                "previous",
                "Previous page",
                None,
                Control::Previous,
                &submit,
            ))
        })
        .when(
            report.is_some_and(|report| report.next.is_some()),
            |controls| controls.child(button("next", "Next page", None, Control::Next, &submit)),
        );
    let mut filters = div().flex().flex_wrap().gap_2();
    if query.scope_filters() {
        let set_filter: [fn(String) -> Control; 4] = [
            |text| Control::Filter(0, text),
            |text| Control::Filter(1, text),
            |text| Control::Filter(2, text),
            |text| Control::Filter(3, text),
        ];
        for (index, label) in FILTER_LABELS.into_iter().enumerate() {
            let initial = query.filters[index].as_deref().unwrap_or("");
            filters = filters.child(editor(
                label,
                initial,
                set_filter[index],
                &submit,
                window,
                cx,
            ));
        }
    }
    if query.controls() {
        filters = filters.child(editor(
            "UTC From..To",
            "",
            Control::CustomRange,
            &submit,
            window,
            cx,
        ));
    }
    let scroll_id = format!("usage-report-{}-{}", query.view.label(), query.offset);
    let mut body = div()
        .id(scroll_id)
        .role(Role::Group)
        .aria_label(format!("{} report", query.view.label()))
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .gap_2();
    if let Some(report) = report {
        if !report.activity.is_empty() {
            body = body.child(activity_grid(&report.activity, window));
        }
        if let Some(status) = &report.status {
            body = body.child(
                div()
                    .id("usage-status")
                    .role(Role::Status)
                    .child(safe_text(status)),
            );
        }
        if !report.incident_details.is_empty() {
            body = body.child(
                div()
                    .id("usage-incident-details")
                    .role(Role::Group)
                    .aria_label("Incident details")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(report.incident_details.iter().map(|row| {
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(safe_text(&row.label)),
                            )
                            .children(row.lines.iter().map(|line| div().child(safe_text(line))))
                    })),
            );
        }
        if state.usage_clear_pending {
            body = body.child(
                div()
                    .id("usage-clearing-guidance")
                    .role(Role::Status)
                    .child("Clearing guidance…"),
            );
        } else if let Some(target) = &report.guidance_clear {
            if state.usage_clear_confirm.as_ref() == Some(target) {
                body = body
                    .child(
                        div()
                            .id("usage-clear-confirmation")
                            .role(Role::Alert)
                            .child(format!(
                                "Clear model guidance for {}?",
                                safe_text(&target.label())
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(button(
                                "confirm-clear",
                                "Confirm clear",
                                None,
                                Control::ConfirmClear(target.clone()),
                                &submit,
                            ))
                            .child(button(
                                "cancel-clear",
                                "Cancel",
                                None,
                                Control::CancelClear,
                                &submit,
                            )),
                    );
            } else {
                body = body.child(button(
                    "clear",
                    "Clear model guidance",
                    None,
                    Control::AskClear(target.clone()),
                    &submit,
                ));
            }
        }
        body = body.children(report.rows.iter().enumerate().map(|(index, row)| {
            let heading = if let Some(target) = &row.incident {
                let selected = query
                    .incident
                    .as_ref()
                    .map_or(index == 0, |selected| selected == target);
                button(
                    &format!("incident-{index}"),
                    &safe_text(&row.label),
                    Some(selected),
                    Control::SelectIncident(target.clone()),
                    &submit,
                )
                .into_any_element()
            } else {
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(safe_text(&row.label))
                    .into_any_element()
            };
            div()
                .id(format!("usage-row-{index}"))
                .role(Role::Group)
                .aria_label(safe_text(&row.label))
                .flex()
                .flex_col()
                .gap_1()
                .py_1()
                .child(heading)
                .when(!row.lines.is_empty(), |element| {
                    element.child(safe_text(&row.lines.join(" · ")))
                })
        }));
    } else {
        let label = match &state.usage {
            Read::Loading => "Loading usage…".into(),
            Read::Failed(error) => safe_text(error),
            _ => "Usage unavailable.".into(),
        };
        body = body.child(div().id("usage-status").role(Role::Status).child(label));
    }

    div()
        .id("usage-page")
        .role(Role::Group)
        .aria_label("Usage")
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap_2()
        .child(navigation)
        .child(controls)
        .child(filters)
        .when_some(state.usage_error.as_deref(), |panel, error| {
            panel.child(
                div()
                    .id("usage-filter-error")
                    .role(Role::Alert)
                    .child(safe_text(error)),
            )
        })
        .child(body)
        .into_any_element()
}
