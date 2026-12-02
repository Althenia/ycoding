use std::{cell::RefCell, rc::Rc};

use gpui::{
    AnyElement, App, Div, Role, SharedString, Stateful, Window, WindowAppearance, div, prelude::*,
    px, rgb,
};

use crate::{
    gpui_input::{Input, InputCommand, InputEvent},
    ui::{Intent, Read, State},
    usage::{
        ActivityDay, Control, FILTER_LABELS, IncidentDetail, QuotaSeverity, QuotaWindow, View,
        incident_bounds, utc_iso_timestamp,
    },
    view::safe_text,
};

use super::{action_button, action_button_with_context};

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
    pub(super) palette: crate::presentation::ShellPalette,
    pub(super) width: gpui::Pixels,
}

impl RenderOnce for Page {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        render(
            &self.state,
            self.submit,
            self.palette,
            self.width,
            window,
            cx,
        )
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
    field(
        format!("usage-input-{label}"),
        label,
        Rc::new(RefCell::new(initial.to_owned())),
        Some(Rc::new(move |value| submit(Intent::Usage(control(value))))),
        window,
        cx,
    )
}

fn field(
    id: String,
    label: &'static str,
    text: Rc<RefCell<String>>,
    enter: Option<Rc<dyn Fn(String)>>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let input = window.use_keyed_state(SharedString::from(id), cx, move |window, cx| {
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
                    if let Some(enter) = &enter {
                        enter(value.borrow().clone());
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            }),
        );
        if let Ok(input) = &input {
            let initial = text.borrow().clone();
            input.set_text(&initial);
        }
        input
    });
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

fn incident_report_fields(
    state: &State,
    submit: &Rc<dyn Fn(Intent)>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let query = &state.usage_query;
    let key = format!(
        "usage-incident-{}-{:?}",
        state.connection.generation,
        state.connection.revision()
    );
    let initial = [query.incident_bounds.0, query.incident_bounds.1]
        .map(|value| value.map(utc_iso_timestamp).unwrap_or_default());
    let fields = window.use_keyed_state(SharedString::from(key.clone()), cx, |_, _| {
        initial.map(|value| Rc::new(RefCell::new(value)))
    });
    let fields = fields.read(cx).clone();
    let inputs = fields.clone();
    let submit = submit.clone();
    let current = query.incident_bounds;
    let on_first_page = query.offset == 0;
    let has_selection = query.incident.is_some();
    let read = Rc::new(move || {
        let [from, through] = inputs.each_ref().map(|value| value.borrow().clone());
        let control = if on_first_page
            && !has_selection
            && incident_bounds(&from, &through).is_ok_and(|bounds| bounds == current)
        {
            Control::Refresh
        } else {
            Control::ReadIncidentReport(from, through)
        };
        submit(Intent::Usage(control));
    });

    let mut panel = div().flex().flex_wrap().items_end().gap_2();
    for (index, (label, value)) in ["From (UTC timestamp)", "Through (UTC timestamp)"]
        .into_iter()
        .zip(fields)
        .enumerate()
    {
        panel = panel.child(field(
            format!("{key}-{index}"),
            label,
            value,
            None,
            window,
            cx,
        ));
    }
    panel.child(action_button(
        "usage-read-incident-report".into(),
        "Read incident report".into(),
        "Read incident report".into(),
        None,
        read,
    ))
}

type IncidentFields = [Rc<RefCell<String>>; 3];

fn incident_detail_fields(
    state: &State,
    submit: &Rc<dyn Fn(Intent)>,
    window: &mut Window,
    cx: &mut App,
) -> (Div, IncidentFields) {
    let key = format!(
        "usage-incident-detail-{}-{:?}",
        state.connection.generation,
        state.connection.revision()
    );
    let fields = window.use_keyed_state(SharedString::from(key.clone()), cx, |_, _| {
        std::array::from_fn(|_| Rc::new(RefCell::new(String::new())))
    });
    let fields: IncidentFields = fields.read(cx).clone();
    let mut panel = div().flex().flex_wrap().items_end().gap_2();
    for (index, label) in ["Provider ID", "Model ID", "Agent filter"]
        .into_iter()
        .enumerate()
    {
        panel = panel.child(field(
            format!("{key}-{index}"),
            label,
            fields[index].clone(),
            None,
            window,
            cx,
        ));
    }
    for (detail, title, id) in [
        (
            IncidentDetail::Recent,
            "Read recent incidents",
            "usage-read-recent-incidents",
        ),
        (
            IncidentDetail::Guidance,
            "Read incident guidance",
            "usage-read-incident-guidance",
        ),
    ] {
        let values = fields.clone();
        let submit = submit.clone();
        let current = state.usage_query.incident.clone();
        let current_detail = state.usage_query.incident_detail;
        panel = panel.child(action_button(
            id.into(),
            title.into(),
            title.into(),
            None,
            Rc::new(move || {
                let input = values.each_ref().map(|value| value.borrow().clone());
                let control = if current_detail == Some(detail)
                    && detail
                        .target(&input)
                        .is_ok_and(|target| current.as_ref() == Some(&target))
                {
                    Control::Refresh
                } else {
                    Control::ReadIncidentDetail(detail, input)
                };
                submit(Intent::Usage(control));
            }),
        ));
    }
    (panel, fields)
}

fn clear_incident_button(
    id: &str,
    label: &str,
    control: Control,
    typed_fields: Option<&IncidentFields>,
    submit: &Rc<dyn Fn(Intent)>,
) -> Stateful<Div> {
    let typed_fields = typed_fields.cloned();
    let submit = submit.clone();
    action_button(
        format!("usage-{id}"),
        label.into(),
        label.into(),
        None,
        Rc::new(move || {
            let target = match &control {
                Control::AskClear(target) | Control::ConfirmClear(target) => target,
                _ => return,
            };
            if let Some(fields) = &typed_fields {
                let input = fields.each_ref().map(|value| value.borrow().clone());
                if IncidentDetail::Guidance.target(&input).as_ref() != Ok(target) {
                    submit(Intent::Usage(Control::CancelClear));
                    return;
                }
            }
            submit(Intent::Usage(control.clone()));
        }),
    )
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

fn quota_windows(
    provider: &str,
    account: Option<&str>,
    windows: &[QuotaWindow],
    colors: crate::presentation::ShellPalette,
) -> Div {
    let provider = safe_text(provider);
    let identity = account.map_or_else(
        || provider.clone(),
        |account| format!("{provider} ({})", safe_text(account)),
    );
    let mut body = div().flex().flex_col().gap_2();
    for (index, window) in windows.iter().enumerate() {
        let group = window
            .group
            .as_deref()
            .filter(|group| index == 0 || windows[index - 1].group.as_deref() != Some(group));
        body = body
            .when_some(group, |body, group| body.child(safe_text(group)))
            .child(
                div()
                    .id(format!("usage-quota-window-{index}"))
                    .role(Role::Group)
                    .aria_label(safe_text(&window.label))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(safe_text(&window.label))
                    .when_some(window.saturation(), |row, label| row.child(label))
                    .when_some(window.percent, |row, percent| {
                        let fill = match QuotaSeverity::for_percent(percent) {
                            QuotaSeverity::Normal => colors.green_graphic,
                            QuotaSeverity::Warning => colors.amber_graphic,
                            QuotaSeverity::Danger => colors.coral_graphic,
                        };
                        row.child(
                            div()
                                .debug_selector(|| format!("usage-quota-track-{index}"))
                                .id(format!("usage-quota-track-{index}"))
                                .role(Role::ProgressIndicator)
                                .aria_label(format!("{identity} {} used", safe_text(&window.label)))
                                .aria_min_numeric_value(0.)
                                .aria_max_numeric_value(100.)
                                .aria_numeric_value(percent)
                                .w_full()
                                .h(px(6.))
                                .rounded_sm()
                                .overflow_hidden()
                                .bg(rgb(colors.hover))
                                .child(
                                    div()
                                        .debug_selector(|| format!("usage-quota-fill-{index}"))
                                        .h_full()
                                        .w(gpui::relative(percent as f32 / 100.))
                                        .bg(rgb(fill)),
                                ),
                        )
                    })
                    .when(window.percent.is_none(), |row| {
                        row.child(
                            div()
                                .debug_selector(|| format!("usage-quota-empty-track-{index}"))
                                .w_full()
                                .h(px(6.))
                                .rounded_full()
                                .bg(rgb(colors.subtle))
                                .opacity(0.5),
                        )
                    })
                    .when(!window.details.is_empty(), |row| {
                        row.child(safe_text(&window.details.join(" · ")))
                    }),
            );
    }
    body
}

fn quota_cards(
    rows: &[crate::usage::Row],
    width: gpui::Pixels,
    colors: crate::presentation::ShellPalette,
) -> Option<Div> {
    let cards: Vec<_> = rows
        .iter()
        .filter_map(|row| row.quota.as_ref().map(|quota| (row, quota)))
        .collect();
    if cards.is_empty() {
        return None;
    }
    let columns =
        (((f32::from(width) + 12.) / (384. + 12.)).floor() as usize).clamp(1, cards.len());
    let grid = div()
        .grid()
        .grid_cols(columns as u16)
        .gap(px(12.))
        .children(cards.into_iter().enumerate().map(|(index, (row, quota))| {
            let account = quota.account.as_deref();
            let accessible_label = account.map_or_else(
                || safe_text(&row.label),
                |account| format!("{} · {}", safe_text(&row.label), safe_text(account)),
            );
            div()
                .id(format!("usage-quota-card-{index}"))
                .debug_selector(|| format!("usage-quota-card-{index}"))
                .role(Role::Group)
                .aria_label(accessible_label)
                .min_w_0()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .border_1()
                .border_color(rgb(colors.subtle))
                .rounded_md()
                .bg(rgb(colors.raised))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(safe_text(&row.label)),
                )
                .when_some(account, |card, account| {
                    card.child(
                        div()
                            .text_color(rgb(colors.secondary_ink))
                            .child(safe_text(account)),
                    )
                })
                .when_some(quota.status.as_deref(), |card, status| {
                    let graphic = match status {
                        "available" => Some(colors.green_graphic),
                        "stale" => Some(colors.amber_graphic),
                        "unauthorized" | "error" => Some(colors.coral_graphic),
                        _ => None,
                    };
                    card.child(
                        div()
                            .id("usage-quota-status")
                            .role(Role::Status)
                            .flex()
                            .items_center()
                            .gap_1()
                            .when_some(graphic, |label, graphic| {
                                label.child(div().size(px(6.)).rounded_full().bg(rgb(graphic)))
                            })
                            .child(format!("Status · {}", safe_text(status))),
                    )
                })
                .when(!quota.windows.is_empty(), |card| {
                    card.child(quota_windows(&row.label, account, &quota.windows, colors))
                })
                .when(!row.lines.is_empty(), |card| {
                    card.child(safe_text(&row.lines.join(" · ")))
                })
        }));
    Some(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child("Provider quota windows")
            .child(grid),
    )
}

fn render(
    state: &State,
    submit: Rc<dyn Fn(Intent)>,
    colors: crate::presentation::ShellPalette,
    width: gpui::Pixels,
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
    let selected_detail = window.use_keyed_state(
        SharedString::from(format!(
            "usage-retained-detail-{:?}-{query:?}",
            state.connection.revision()
        )),
        cx,
        |_, _| None::<String>,
    );
    let current_detail = selected_detail.read(cx).clone();
    let current_detail = current_detail.as_deref();
    let shown_detail = report.and_then(|report| {
        report.rows.iter().find_map(|row| {
            row.detail
                .as_ref()
                .filter(|detail| current_detail == Some(detail.key.as_str()))
                .map(|detail| (&row.label, detail))
        })
    });
    let details_open = shown_detail.is_some();
    let scroll = window
        .use_keyed_state(
            SharedString::from(format!(
                "usage-report-scroll-{:?}-{query:?}",
                state.connection.revision()
            )),
            cx,
            |_, _| gpui::ScrollHandle::new(),
        )
        .read(cx)
        .clone();
    let row_offsets = report.map_or(0, |report| {
        usize::from(report.status.is_some())
            + usize::from(report.recorded_consumption.is_some())
            + usize::from(report.rows.iter().any(|row| row.quota.is_some()))
    }) + usize::from(shown_detail.is_some());
    let row_focus = Rc::new(
        report
            .into_iter()
            .flat_map(|report| {
                report
                    .rows
                    .iter()
                    .filter(|row| row.quota.is_none())
                    .enumerate()
            })
            .filter_map(|(index, row)| {
                let key = &row.detail.as_ref()?.key;
                let focus = window
                    .use_keyed_state(
                        SharedString::from(format!(
                            "usage-retained-row-{:?}-{query:?}-{key}",
                            state.connection.revision()
                        )),
                        cx,
                        |_, cx| cx.focus_handle(),
                    )
                    .read(cx)
                    .clone();
                Some((index, focus))
            })
            .collect::<Vec<_>>(),
    );
    let controls = div()
        .flex()
        .flex_wrap()
        .gap_1()
        .child(button(
            "refresh",
            if query.view == View::Incidents {
                "Refresh incidents"
            } else {
                "Refresh"
            },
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
        .when(
            query.offset > 0 && query.incident_detail.is_none(),
            |controls| {
                controls.child(button(
                    "previous",
                    "Previous page",
                    None,
                    Control::Previous,
                    &submit,
                ))
            },
        )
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
    let mut incident_fields = None;
    if query.view == View::Incidents {
        let report_fields = incident_report_fields(state, &submit, window, cx);
        let (detail_fields, fields) = incident_detail_fields(state, &submit, window, cx);
        incident_fields = Some(fields);
        filters = filters.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(report_fields)
                .child(detail_fields),
        );
    } else if query.controls() {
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
        .track_scroll(&scroll)
        .gap_2();
    if let Some(report) = report {
        if matches!(query.view, View::Prompts | View::Tasks) {
            body = body.child(
                div()
                    .text_color(rgb(colors.secondary_ink))
                    .child("Based on retained request records."),
            );
        }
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
        if let Some((label, detail)) = shown_detail {
            let selection = selected_detail.clone();
            body = body.child(
                div()
                    .id("usage-retained-details")
                    .role(Role::Group)
                    .aria_label("Usage details")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Usage details"),
                    )
                    .child(safe_text(label))
                    .children(detail.lines.iter().map(|line| div().child(safe_text(line))))
                    .child(action_button_with_context(
                        "usage-close-retained-details".into(),
                        "Close Usage details",
                        "Close Usage details".into(),
                        None,
                        Rc::new(move |cx| {
                            selection.update(cx, |selection, cx| {
                                *selection = None;
                                cx.notify();
                            })
                        }),
                    )),
            );
        }
        if let Some(detail) = &report.accounting {
            body = body.child(
                div()
                    .id("usage-accounting-details")
                    .role(Role::Group)
                    .aria_label(safe_text(&detail.label))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(safe_text(&detail.label)),
                    )
                    .children(detail.lines.iter().map(|line| div().child(safe_text(line))))
                    .child(button(
                        "close-accounting",
                        "Close cost details",
                        None,
                        Control::CloseAccounting,
                        &submit,
                    )),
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
        } else if let Some(clear) = &report.guidance_clear {
            let target = &clear.target;
            let typed = (query.incident_detail == Some(IncidentDetail::Guidance))
                .then_some(incident_fields.as_ref())
                .flatten();
            if state.usage_clear_confirm.as_ref() == Some(clear) {
                body = body
                    .child(
                        div()
                            .id("usage-clear-confirmation")
                            .role(Role::Alert)
                            .child(format!(
                                "Clear model guidance for {} at {}?",
                                safe_text(&target.label()),
                                safe_text(&clear.location_label()),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(clear_incident_button(
                                "confirm-clear",
                                "Confirm clear",
                                Control::ConfirmClear(target.clone()),
                                typed,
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
                body = body.child(clear_incident_button(
                    "clear",
                    "Clear model guidance",
                    Control::AskClear(target.clone()),
                    typed,
                    &submit,
                ));
            }
        }
        if let Some(cards) = quota_cards(&report.rows, width, colors) {
            body = body.child(cards);
        }
        if let Some(section) = &report.recorded_consumption {
            body = body.child(
                div()
                    .id("usage-recorded-consumption")
                    .role(Role::Group)
                    .aria_label(safe_text(&section.label))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(safe_text(&section.label)),
                    )
                    .children(
                        section
                            .lines
                            .iter()
                            .map(|line| div().child(safe_text(line))),
                    ),
            );
        }
        body = body.children(
            report
                .rows
                .iter()
                .filter(|row| row.quota.is_none())
                .enumerate()
                .map(|(index, row)| {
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
                    } else if let Some(target) = &row.accounting {
                        button(
                            &format!("accounting-{index}"),
                            &format!("View costs · {}", safe_text(&row.label)),
                            Some(query.accounting.as_ref() == Some(target)),
                            Control::ReadAccounting(target.clone()),
                            &submit,
                        )
                        .into_any_element()
                    } else if let Some(detail) = &row.detail {
                        let key = detail.key.clone();
                        let selection = selected_detail.clone();
                        let row_focus = row_focus.clone();
                        let scroll = scroll.clone();
                        let position = row_focus
                            .iter()
                            .position(|(row, _)| *row == index)
                            .expect("retained rows have a focus handle");
                        let focus = row_focus[position].1.clone();
                        action_button_with_context(
                            format!("usage-retained-details-{index}"),
                            safe_text(&row.label),
                            format!("Usage details · {}", safe_text(&row.label)),
                            Some(current_detail == Some(detail.key.as_str())),
                            Rc::new(move |cx| {
                                selection.update(cx, |selection, cx| {
                                    *selection = Some(key.clone());
                                    cx.notify();
                                })
                            }),
                        )
                        .track_focus(&focus)
                        .on_key_down(move |event, window, cx| {
                            if details_open || event.keystroke.modifiers.modified() {
                                return;
                            }
                            let page =
                                scroll
                                    .bounds_for_item(row_offsets + index)
                                    .map_or(1, |item| {
                                        (f32::from(scroll.bounds().size.height)
                                            / f32::from(item.size.height).max(1.))
                                            as usize
                                    });
                            if let Some(target) = crate::usage::retained_row_target(
                                position,
                                row_focus.len(),
                                page,
                                &event.keystroke.key,
                            ) {
                                let (index, focus) = &row_focus[target];
                                window.focus(focus, cx);
                                scroll.scroll_to_item(row_offsets + *index);
                                window.refresh();
                                cx.stop_propagation();
                            }
                        })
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
                }),
        );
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
        .when(details_open, |page| {
            page.on_key_down(move |event, _, cx| {
                if event.keystroke.key == "escape" {
                    selected_detail.update(cx, |selection, cx| {
                        *selection = None;
                        cx.notify();
                    });
                    cx.stop_propagation();
                }
            })
        })
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn quota_cards_stack_on_narrow_tracks_and_share_columns_on_wide_tracks(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Cards;
        impl Render for Cards {
            fn render(
                &mut self,
                window: &mut Window,
                _: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let width = window.viewport_size().width;
                let rows = ["First", "Second"].map(|provider| crate::usage::Row {
                    label: provider.into(),
                    lines: vec![],
                    incident: None,
                    accounting: None,
                    detail: None,
                    quota: Some(crate::usage::QuotaProvider {
                        account: Some("Team".into()),
                        status: Some("available".into()),
                        windows: vec![],
                    }),
                });
                div().w(width).child(
                    quota_cards(
                        &rows,
                        width,
                        crate::presentation::shell_palette("light", false),
                    )
                    .unwrap(),
                )
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Cards);
        cx.simulate_resize(gpui::size(px(600.), px(600.)));
        let first = cx.debug_bounds("usage-quota-card-0").unwrap();
        let second = cx.debug_bounds("usage-quota-card-1").unwrap();
        assert_eq!(first.left(), second.left());
        assert!(second.top() >= first.bottom());

        cx.simulate_resize(gpui::size(px(900.), px(600.)));
        let first = cx.debug_bounds("usage-quota-card-0").unwrap();
        let second = cx.debug_bounds("usage-quota-card-1").unwrap();
        assert_eq!(first.top(), second.top());
        assert_eq!(first.size.width, second.size.width);
        assert!(second.left() >= first.right());
    }

    #[gpui::test]
    fn quota_track_uses_reported_fraction_and_omits_unreported_fill(cx: &mut gpui::TestAppContext) {
        struct Quotas;
        impl Render for Quotas {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let windows = [
                    QuotaWindow {
                        label: "Week".into(),
                        group: None,
                        details: vec![],
                        percent: Some(60.),
                    },
                    QuotaWindow {
                        label: "Month".into(),
                        group: None,
                        details: vec!["Unlimited".into()],
                        percent: None,
                    },
                ];
                div().w(px(200.)).child(quota_windows(
                    "Provider",
                    Some("Team"),
                    &windows,
                    crate::presentation::shell_palette("light", false),
                ))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Quotas);
        let track = cx.debug_bounds("usage-quota-track-0").unwrap();
        let fill = cx.debug_bounds("usage-quota-fill-0").unwrap();
        assert_eq!(track.size.width, px(200.));
        assert!((f32::from(fill.size.width) - 120.).abs() < 1.);
        let empty = cx.debug_bounds("usage-quota-empty-track-1").unwrap();
        assert_eq!(empty.size, track.size);
        assert!(cx.debug_bounds("usage-quota-fill-1").is_none());
    }
}
