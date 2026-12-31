use std::{cell::RefCell, rc::Rc};

mod features;

#[cfg(feature = "visual-fixture")]
use crate::gpui_host::visual_fixture::UsageControls;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Div, ElementId, Role, SharedString, Stateful,
    Window, div, prelude::*, px, rgb,
};

use crate::{
    gpui_input::{Input, InputCommand, InputEvent},
    gpui_view::SceneProbe,
    ui::{Intent, Read, State},
    usage::{
        ActivityDay, Control, FILTER_LABELS, Freshness, IncidentDetail, Ledger, LedgerMetric,
        LedgerRange, QuotaSeverity, QuotaWindow, ReportBar, ReportMetric, ReportSummary, Spend,
        View, bar_value, bar_value_label, build_ledger_bars, compact_tokens, incident_bounds,
        nice_report_axis, utc_iso_timestamp,
    },
    view::safe_text,
};

use super::{
    action_button, action_button_with_context,
    desk::{self, MONO, Tone},
};

fn rail_label(view: View) -> &'static str {
    match view {
        View::Usage => view.title(),
        _ => view.label(),
    }
}

fn read_failure_label(error: &str) -> String {
    let cause = safe_text(error);
    let cause = cause.trim_end_matches('.');
    if cause.is_empty() {
        "Could not read Usage. Use Refresh to retry.".into()
    } else {
        format!("Could not read Usage: {cause}. Use Refresh to retry.")
    }
}

fn view_button(
    id: &str,
    label: &str,
    active: Option<bool>,
    action: Control,
    submit: &Rc<dyn Fn(Intent)>,
    colors: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let submit = submit.clone();
    let id = format!("usage-{id}");
    let selector = id.clone();
    let selected = active == Some(true);
    action_button(
        id,
        label.to_owned(),
        label.to_owned(),
        active,
        Rc::new(move || submit(Intent::Usage(action.clone()))),
    )
    .debug_selector(move || selector)
    .flex()
    .items_center()
    .h(px(30.))
    .px_0()
    .py_0()
    .rounded_none()
    .border_b_2()
    .border_color(if selected {
        rgb(colors.accent_graphic).into()
    } else {
        gpui::transparent_black()
    })
    .text_size(px(13.))
    .font_weight(if selected {
        gpui::FontWeight::BOLD
    } else {
        gpui::FontWeight::NORMAL
    })
    .text_color(rgb(if selected {
        colors.current_ink
    } else {
        colors.secondary_ink
    }))
    .hover(move |style| style.text_color(rgb(colors.ink)))
}

pub(crate) struct HostRail;

impl gpui::Global for HostRail {}

#[derive(IntoElement)]
pub(super) struct Page {
    pub(super) state: State,
    pub(super) submit: Rc<dyn Fn(Intent)>,
    pub(super) palette: crate::presentation::ShellPalette,
    pub(super) animate: bool,
}

impl RenderOnce for Page {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let width = (f32::from(window.viewport_size().width) - 80.).max(320.);
        render(
            &self.state,
            self.submit,
            self.palette,
            px(width),
            self.animate,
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
        148.,
        Rc::new(RefCell::new(initial.to_owned())),
        Some(Rc::new(move |value| submit(Intent::Usage(control(value))))),
        window,
        cx,
    )
}

pub(super) fn field(
    id: String,
    label: &'static str,
    width: f32,
    text: Rc<RefCell<String>>,
    enter: Option<Rc<dyn Fn(String)>>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    hinted_field(id, label, (label, ""), width, text, enter, window, cx)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn hinted_field(
    id: String,
    label: &'static str,
    (shown, hint): (&'static str, &'static str),
    width: f32,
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
        )
        .map(|input| input.with_placeholder(hint));
        if let Ok(input) = &input {
            let initial = text.borrow().clone();
            input.set_text(&initial);
        }
        input
    });
    #[cfg(feature = "visual-fixture")]
    if cx.has_global::<UsageControls>() {
        cx.global_mut::<UsageControls>()
            .fields
            .insert(label, input.downgrade());
    }
    let input = match input.read(cx) {
        Ok(input) => {
            let palette = crate::gpui_view::frame_palette();
            div()
                .when(cfg!(feature = "visual-fixture"), |field| {
                    field.scene_probe(&format!("usage-field-{label}"))
                })
                .w_full()
                .h(px(32.))
                .px(px(6.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(palette.field_edge))
                .bg(rgb(palette.recess))
                .child(div().flex_1().min_w_0().h(px(29.)).child(input.view()))
                .into_any_element()
        }
        Err(error) => div()
            .id(format!("usage-input-error-{label}"))
            .role(Role::Alert)
            .child(safe_text(error))
            .into_any_element(),
    };
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .w(px(width))
        .child(shown)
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
            148.,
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
            148.,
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

fn activity_grid(
    days: &[ActivityDay],
    palette: crate::presentation::ShellPalette,
) -> impl IntoElement {
    let colors = [0., 0.25, 0.5, 0.75, 1.]
        .map(|level| crate::gpui_host::shell::alpha(palette.success_graphic, level));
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
                        .aria_label(day.token_label.as_ref().map_or_else(
                            || day.date.clone(),
                            |tokens| format!("{}, {tokens}", day.date),
                        ))
                        .bg(rgb(palette.hover))
                        .child(div().size_full().bg(colors[day.level as usize]))
                }))
        })))
        .child("Less to more · shade represents tokens per day")
}

fn quota_windows(
    provider: &str,
    account: Option<&str>,
    windows: &[QuotaWindow],
    colors: crate::presentation::ShellPalette,
    animate: bool,
) -> Div {
    let provider = safe_text(provider);
    let identity = account.map_or_else(
        || provider.clone(),
        |account| format!("{provider} ({})", safe_text(account)),
    );
    let mut body = div().flex().flex_col().gap_3();
    for (index, window) in windows.iter().enumerate() {
        let group = window
            .group
            .as_deref()
            .filter(|group| index == 0 || windows[index - 1].group.as_deref() != Some(group));
        body = body
            .when_some(group, |body, group| {
                body.child(
                    div()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(rgb(colors.ink))
                        .child(safe_text(group)),
                )
            })
            .child(
                div()
                    .id(format!("usage-quota-window-{index}"))
                    .role(Role::Group)
                    .aria_label(safe_text(&window.label))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .font_family(MONO)
                            .text_size(px(12.))
                            .child(div().min_w_0().child(safe_text(&window.label)))
                            .child(
                                div()
                                    .debug_selector(|| format!("usage-quota-left-{index}"))
                                    .flex_none()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(rgb(if window.percent.is_some() {
                                        colors.success_ink
                                    } else {
                                        colors.tertiary_ink
                                    }))
                                    .child(quota_left(window.percent)),
                            ),
                    )
                    .when_some(window.percent, |row, percent| {
                        let fill = match QuotaSeverity::for_percent(percent) {
                            QuotaSeverity::Normal => colors.accent_graphic,
                            QuotaSeverity::Warning => colors.warning_graphic,
                            QuotaSeverity::Danger => colors.danger_graphic,
                        };
                        let left = (100. - percent).clamp(0., 100.);
                        row.child(
                            div()
                                .debug_selector(|| format!("usage-quota-track-{index}"))
                                .id(format!("usage-quota-track-{index}"))
                                .role(Role::ProgressIndicator)
                                .aria_label(format!("{identity} {} left", safe_text(&window.label)))
                                .aria_min_numeric_value(0.)
                                .aria_max_numeric_value(100.)
                                .aria_numeric_value(left)
                                .w_full()
                                .h(px(7.))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(rgb(colors.hover))
                                .child({
                                    let bar = div()
                                        .debug_selector(|| format!("usage-quota-fill-{index}"))
                                        .h_full()
                                        .rounded_full()
                                        .bg(rgb(fill));
                                    let fraction = left as f32 / 100.;
                                    if animate {
                                        bar.w(gpui::relative(0.))
                                            .with_animation(
                                                ElementId::Name(
                                                    format!("usage-quota-fill-motion-{index}")
                                                        .into(),
                                                ),
                                                Animation::new(crate::gpui_host::motion::QUICK),
                                                move |bar, delta| {
                                                    bar.w(gpui::relative(
                                                        fraction * desk::reveal(delta),
                                                    ))
                                                },
                                            )
                                            .into_any_element()
                                    } else {
                                        bar.w(gpui::relative(fraction)).into_any_element()
                                    }
                                }),
                        )
                    })
                    .when(!window.details.is_empty(), |row| {
                        row.child(
                            div()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(rgb(colors.secondary_ink))
                                .child(safe_text(&window.details.join(" · "))),
                        )
                    }),
            );
    }
    body
}

fn quota_left(percent: Option<f64>) -> String {
    percent.map_or_else(
        || "Provider sent no percentage".into(),
        |used| {
            let severity = match QuotaSeverity::for_percent(used) {
                QuotaSeverity::Normal => "",
                QuotaSeverity::Warning => " \u{b7} Warning",
                QuotaSeverity::Danger => " \u{b7} Danger",
            };
            format!("{}% left{severity}", (100. - used).clamp(0., 100.).round())
        },
    )
}

fn incident_kpis(summary: &ReportSummary) -> ReportSummary {
    ReportSummary {
        secondary_caption: "Recovered".into(),
        secondary_value: "No recovery data yet".into(),
        secondary_note: None,
        ..summary.clone()
    }
}

fn section_head(title: &str, colors: crate::presentation::ShellPalette) -> Div {
    #[cfg(test)]
    let title = crate::gpui_view::said(title.to_owned());
    div()
        .font_family(MONO)
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(rgb(colors.tertiary_ink))
        .child(title.to_uppercase())
}

fn quota_cards(
    rows: &[crate::usage::Row],
    width: gpui::Pixels,
    submit: &Rc<dyn Fn(Intent)>,
    colors: crate::presentation::ShellPalette,
    animate: bool,
) -> Option<Div> {
    let cards: Vec<_> = rows
        .iter()
        .filter_map(|row| row.quota.as_ref().map(|quota| (row, quota)))
        .collect();
    if cards.is_empty() {
        return None;
    }
    let columns =
        (((f32::from(width) + 20.) / (384. + 20.)).floor() as usize).clamp(1, cards.len());
    let grid = div()
        .grid()
        .grid_cols(columns as u16)
        .gap(px(14.))
        .children(cards.into_iter().enumerate().map(|(index, (row, quota))| {
            let account = quota.account.as_deref();
            let accessible_label = account.map_or_else(
                || safe_text(&row.label),
                |account| format!("{} · {}", safe_text(&row.label), safe_text(account)),
            );
            let status_graphic = match quota.status.as_deref() {
                Some("available") => colors.success_ink,
                Some("stale") => colors.warning_graphic,
                Some("unauthorized" | "error") => colors.danger_graphic,
                _ => colors.secondary_ink,
            };
            desk::sheet_card(colors)
                .id(format!("usage-quota-card-{index}"))
                .debug_selector(|| format!("usage-quota-card-{index}"))
                .role(Role::Group)
                .aria_label(accessible_label)
                .min_w_0()
                .gap_3()
                .px(px(20.))
                .py(px(18.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(desk::dot(status_graphic, 8.))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(14.))
                                .line_height(px(22.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(rgb(colors.ink))
                                .child(safe_text(&row.label)),
                        )
                        .when_some(account, |head, account| {
                            head.child(
                                div()
                                    .min_w_0()
                                    .font_family(MONO)
                                    .text_size(px(12.))
                                    .text_color(rgb(colors.secondary_ink))
                                    .child(safe_text(account)),
                            )
                        }),
                )
                .when(quota.status.as_deref() == Some("unauthorized"), |card| {
                    let submit = submit.clone();
                    card.child(
                        action_button(
                            format!("usage-quota-sign-in-{index}"),
                            "Sign in".into(),
                            format!("Sign in to {}", safe_text(&row.label)),
                            None,
                            Rc::new(move || submit(Intent::Show(crate::ui::Page::Settings))),
                        )
                        .self_start(),
                    )
                })
                .when(!quota.windows.is_empty(), |card| {
                    card.child(quota_windows(
                        &row.label,
                        account,
                        &quota.windows,
                        colors,
                        animate,
                    ))
                })
                .when(!row.lines.is_empty(), |card| {
                    card.child(
                        div()
                            .id("usage-quota-status")
                            .role(Role::Status)
                            .font_family(MONO)
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(rgb(colors.secondary_ink))
                            .child(safe_text(&row.lines.join(" · "))),
                    )
                })
        }));
    Some(
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_head("Provider limits", colors))
            .child(grid),
    )
}

fn stat_split(line: &str) -> Option<(&str, &str)> {
    let figure_first = line
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_digit() || matches!(first, '$' | '≥' | '<'));
    if figure_first {
        return Some(match line.split_once(' ') {
            Some((value, label)) => (label, value),
            None if line.starts_with('$') => ("Cost", line),
            None => ("Count", line),
        });
    }
    let (caption, figure) = line.rsplit_once(' ')?;
    (!caption.is_empty() && figure.chars().any(|c| c.is_ascii_digit())).then_some((caption, figure))
}

fn stat_figure(line: &str, colors: crate::presentation::ShellPalette) -> Div {
    let body = div().min_w_0().flex().flex_col().gap_1();
    match stat_split(line) {
        Some((caption, figure)) => body
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(18.))
                    .line_height(px(26.))
                    .text_color(rgb(colors.ink))
                    .child(safe_text(figure)),
            )
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(rgb(colors.secondary_ink))
                    .child(safe_text(caption)),
            ),
        None => body.child(
            div()
                .font_family(MONO)
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(rgb(colors.secondary_ink))
                .child(safe_text(line)),
        ),
    }
}

fn stat_grid(lines: &[String], width: f32, colors: crate::presentation::ShellPalette) -> Div {
    let gap = 24.;
    let columns = (((width + gap) / (168. + gap)).floor() as usize).clamp(1, 6);
    let cell = ((width - gap * (columns as f32 - 1.)) / columns as f32).floor();
    div()
        .flex()
        .flex_wrap()
        .gap_x(px(gap))
        .gap_y(px(20.))
        .children(
            lines
                .iter()
                .map(|line| stat_figure(line, colors).w(px(cell))),
        )
}

const DAY_TRACK: f32 = 148.;

fn ledger_figure(
    id: &'static str,
    caption: &str,
    value: Option<String>,
    missing: &'static str,
    colors: crate::presentation::ShellPalette,
) -> Div {
    let absent = value.is_none();
    div()
        .flex_1()
        .min_w(px(150.))
        .flex()
        .flex_col()
        .gap_2()
        .child(section_head(caption, colors))
        .child(
            div()
                .id(id)
                .font_family(MONO)
                .text_size(px(16.))
                .line_height(px(24.))
                .text_color(rgb(colors.ink))
                .when(absent, |figure| {
                    figure
                        .debug_selector(|| id.into())
                        .text_color(rgb(colors.tertiary_ink))
                })
                .child(value.map_or_else(|| missing.into(), |value| safe_text(&value))),
        )
}

fn spend_text(spend: &Spend, colors: crate::presentation::ShellPalette) -> Div {
    let line = div().flex().items_center().gap_2().font_family(MONO);
    match spend {
        Spend::Unreported => line
            .text_color(rgb(colors.tertiary_ink))
            .child(spend.label()),
        Spend::Priced(_) => line.child(spend.label()),
        Spend::Incomplete(_) => line
            .text_color(rgb(colors.warning_ink))
            .child(spend.label()),
    }
}

type SelectBar = Rc<dyn Fn(Option<usize>, &mut App)>;

struct LedgerCard<'a> {
    ledger: Option<&'a Ledger>,
    range: LedgerRange,
    metric: LedgerMetric,
    window_label: Option<String>,
    selected_bar: Option<usize>,
    on_select_bar: Option<SelectBar>,
    quotas_open: bool,
    quotas: Option<Div>,
    submit: &'a Rc<dyn Fn(Intent)>,
    animate: bool,
    colors: crate::presentation::ShellPalette,
}

/// The Overview ledger card. `ledger` is `None` while the dashboard loads or prepares; the
/// chart and the table keep their geometry so the page does not jump when it arrives.
fn ledger_card(card: LedgerCard<'_>) -> Stateful<Div> {
    let LedgerCard {
        ledger,
        range,
        metric,
        window_label,
        selected_bar,
        on_select_bar,
        quotas_open,
        quotas,
        submit,
        animate,
        colors,
    } = card;
    let days = ledger.map_or(&[][..], |ledger| ledger.days.as_slice());
    let series = build_ledger_bars(days, range, metric);
    let window_label = window_label.unwrap_or_else(|| match range {
        LedgerRange::Days7 => "Last 7 days".into(),
        LedgerRange::Weeks4 => "Last 4 weeks".into(),
    });
    let chart_title = match metric {
        LedgerMetric::Tokens => match range {
            LedgerRange::Days7 => "Tokens by day",
            LedgerRange::Weeks4 => "Tokens by week",
        },
        LedgerMetric::Cost => match range {
            LedgerRange::Days7 => "Recorded cost by day",
            LedgerRange::Weeks4 => "Recorded cost by week",
        },
    };
    let chart_unit = match metric {
        LedgerMetric::Tokens => "tokens",
        LedgerMetric::Cost => "USD",
    };
    let has_tokens = series.bars.iter().any(|bar| bar.tokens_reported);
    let peak = series
        .bars
        .iter()
        .map(|bar| bar.value)
        .fold(0_f64, f64::max);
    let axis = series.axis_limit.max(1.0);
    let active_bar = selected_bar.and_then(|index| series.bars.get(index));
    let bar_count = series.bars.len();
    let columns = series.bars.iter().enumerate().map(|(index, bar)| {
        let bar_tokens = bar.input_tokens.saturating_add(bar.output_tokens);
        let bar_height = match metric {
            LedgerMetric::Tokens if bar_tokens > 0 => {
                Some((DAY_TRACK * (bar_tokens as f64 / axis) as f32).max(2.))
            }
            LedgerMetric::Cost => bar
                .cost
                .filter(|amount| *amount > 0.0)
                .map(|amount| (DAY_TRACK * (amount / axis) as f32).max(2.)),
            _ => None,
        };
        let is_peak = peak > 0.0 && bar.value >= peak;
        let is_selected = selected_bar == Some(index);
        let faded = selected_bar.is_some() && !is_selected;
        let label = match metric {
            LedgerMetric::Tokens if bar.measured_days == 0 || !bar.tokens_reported => {
                div().text_color(rgb(colors.tertiary_ink)).child("—")
            }
            LedgerMetric::Tokens => div()
                .text_color(rgb(if is_peak || is_selected {
                    colors.ink
                } else {
                    colors.secondary_ink
                }))
                .child(bar.bounds.total(bar_tokens)),
            LedgerMetric::Cost if bar.measured_days == 0 => {
                div().text_color(rgb(colors.tertiary_ink)).child("—")
            }
            LedgerMetric::Cost => match bar.cost {
                None => div()
                    .text_color(rgb(colors.warning_ink))
                    .child("Not priced"),
                Some(amount) => div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_color(rgb(if is_peak || is_selected {
                        colors.ink
                    } else {
                        colors.secondary_ink
                    }))
                    .child(Spend::Priced(amount).label())
                    .when(bar.partial_cost, |label| {
                        label.child(div().text_color(rgb(colors.warning_ink)).child("recorded"))
                    }),
            },
        };
        let out_ratio = (metric == LedgerMetric::Tokens && bar_tokens > 0 && bar.output_tokens > 0)
            .then_some(bar.output_tokens as f32 / bar_tokens as f32);
        let track = div()
            .id(format!("usage-day-track-{index}"))
            .debug_selector(move || format!("usage-day-track-{index}"))
            .relative()
            .w(px(56.))
            .h(px(DAY_TRACK))
            .rounded(px(2.))
            .bg(rgb(colors.canvas))
            .when_some(bar_height, |track, bar_h| {
                let fill_color = if metric == LedgerMetric::Cost && bar.partial_cost {
                    colors.warning_graphic
                } else {
                    colors.accent_graphic
                };
                let fill = div()
                    .id(format!("usage-day-fill-{index}"))
                    .debug_selector(move || format!("usage-day-fill-{index}"))
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .rounded(px(2.))
                    .overflow_hidden()
                    .when(faded, |bar| bar.opacity(0.4))
                    .bg(rgb(fill_color))
                    .when_some(out_ratio, |bar, ratio| {
                        bar.child(
                            div()
                                .id(format!("usage-day-out-{index}"))
                                .debug_selector(move || format!("usage-day-out-{index}"))
                                .w_full()
                                .h(px((bar_h * ratio).max(1.)))
                                .bg(rgb(colors.note_graphic)),
                        )
                    });
                if animate {
                    track.child(fill.h(px(bar_h * 0.15)).with_animation(
                        ElementId::Name(format!("usage-day-fill-motion-{index}").into()),
                        Animation::new(std::time::Duration::from_millis(480)),
                        move |bar, delta| {
                            let scale = 0.15 + 0.85 * desk::reveal(delta);
                            bar.h(px((bar_h * scale).max(1.)))
                        },
                    ))
                } else {
                    track.child(fill.h(px(bar_h)))
                }
            });
        let cost_summary = match (bar.measured_days, bar.cost, bar.partial_cost) {
            (0, _, _) => "No requests".to_owned(),
            (_, None, _) => "Not priced".to_owned(),
            (_, Some(amount), true) => format!("{} recorded", Spend::Priced(amount).label()),
            (_, Some(amount), false) => Spend::Priced(amount).label(),
        };
        let aria = if bar.tokens_reported {
            format!(
                "{}: {} input, {} output, {cost_summary}",
                bar.label,
                bar.bounds.input(bar.input_tokens),
                bar.bounds.output(bar.output_tokens),
            )
        } else if bar.measured_days == 0 {
            format!("{}: No requests", bar.label)
        } else {
            format!("{}: No token counts, {cost_summary}", bar.label)
        };
        let select = on_select_bar.clone();
        let key_select = on_select_bar.clone();
        div()
            .id(format!("usage-day-{index}"))
            .role(Role::Button)
            .aria_label(aria)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .font_family(MONO)
            .text_size(px(11.))
            .line_height(px(14.))
            .cursor_pointer()
            .when_some(select, |slot, select| {
                slot.on_click(move |_, _, cx| {
                    select(Some(index), cx);
                })
            })
            .when_some(key_select, |slot, select| {
                slot.on_key_down(move |event, _, cx| {
                    if bar_count == 0 {
                        return;
                    }
                    let target = match event.keystroke.key.as_str() {
                        "escape" => {
                            select(None, cx);
                            cx.stop_propagation();
                            return;
                        }
                        "left" => (index + bar_count - 1) % bar_count,
                        "right" => (index + 1) % bar_count,
                        "home" => 0,
                        "end" => bar_count - 1,
                        _ => return,
                    };
                    select(Some(target), cx);
                    cx.stop_propagation();
                })
            })
            .child(div().h(px(30.)).flex().items_end().child(label))
            .child(track)
            .child(
                div()
                    .h(px(16.))
                    .text_color(rgb(if is_peak || is_selected {
                        colors.ink
                    } else {
                        colors.secondary_ink
                    }))
                    .when(is_peak || is_selected, |label| {
                        label.font_weight(gpui::FontWeight::SEMIBOLD)
                    })
                    .child(bar.label.clone()),
            )
    });
    let header = |label: &'static str, right: bool| {
        div()
            .when(right, |cell| {
                cell.w(px(if label == "Cost" { 144. } else { 72. }))
                    .flex_none()
                    .flex()
                    .justify_end()
            })
            .when(!right, |cell| cell.flex_1().min_w_0())
            .child(label)
    };
    let models = ledger.map_or(&[][..], |ledger| ledger.models.as_slice());
    let table = div()
        .id("usage-models")
        .role(Role::Table)
        .aria_label("Per-model breakdown")
        .flex()
        .flex_col()
        .min_h(px(44. * 3. + 28.))
        .child(
            div()
                .flex()
                .gap_4()
                .pb_2()
                .border_b_1()
                .border_color(rgb(colors.divider))
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(rgb(colors.secondary_ink))
                .child(header("Model", false))
                .child(header("Steps", true))
                .child(header("Input", true))
                .child(header("Output", true))
                .child(header("Cost", true)),
        )
        .children(models.iter().enumerate().map(|(index, model)| {
            let cell = |key: &'static str, value: &Option<String>| {
                let id = format!("usage-model-{index}-{key}-unreported");
                div()
                    .id(id.clone())
                    .w(px(72.))
                    .flex_none()
                    .flex()
                    .justify_end()
                    .text_color(rgb(colors.secondary_ink))
                    .when(value.is_none(), |cell| {
                        cell.debug_selector(move || id)
                            .text_color(rgb(colors.tertiary_ink))
                    })
                    .child(
                        value
                            .as_deref()
                            .map_or_else(|| "No counts".into(), safe_text),
                    )
            };
            div()
                .id(format!("usage-model-{index}"))
                .debug_selector(move || format!("usage-model-{index}"))
                .role(Role::Row)
                .aria_label(format!(
                    "{} · {}",
                    safe_text(&model.name),
                    model.cost.label()
                ))
                .flex()
                .items_center()
                .gap_4()
                .min_h(px(44.))
                .py_1()
                .border_b_1()
                .border_color(rgb(colors.divider))
                .font_family(MONO)
                .text_size(px(13.))
                .text_color(rgb(colors.ink))
                .child(div().flex_1().min_w_0().child(safe_text(&model.name)))
                .child(
                    div()
                        .w(px(72.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .child(model.steps.to_string()),
                )
                .child(cell("input", &model.input))
                .child(cell("output", &model.output))
                .child(
                    div()
                        .w(px(144.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .child(spend_text(&model.cost, colors)),
                )
        }))
        .when(
            ledger.is_some_and(|ledger| ledger.steps == Some(0)) && models.is_empty(),
            |table| {
                table.child(
                    div()
                        .pt_3()
                        .font_family(MONO)
                        .text_size(px(12.))
                        .text_color(rgb(colors.secondary_ink))
                        .children(ledger.and_then(|ledger| {
                            Some(format!(
                                "No requests from {} to {}.",
                                ledger.days.first()?.date,
                                ledger.days.last()?.date
                            ))
                        })),
                )
            },
        );
    let figures = div()
        .flex()
        .flex_wrap()
        .gap_x(px(32.))
        .gap_y_4()
        .child(ledger_figure(
            "usage-ledger-window",
            "Window",
            Some(window_label.clone()),
            "",
            colors,
        ))
        .child(ledger_figure(
            "usage-ledger-steps-unreported",
            "Volume",
            ledger.and_then(|ledger| ledger.steps.map(|steps| format!("{steps} steps"))),
            "No steps recorded",
            colors,
        ))
        .child(ledger_figure(
            "usage-ledger-tokens-unreported",
            "Tokens",
            ledger.and_then(|ledger| ledger.tokens.clone()),
            "No token counts",
            colors,
        ))
        .child(
            div()
                .id("usage-ledger-cost")
                .role(Role::Group)
                .aria_label(kpi_label(
                    "Recorded cost",
                    &ledger
                        .map_or(&Spend::Unreported, |ledger| &ledger.cost)
                        .label(),
                    ledger
                        .and_then(|ledger| ledger.coverage)
                        .map(|coverage| coverage.label())
                        .as_deref(),
                ))
                .flex_1()
                .min_w(px(150.))
                .flex()
                .flex_col()
                .gap_2()
                .child(section_head("Recorded cost", colors))
                .child(
                    spend_text(
                        ledger.map_or(&Spend::Unreported, |ledger| &ledger.cost),
                        colors,
                    )
                    .text_size(px(16.))
                    .line_height(px(24.)),
                )
                .children(ledger.and_then(|ledger| ledger.coverage).map(|coverage| {
                    div()
                        .id("usage-ledger-price-coverage")
                        .debug_selector(|| "usage-ledger-price-coverage".into())
                        .font_family(MONO)
                        .text_size(px(12.))
                        .text_color(rgb(colors.secondary_ink))
                        .child(coverage.label())
                })),
        );
    let divided = |section: Div| {
        section
            .pt_5()
            .border_t_1()
            .border_color(rgb(colors.divider))
    };
    let range_toggle = desk::segmented(
        "usage-ledger-range",
        [
            ("7d", "7 days", LedgerRange::Days7),
            ("4w", "4 weeks", LedgerRange::Weeks4),
        ]
        .into_iter()
        .map(|(key, label, value)| {
            let submit = submit.clone();
            (
                key,
                label.to_owned(),
                range == value,
                Rc::new(move |_: &mut App| submit(Intent::Usage(Control::SetLedgerRange(value))))
                    as Rc<dyn Fn(&mut App)>,
            )
        })
        .collect(),
        32.,
        colors,
    );
    let metric_toggle = desk::segmented(
        "usage-ledger-metric",
        [
            ("tokens", "Tokens", LedgerMetric::Tokens),
            ("cost", "Cost", LedgerMetric::Cost),
        ]
        .into_iter()
        .map(|(key, label, value)| {
            let submit = submit.clone();
            (
                key,
                label.to_owned(),
                metric == value,
                Rc::new(move |_: &mut App| submit(Intent::Usage(Control::SetLedgerMetric(value))))
                    as Rc<dyn Fn(&mut App)>,
            )
        })
        .collect(),
        32.,
        colors,
    );
    let bar_detail_text = active_bar.map(|bar| {
        let cost_text = match (bar.measured_days, bar.cost, bar.partial_cost) {
            (0, _, _) => "No requests".to_owned(),
            (_, None, _) => "Not priced".to_owned(),
            (_, Some(amount), true) => format!(
                "{} recorded ({} unpriced day{})",
                Spend::Priced(amount).label(),
                bar.unpriced_days,
                if bar.unpriced_days == 1 { "" } else { "s" }
            ),
            (_, Some(amount), false) => Spend::Priced(amount).label(),
        };
        if bar.tokens_reported {
            format!(
                "{} · {} input · {} output · {cost_text}",
                bar.label,
                bar.bounds.input(bar.input_tokens),
                bar.bounds.output(bar.output_tokens)
            )
        } else if bar.measured_days == 0 {
            format!("{} · No requests", bar.label)
        } else {
            format!("{} · No token counts · {cost_text}", bar.label)
        }
    });
    let restore_select = on_select_bar.clone();
    desk::sheet_card(colors)
        .id("usage-ledger")
        .debug_selector(|| "usage-ledger".into())
        .role(Role::Group)
        .aria_label(format!("Usage ledger, {window_label}"))
        .gap_5()
        .px(px(28.))
        .py(px(24.))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_3()
                .child(metric_toggle)
                .child(range_toggle),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(section_head(chart_title, colors))
                        .child(section_head(chart_unit, colors)),
                )
                .when(ledger.is_none(), |section| {
                    section.child(
                        div()
                            .id("usage-ledger-loading")
                            .debug_selector(|| "usage-ledger-loading".into())
                            .role(Role::Status)
                            .h(px(DAY_TRACK + 62.))
                            .flex()
                            .items_center()
                            .font_family(MONO)
                            .text_size(px(12.))
                            .text_color(rgb(colors.secondary_ink))
                            .child("Reading the prepared usage report…"),
                    )
                })
                .when(ledger.is_some(), |section| {
                    section.child(
                        div()
                            .id("usage-daily")
                            .debug_selector(|| "usage-daily".into())
                            .role(Role::Group)
                            .aria_label(chart_title)
                            .flex()
                            .gap_4()
                            .children(columns),
                    )
                })
                .when_some(bar_detail_text, |section, text| {
                    section.child(
                        div()
                            .id("usage-ledger-detail")
                            .debug_selector(|| "usage-ledger-detail".into())
                            .role(Role::Status)
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .font_family(MONO)
                            .text_size(px(12.))
                            .text_color(rgb(colors.ink))
                            .child(text)
                            .when_some(restore_select, |row, select| {
                                row.child(action_button_with_context(
                                    "usage-ledger-restore-totals".into(),
                                    "Restore totals",
                                    "Restore totals".into(),
                                    None,
                                    Rc::new(move |cx| select(None, cx)),
                                ))
                            }),
                    )
                })
                .when(metric == LedgerMetric::Tokens && has_tokens, |section| {
                    section.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_4()
                            .font_family(MONO)
                            .text_size(px(12.))
                            .text_color(rgb(colors.secondary_ink))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .size(px(8.))
                                            .rounded(px(2.))
                                            .bg(rgb(colors.accent_graphic)),
                                    )
                                    .child(format!(
                                        "{} input",
                                        series.bounds.input(series.total_input)
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .size(px(8.))
                                            .rounded(px(2.))
                                            .bg(rgb(colors.note_graphic)),
                                    )
                                    .child(format!(
                                        "{} output",
                                        series.bounds.output(series.total_output)
                                    )),
                            ),
                    )
                }),
        )
        .child(divided(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(section_head("Per-model breakdown", colors))
                .child(table),
        ))
        .child(divided(figures))
        .when_some(quotas, |card, quotas| {
            let toggle_submit = submit.clone();
            card.child(divided(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        action_button(
                            "usage-ledger-quotas-toggle".to_owned(),
                            if quotas_open {
                                "Hide provider quotas".to_owned()
                            } else {
                                "Show provider quotas".to_owned()
                            },
                            "Toggle provider quotas".to_owned(),
                            Some(quotas_open),
                            Rc::new(move || {
                                toggle_submit(Intent::Usage(Control::ToggleLedgerQuotas))
                            }),
                        )
                        .aria_expanded(quotas_open)
                        .self_start(),
                    )
                    .when(quotas_open, |section| section.child(quotas)),
            ))
        })
        .child(divided(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(view_button(
                    "usage-ledger-projects",
                    "By project",
                    None,
                    Control::Select(View::Projects),
                    submit,
                    colors,
                ))
                .child(view_button(
                    "usage-ledger-reports",
                    "All reports",
                    None,
                    Control::Select(View::Overview),
                    submit,
                    colors,
                ))
                .child(action_button(
                    "usage-ledger-context".to_owned(),
                    "Context window".to_owned(),
                    "Context window".to_owned(),
                    None,
                    {
                        let submit = submit.clone();
                        Rc::new(move || submit(Intent::Show(crate::ui::Page::Chat)))
                    },
                )),
        ))
}

fn now_ms() -> u64 {
    crate::gpui_host::shell::now_ms()
}

const KPI_TEXT_TRACK: f32 = 282.;

fn kpi_value_size(value: &str) -> f32 {
    let chars = value.chars().count().max(1) as f32;
    (KPI_TEXT_TRACK / (chars * 0.6)).floor().clamp(22., 36.)
}

fn report_row_label(label: &str, lines: &[String]) -> String {
    std::iter::once(label)
        .chain(lines.iter().map(String::as_str))
        .map(safe_text)
        .collect::<Vec<_>>()
        .join(", ")
}

fn spoken_figures(lines: &[String]) -> Vec<String> {
    let mut spoken = lines.to_vec();
    spoken.extend(
        ["Input", "Output", "Cache read", "Cost"]
            .into_iter()
            .filter(|name| {
                !lines.iter().any(|line| {
                    line.strip_prefix(*name)
                        .is_some_and(|rest| rest.starts_with(' '))
                        || *name == "Cache read"
                            && line.starts_with(crate::usage::PARTIAL_CACHE_COUNTS)
                })
            })
            .map(|name| format!("{name} not reported")),
    );
    spoken
}

fn kpi_label(caption: &str, value: &str, note: Option<&str>) -> String {
    let label = format!("{}: {}", safe_text(caption), safe_text(value));
    match note {
        Some(note) => format!("{label}, {}", safe_text(note)),
        None => label,
    }
}

fn kpi_card(
    id: &'static str,
    caption: &str,
    value: &str,
    note: Option<&str>,
    colors: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    desk::sheet_card(colors)
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Group)
        .aria_label(kpi_label(caption, value, note))
        .min_w_0()
        .gap_2()
        .px(px(20.))
        .py(px(18.))
        .child(section_head(caption, colors))
        .child(
            desk::tabular(
                div()
                    .font_family(MONO)
                    .debug_selector(move || format!("{id}-value"))
                    .min_w_0()
                    .text_size(px(kpi_value_size(value)))
                    .line_height(px(41.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(colors.ink)),
            )
            .child(safe_text(value)),
        )
        .when_some(note, |card, note| {
            card.child(
                div()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .debug_selector(move || format!("{id}-note"))
                    .text_color(rgb(colors.secondary_ink))
                    .child(safe_text(note)),
            )
        })
}

fn kpi_grid(
    summary: &ReportSummary,
    width: gpui::Pixels,
    colors: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let cols = if f32::from(width) >= 560. {
        2_u16
    } else {
        1_u16
    };
    div()
        .id("usage-kpi-grid")
        .debug_selector(|| "usage-kpi-grid".into())
        .role(Role::Group)
        .aria_label("Usage summary")
        .grid()
        .grid_cols(cols)
        .gap(px(14.))
        .child(kpi_card(
            "usage-kpi-primary",
            &summary.primary_caption,
            &summary.primary_value,
            summary.primary_note.as_deref(),
            colors,
        ))
        .child(kpi_card(
            "usage-kpi-secondary",
            &summary.secondary_caption,
            &summary.secondary_value,
            summary.secondary_note.as_deref(),
            colors,
        ))
}

fn limits_actions(
    submit: &Rc<dyn Fn(Intent)>,
    colors: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let refresh_submit = submit.clone();
    let settings_submit = submit.clone();
    div()
        .id("usage-limits-actions")
        .debug_selector(|| "usage-limits-actions".into())
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .child(desk::pill(
            "usage-limits-refresh".into(),
            "Refresh quotas",
            Tone::Primary,
            34.,
            colors,
            Rc::new(move || refresh_submit(Intent::Usage(Control::Refresh))),
        ))
        .child(desk::pill(
            "usage-limits-interval".into(),
            "Refresh interval",
            Tone::Quiet,
            34.,
            colors,
            Rc::new(move || settings_submit(Intent::Show(crate::ui::Page::Settings))),
        ))
}

fn period_nav(
    query: &crate::usage::Query,
    submit: &Rc<dyn Fn(Intent)>,
    colors: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let prev_submit = submit.clone();
    let next_submit = submit.clone();
    let reset_submit = submit.clone();
    let can_advance = query.period_offset > 0;
    let label = query.period_label(now_ms());
    div()
        .id("usage-period-nav")
        .debug_selector(|| "usage-period-nav".into())
        .role(Role::Group)
        .aria_label("Period navigation")
        .flex()
        .items_center()
        .gap_2()
        .child(
            action_button(
                "usage-period-prev".into(),
                "Prev".into(),
                "Previous period".into(),
                None,
                Rc::new(move || prev_submit(Intent::Usage(Control::ShiftPeriod(-1)))),
            )
            .flex()
            .items_center()
            .justify_center()
            .h(px(30.))
            .px_2()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(colors.divider))
            .font_family(MONO)
            .text_size(px(12.))
            .text_color(rgb(colors.ink)),
        )
        .child(
            div()
                .id("usage-period-label")
                .debug_selector(|| "usage-period-label".into())
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(rgb(colors.secondary_ink))
                .px_1()
                .child(safe_text(&label)),
        )
        .child(
            action_button(
                "usage-period-next".into(),
                "Next".into(),
                "Next period".into(),
                None,
                Rc::new(move || {
                    if can_advance {
                        next_submit(Intent::Usage(Control::ShiftPeriod(1)));
                    }
                }),
            )
            .flex()
            .items_center()
            .justify_center()
            .h(px(30.))
            .px_2()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(colors.divider))
            .font_family(MONO)
            .text_size(px(12.))
            .text_color(rgb(if can_advance {
                colors.ink
            } else {
                colors.tertiary_ink
            })),
        )
        .when(can_advance, |bar| {
            bar.child(
                action_button(
                    "usage-period-reset".into(),
                    "Current".into(),
                    "Jump to current period".into(),
                    None,
                    Rc::new(move || reset_submit(Intent::Usage(Control::ResetPeriod))),
                )
                .flex()
                .items_center()
                .justify_center()
                .h(px(30.))
                .px_2()
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(colors.divider))
                .font_family(MONO)
                .text_size(px(12.))
                .text_color(rgb(colors.current_ink)),
            )
        })
}

const REPORT_BAR_TRACK: f32 = 152.;

type SelectMetric = Rc<dyn Fn(ReportMetric, &mut App)>;

fn source_button(
    prefix: &str,
    group: Option<&str>,
    key: &str,
    revision: Option<u64>,
    projects: Option<&[crate::ui::ProjectGroup]>,
    submit: &Rc<dyn Fn(Intent)>,
) -> Option<Stateful<Div>> {
    let revision = revision?;
    let (suffix, label, intent) = match group? {
        "session" | "prompt" | "task" if crate::workspace::validate_session(key).is_ok() => (
            "session",
            "Open session",
            Intent::SelectSession {
                revision,
                session_id: key.to_owned(),
            },
        ),
        "project" if !key.trim().is_empty() && key != "global" => {
            if let Some(matched) = projects.and_then(|groups| {
                groups.iter().find(|project| {
                    project.id == key
                        || project.master.directory == key
                        || project.members.iter().any(|member| member.directory == key)
                })
            }) {
                (
                    "project",
                    "Open project",
                    Intent::SelectProject(matched.id.clone()),
                )
            } else {
                (
                    "project",
                    "Open projects",
                    Intent::Show(crate::ui::Page::Projects),
                )
            }
        }
        _ => return None,
    };
    let submit = submit.clone();
    let open = Rc::new(move || submit(intent.clone()));
    Some(action_button(
        format!("{prefix}-open-{suffix}"),
        label.into(),
        format!("{label} {}", safe_text(key)),
        None,
        open,
    ))
}

fn task_link_buttons(
    index: usize,
    link: &crate::usage::TaskLink,
    revision: u64,
    submit: &Rc<dyn Fn(Intent)>,
) -> Div {
    let targets = [
        ("task", "Open task", Some(link.session.as_str())),
        ("owner", "Open owner", link.owner.as_deref()),
    ];
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .children(targets.into_iter().filter_map(|(kind, label, session)| {
            let session = session.filter(|id| crate::workspace::validate_session(id).is_ok())?;
            let intent = Intent::SelectSession {
                revision,
                session_id: session.to_owned(),
            };
            let submit = submit.clone();
            let selector = format!("usage-{kind}-link-{index}");
            Some(
                action_button(
                    selector.clone(),
                    label.into(),
                    format!("{label} {}", safe_text(session)),
                    None,
                    Rc::new(move || submit(intent.clone())),
                )
                .debug_selector(move || selector),
            )
        }))
}

fn supports_report_chart(view: View) -> bool {
    !matches!(view, View::Overview | View::Usage)
}

fn empty_report_chart(
    view: View,
    freshness: Freshness,
    preparing: bool,
    colors: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let empty = freshness == Freshness::Empty && !preparing;
    let message = match freshness {
        _ if preparing => "Waiting for the chart data",
        Freshness::Empty if view == View::Incidents => "No incidents recorded in this period",
        Freshness::Empty => "No recorded usage in this period",
        Freshness::Unavailable | Freshness::Partial => "Chart unavailable. Refresh to retry.",
        Freshness::Loading => "Waiting for the chart data",
        Freshness::Stale => "No saved chart for this period",
        _ => "No chart data reported on this page",
    };
    div()
        .id("usage-report-chart-empty")
        .debug_selector(|| "usage-report-chart-empty".into())
        .role(Role::Group)
        .aria_label(format!("{} chart", view.label()))
        .flex()
        .flex_col()
        .flex_none()
        .justify_between()
        .h(px(188.))
        .p_4()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(colors.divider))
        .bg(rgb(colors.sheet))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .text_color(rgb(colors.ink))
                        .child(view.title()),
                )
                .when(empty, |head| {
                    head.child(
                        div()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .text_color(rgb(colors.tertiary_ink))
                            .child("0"),
                    )
                }),
        )
        .child(
            crate::gpui_view::says(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_b_1()
                    .border_color(rgb(colors.divider))
                    .font_family(MONO)
                    .text_size(px(12.))
                    .text_color(rgb(colors.secondary_ink)),
                Role::Status,
                message,
            )
            .when(!empty, |body| {
                body.debug_selector(|| "usage-report-chart-pending".into())
            }),
        )
}

fn provider_legend(
    providers: &[(String, u64)],
    colors: crate::presentation::ShellPalette,
) -> Stateful<Div> {
    let series = colors.chart_series();
    let title = "Requests by provider · selected period";
    div()
        .id("usage-report-providers")
        .debug_selector(|| "usage-report-providers".into())
        .role(Role::Group)
        .aria_label(title)
        .flex()
        .flex_col()
        .gap_2()
        .min_w_0()
        .pt_3()
        .border_t_1()
        .border_color(rgb(colors.divider))
        .child(section_head(title, colors))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x_4()
                .gap_y(px(8.))
                .min_w_0()
                .children(providers.iter().enumerate().map(|(index, (id, count))| {
                    let n = ycoding_client::wording::grouped(*count);
                    let unit = if *count == 1 { "request" } else { "requests" };
                    let label = format!("{}: {n} {unit}", safe_text(id));
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .max_w_full()
                        .child(desk::dot(series[index % series.len()], 8.))
                        .child(crate::gpui_view::says(
                            desk::tabular(div())
                                .min_w_0()
                                .whitespace_normal()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(rgb(colors.ink)),
                            Role::Label,
                            label,
                        ))
                })),
        )
}

#[derive(PartialEq)]
enum BarSelection {
    Key(String),
    Unkeyed(usize),
}

struct ReportChart<'a> {
    query: &'a crate::usage::Query,
    bars: &'a [ReportBar],
    providers: &'a [(String, u64)],
    metric: ReportMetric,
    on_metric: SelectMetric,
    selected_bar: gpui::Entity<Option<BarSelection>>,
    revision: Option<u64>,
    projects: Option<&'a [crate::ui::ProjectGroup]>,
    submit: &'a Rc<dyn Fn(Intent)>,
    colors: crate::presentation::ShellPalette,
}

fn report_chart(chart: ReportChart<'_>, cx: &App) -> Stateful<Div> {
    let ReportChart {
        query,
        bars,
        providers,
        metric,
        on_metric,
        selected_bar,
        revision,
        projects,
        submit,
        colors,
    } = chart;
    let view = query.view;
    let group = query.group_key();
    let effective_metric = if view == View::Incidents {
        ReportMetric::Requests
    } else {
        metric
    };
    let peak = bars
        .iter()
        .filter_map(|bar| bar_value(bar, effective_metric))
        .fold(0.0_f64, f64::max);
    let axis = nice_report_axis(peak, effective_metric);
    let axis_label = match effective_metric {
        ReportMetric::Tokens => format!("{} tokens", compact_tokens(axis.round() as u64)),
        ReportMetric::Cost => Spend::Priced(axis).label(),
        ReportMetric::Requests => format!("{} req", axis.round() as u64),
    };
    let metric_switcher = (view != View::Incidents).then(|| {
        desk::segmented(
            "usage-report-metric",
            [
                ("tokens", "Tokens", ReportMetric::Tokens),
                ("cost", "Cost", ReportMetric::Cost),
                ("requests", "Requests", ReportMetric::Requests),
            ]
            .into_iter()
            .map(|(key, label, value)| {
                let on_metric = on_metric.clone();
                (
                    key,
                    label.to_owned(),
                    effective_metric == value,
                    Rc::new(move |cx: &mut App| on_metric(value, cx)) as Rc<dyn Fn(&mut App)>,
                )
            })
            .collect(),
            30.,
            colors,
        )
        .debug_selector(|| "usage-report-metric".into())
    });

    let effective_selected = match selected_bar.read(cx) {
        Some(BarSelection::Key(key)) => bars.iter().position(|bar| bar.key.as_ref() == Some(key)),
        Some(BarSelection::Unkeyed(index)) => Some(*index),
        None => bars.len().checked_sub(1),
    };
    let active_bar = effective_selected.and_then(|index| bars.get(index));
    let columns = bars.iter().enumerate().map(|(index, bar)| {
        let value = bar_value(bar, effective_metric);
        let value_label = bar_value_label(bar, effective_metric);
        let is_selected = effective_selected == Some(index);
        let selection = selected_bar.clone();
        let key = bar.key.clone();
        let fill_height = value
            .filter(|val| *val > 0.0 && axis > 0.0)
            .map(|val| ((val / axis) as f32 * REPORT_BAR_TRACK).clamp(3., REPORT_BAR_TRACK));
        let bar_element = match (effective_metric, fill_height) {
            (ReportMetric::Tokens, Some(total_h)) if bar.total_tokens > 0 => {
                let out_ratio = (bar.output_tokens as f32 / bar.total_tokens as f32).clamp(0., 1.);
                let out_h = (total_h * out_ratio).round();
                let in_h = (total_h - out_h).max(if bar.input_tokens > 0 { 2. } else { 0. });
                div()
                    .w_full()
                    .max_w(px(48.))
                    .mx_auto()
                    .when(!is_selected, |el| el.opacity(0.77))
                    .flex()
                    .flex_col()
                    .justify_end()
                    .when(out_h > 0., |stack| {
                        stack.child(
                            div()
                                .w_full()
                                .h(px(out_h))
                                .rounded_t(px(6.))
                                .bg(rgb(colors.note_graphic)),
                        )
                    })
                    .when(in_h > 0., |stack| {
                        stack.child(
                            div()
                                .w_full()
                                .h(px(in_h))
                                .when(out_h == 0., |bar| bar.rounded_t(px(6.)))
                                .bg(rgb(colors.accent_graphic)),
                        )
                    })
                    .into_any_element()
            }
            (_, Some(height)) => div()
                .w_full()
                .max_w(px(48.))
                .mx_auto()
                .when(!is_selected, |el| el.opacity(0.77))
                .h(px(height))
                .rounded_t(px(6.))
                .bg(rgb(if is_selected {
                    colors.accent_solid
                } else {
                    colors.accent_graphic
                }))
                .into_any_element(),
            (_, None) => div()
                .w_full()
                .max_w(px(48.))
                .mx_auto()
                .h(px(2.))
                .rounded(px(1.))
                .bg(rgb(colors.subtle))
                .into_any_element(),
        };
        action_button_with_context(
            format!("usage-report-bar-{index}"),
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w_full()
                        .h(px(REPORT_BAR_TRACK))
                        .flex()
                        .items_end()
                        .px_1()
                        .rounded(px(4.))
                        .bg(rgb(if is_selected {
                            colors.selected
                        } else {
                            colors.hover
                        }))
                        .child(bar_element),
                )
                .child(
                    div()
                        .w_full()
                        .font_family(MONO)
                        .text_size(px(11.))
                        .text_color(rgb(if is_selected {
                            colors.ink
                        } else {
                            colors.secondary_ink
                        }))
                        .truncate()
                        .child(safe_text(&bar.label)),
                ),
            format!("{}: {}", safe_text(&bar.label), safe_text(&value_label)),
            Some(is_selected),
            Rc::new(move |cx| {
                selection.update(cx, |current, cx| {
                    let next = key
                        .clone()
                        .map_or(BarSelection::Unkeyed(index), BarSelection::Key);
                    *current = (current.as_ref() != Some(&next)).then_some(next);
                    cx.notify();
                });
            }),
        )
        .flex_1()
        .min_w(px(44.))
        .p_0()
        .border_0()
        .bg(gpui::transparent_black())
    });

    let detail_row = active_bar.map(|bar| {
        let mut parts = vec![safe_text(&bar.label)];
        if bar.tokens_reported {
            parts.push(format!(
                "{} in · {} out",
                bar.bounds.input(bar.input_tokens),
                bar.bounds.output(bar.output_tokens)
            ));
        } else {
            parts.push("No token counts".into());
        }
        parts.push(bar.cost.label());
        parts.push(format!(
            "{} {}",
            bar.requests,
            if bar.requests == 1 {
                "request"
            } else {
                "requests"
            }
        ));
        if let Some(workspace) = bar.workspace.as_deref() {
            parts.push(format!("Workspace {}", safe_text(workspace)));
        }
        div()
            .id("usage-report-chart-detail")
            .debug_selector(|| "usage-report-chart-detail".into())
            .role(Role::Status)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .pt_3()
            .border_t_1()
            .border_color(rgb(colors.divider))
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .text_color(rgb(colors.ink))
                    .child(parts.join(" · ")),
            )
    });
    let source = active_bar.and_then(|bar| {
        let key = match group? {
            "project" => bar.key.as_deref()?,
            "session" | "prompt" | "task" => bar.session_id.as_deref()?,
            _ => return None,
        };
        source_button("usage-chart", group, key, revision, projects, submit)
    });

    let chart_heading = match view {
        View::Hourly | View::Monthly => query.chart_period_label(now_ms()),
        _ => "Activity".into(),
    };
    let token_legend = (effective_metric == ReportMetric::Tokens
        && bars
            .iter()
            .any(|bar| bar.tokens_reported && bar.total_tokens > 0))
    .then(|| {
        div()
            .id("usage-report-chart-legend")
            .debug_selector(|| "usage-report-chart-legend".into())
            .role(Role::Group)
            .aria_label("Token breakdown legend, Input tokens, Output tokens")
            .flex()
            .flex_wrap()
            .items_center()
            .gap_4()
            .font_family(MONO)
            .text_size(px(12.))
            .text_color(rgb(colors.secondary_ink))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(8.))
                            .rounded(px(2.))
                            .bg(rgb(colors.accent_graphic)),
                    )
                    .child("Input tokens"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(8.))
                            .rounded(px(2.))
                            .bg(rgb(colors.note_graphic)),
                    )
                    .child("Output tokens"),
            )
    });

    desk::sheet_card(colors)
        .id("usage-report-chart")
        .debug_selector(|| "usage-report-chart".into())
        .role(Role::Group)
        .aria_label(format!("{} chart", view.title()))
        .gap_4()
        .px(px(24.))
        .py(px(20.))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_3()
                .child(section_head(
                    &format!("{chart_heading} · max {axis_label}"),
                    colors,
                ))
                .children(source)
                .children(metric_switcher),
        )
        .child(div().flex().items_end().gap_2().children(columns))
        .children(token_legend)
        .children(detail_row)
        .when(!providers.is_empty(), |chart| {
            chart.child(provider_legend(providers, colors))
        })
}

fn render(
    state: &State,
    submit: Rc<dyn Fn(Intent)>,
    colors: crate::presentation::ShellPalette,
    width: gpui::Pixels,
    animate: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let query = &state.usage_query;
    let button = |id: &str,
                  label: &str,
                  active: Option<bool>,
                  action: Control,
                  submit: &Rc<dyn Fn(Intent)>| {
        view_button(id, label, active, action, submit, colors)
    };
    let selected = View::ALL
        .iter()
        .position(|view| *view == query.view)
        .unwrap_or(0);
    let keyboard = submit.clone();
    let host_rail = cx.has_global::<HostRail>() && window.viewport_size().width >= px(760.);
    let rail = !host_rail && width >= px(1080.);
    let width = if host_rail {
        width
            - (window.viewport_size().width * 0.22)
                .max(px(240.))
                .min(px(304.))
    } else if rail {
        width - px(208.)
    } else {
        width
    };
    let more = window.use_keyed_state("usage-more", cx, |_, _| false);
    let more_open = *more.read(cx);
    let navigation = div()
        .id("usage-navigation")
        .role(Role::Group)
        .aria_label("Usage views")
        .flex()
        .when(!rail, |items| items.flex_wrap().self_start())
        .when(rail, |items| {
            items
                .flex_col()
                .w(px(192.))
                .min_h_0()
                .overflow_y_scroll()
                .flex_none()
                .p_3()
                .bg(rgb(colors.chrome))
                .border_r_1()
                .border_color(rgb(colors.divider))
        })
        .gap_x(px(20.))
        .gap_y_1()
        .children(View::ALL.map(|view| {
            button(
                view.label(),
                rail_label(view),
                Some(query.view == view),
                Control::Select(view),
                &submit,
            )
            .when(rail, |item| {
                item.flex_none()
                    .px_2()
                    .border_b_0()
                    .when(query.view == view, |item| {
                        item.border_l_2().bg(rgb(colors.selected))
                    })
            })
        }))
        .on_key_down(move |event, _, cx| {
            let target = match event.keystroke.key.as_str() {
                "left" => (selected + View::ALL.len() - 1) % View::ALL.len(),
                "up" if rail => (selected + View::ALL.len() - 1) % View::ALL.len(),
                "right" => (selected + 1) % View::ALL.len(),
                "down" if rail => (selected + 1) % View::ALL.len(),
                "home" => 0,
                "end" => View::ALL.len() - 1,
                _ => return,
            };
            keyboard(Intent::Usage(Control::Select(View::ALL[target])));
            cx.stop_propagation();
        });

    let sample = crate::view::displayable_at(&state.usage, &state.connection);
    let report = sample.map(|(report, _)| report);
    let revision = sample.and_then(|(_, revision)| revision);
    let projects = crate::view::displayable(&state.projects, &state.connection).map(Vec::as_slice);
    let selected_detail = window.use_keyed_state(
        SharedString::from(format!("usage-retained-detail-{query:?}")),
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
            SharedString::from(format!("usage-report-scroll-{query:?}")),
            cx,
            |_, _| gpui::ScrollHandle::new(),
        )
        .read(cx)
        .clone();
    #[cfg(feature = "visual-fixture")]
    if cx.has_global::<UsageControls>() {
        cx.global_mut::<UsageControls>().report = Some(scroll.clone());
    }
    let has_kpi =
        report.is_some_and(|report| query.view == View::Usage || report.summary.is_some());
    let has_limits_actions = report.is_some() && query.view == View::Usage;
    let has_overview_links = report.is_some() && query.view == View::Overview;
    let has_report_chart = report.is_some() && supports_report_chart(query.view);
    let has_non_quota_rows =
        report.is_some_and(|report| report.rows.iter().any(|row| row.quota.is_none()));
    let row_offsets = report.map_or(0, |report| {
        usize::from(matches!(query.view, View::Prompts | View::Tasks))
            + usize::from(has_report_chart)
            + usize::from(has_kpi)
            + usize::from(has_limits_actions)
            + usize::from(has_report_chart)
            + usize::from(report.status.is_some())
            + usize::from(report.recorded_consumption.is_some())
            + usize::from(
                query.view == View::Overview
                    || query.view == View::Usage
                        && report.rows.iter().any(|row| row.quota.is_some()),
            )
            + usize::from(has_overview_links)
            + usize::from(query.view == View::Overview)
            + usize::from(has_non_quota_rows)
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
                        SharedString::from(format!("usage-retained-row-{query:?}-{key}")),
                        cx,
                        |_, cx| cx.focus_handle(),
                    )
                    .read(cx)
                    .clone();
                Some((index, focus))
            })
            .collect::<Vec<_>>(),
    );
    let refresh_label = if query.view == View::Incidents {
        "Refresh incidents"
    } else {
        "Refresh"
    };
    let refresh = {
        let submit = submit.clone();
        desk::pill(
            "usage-refresh".into(),
            refresh_label,
            Tone::Quiet,
            36.,
            colors,
            Rc::new(move || submit(Intent::Usage(Control::Refresh))),
        )
    };
    let stats = query.view == View::Stats;
    let range = (query.controls() || stats).then(|| {
        let ranges: [(&str, &str, Option<u64>); 4] = [
            ("all", "All time", None),
            ("1", "Today", Some(1)),
            ("7", "7 days", Some(7)),
            ("30", "30 days", Some(30)),
        ];
        desk::segmented(
            "usage-range",
            ranges
                .into_iter()
                .filter(|(_, _, days)| !stats || days.is_some())
                .map(|(key, label, days)| {
                    let submit = submit.clone();
                    let selected = if stats {
                        days == Some(query.stats_days())
                    } else {
                        query.custom.is_none() && query.days == days
                    };
                    let activate: Rc<dyn Fn(&mut App)> =
                        Rc::new(move |_| submit(Intent::Usage(Control::SetRange(days))));
                    (key, label.to_owned(), selected, activate)
                })
                .collect(),
            36.,
            colors,
        )
    });
    let custom_range =
        (query.custom.is_some()).then(|| desk::chip("Custom range", Tone::Primary, colors));
    let control = |id: &str,
                   label: &str,
                   active: Option<bool>,
                   action: Control,
                   submit: &Rc<dyn Fn(Intent)>| {
        view_button(id, label, active, action, submit, colors)
            .h(px(32.))
            .px_2()
            .rounded(px(6.))
            .border_b_0()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(rgb(colors.current_ink))
    };
    let controls = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .ml(px(-8.))
        .when(query.report_controls(), |controls| {
            let group = format!("Group by {}", query.group_key().unwrap_or("model"));
            controls.child(control("group", &group, None, Control::CycleGroup, &submit))
        })
        .when(query.sort_controls(), |controls| {
            let order = format!("Sort by {}", query.sort_key());
            controls
                .child(control("sort", &order, None, Control::CycleSort, &submit))
                .child(control(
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
            controls.child(control(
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
                controls.child(control(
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
            |controls| controls.child(control("next", "Next page", None, Control::Next, &submit)),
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
    let mut incident_forms = None;
    if query.view == View::Incidents {
        let report_fields = incident_report_fields(state, &submit, window, cx);
        let (detail_fields, fields) = incident_detail_fields(state, &submit, window, cx);
        incident_fields = Some(fields);
        incident_forms = Some(
            div()
                .id("usage-incident-filters")
                .debug_selector(|| "usage-incident-filters".into())
                .flex()
                .flex_col()
                .gap_2()
                .child(report_fields)
                .child(detail_fields),
        );
    } else if query.controls() {
        filters = filters.child(editor(
            "From..To",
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
        .gap_4()
        .pb_6();
    if query.view == View::Overview {
        let evidence = match report {
            Some(report) => &report.features,
            None if matches!(state.usage, Read::Loading) => &Read::Loading,
            None => &Read::Unavailable,
        };
        body = body.child(features::panel(
            evidence,
            revision.is_none() || report.is_some_and(|r| r.freshness == Freshness::Stale),
            colors,
            width,
            window,
            cx,
        ));
    }
    if let Some(report) = report {
        if matches!(query.view, View::Prompts | View::Tasks) {
            body = body.child(
                div()
                    .font_family(MONO)
                    .text_size(px(12.))
                    .text_color(rgb(colors.secondary_ink))
                    .child("Based on retained request records."),
            );
        }
        if query.view == View::Usage {
            let (quota_note, quota_value) =
                match crate::view::displayable(&state.backend_settings, &state.connection) {
                    Some(settings) => match &settings.quota_refresh {
                        Read::Ready(interval) => {
                            (Some(interval.status_label().to_owned()), interval.label())
                        }
                        Read::Loading => (Some("Loading from runtime".into()), "Loading".into()),
                        Read::Failed(_) => (
                            Some("Could not read from runtime".into()),
                            "Read failed".into(),
                        ),
                        Read::Unavailable => {
                            (Some("Not loaded from runtime".into()), "Not loaded".into())
                        }
                    },
                    None => match &state.backend_settings {
                        Read::Loading => (Some("Loading from runtime".into()), "Loading".into()),
                        Read::Failed(_) => (
                            Some("Could not read from runtime".into()),
                            "Read failed".into(),
                        ),
                        Read::Unavailable | Read::Ready(_) => {
                            (Some("Not loaded from runtime".into()), "Not loaded".into())
                        }
                    },
                };
            let providers = report
                .rows
                .iter()
                .filter(|row| row.quota.is_some())
                .count()
                .to_string();
            let limits_summary = ReportSummary {
                primary_caption: "Quota checks".into(),
                primary_value: quota_value,
                primary_note: quota_note,
                secondary_caption: "Providers".into(),
                secondary_value: providers,
                secondary_note: report
                    .summary
                    .as_ref()
                    .and_then(|summary| summary.secondary_note.clone()),
            };
            body = body
                .child(kpi_grid(&limits_summary, width, colors))
                .children(quota_cards(&report.rows, width, &submit, colors, animate))
                .child(limits_actions(&submit, colors));
        } else if let Some(summary) = &report.summary {
            body = body.child(if query.view == View::Incidents {
                kpi_grid(&incident_kpis(summary), width, colors)
            } else {
                kpi_grid(summary, width, colors)
            });
        }
        if supports_report_chart(query.view) {
            body = body.child(section_head("Activity", colors));
            if !report.bars.is_empty() {
                let metric_state = window.use_keyed_state(
                    SharedString::from(format!("usage-report-metric-{:?}", query.view)),
                    cx,
                    |_, _| ReportMetric::Tokens,
                );
                let current_metric = *metric_state.read(cx);
                let on_metric: SelectMetric = Rc::new(move |next, cx| {
                    metric_state.update(cx, |current, cx| {
                        *current = next;
                        cx.notify();
                    });
                });
                let selected_bar = window.use_keyed_state(
                    SharedString::from(format!("usage-report-selected-bar-{query:?}")),
                    cx,
                    |_, _| None,
                );
                body = body.child(report_chart(
                    ReportChart {
                        query,
                        bars: &report.bars,
                        providers: &report.providers,
                        metric: current_metric,
                        on_metric,
                        selected_bar,
                        revision,
                        projects,
                        submit: &submit,
                        colors,
                    },
                    cx,
                ));
            } else {
                body = body.child(empty_report_chart(
                    query.view,
                    report.freshness,
                    report.preparing,
                    colors,
                ));
            }
        }
        if let Some(status) = &report.status {
            body = body.child(
                div()
                    .id("usage-status")
                    .role(Role::Status)
                    .font_family(MONO)
                    .text_size(px(12.))
                    .text_color(rgb(colors.secondary_ink))
                    .child(safe_text(status)),
            );
        }
        if let Some((label, detail)) = shown_detail {
            let selection = selected_detail.clone();
            let drilldown_button = source_button(
                "usage",
                query.group_key(),
                &detail.key,
                revision,
                projects,
                &submit,
            );
            body = body.child(
                div()
                    .id("usage-retained-details")
                    .role(Role::Group)
                    .aria_label(report_row_label(
                        &format!("Usage details, {label}"),
                        &spoken_figures(&detail.lines),
                    ))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(colors.divider))
                    .bg(rgb(colors.sheet))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Usage details"),
                    )
                    .child(safe_text(label))
                    .children(detail.lines.iter().map(|line| div().child(safe_text(line))))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .children(drilldown_button)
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
                    ),
            );
        }
        if let Some(detail) = &report.accounting {
            body = body.child(
                div()
                    .id("usage-accounting-details")
                    .role(Role::Group)
                    .aria_label(report_row_label(
                        &detail.label,
                        detail
                            .detail
                            .as_ref()
                            .map_or(&detail.lines, |spoken| &spoken.lines),
                    ))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(colors.divider))
                    .bg(rgb(colors.sheet))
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
                    .gap_2()
                    .p_4()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(colors.divider))
                    .bg(rgb(colors.sheet))
                    .children(state.usage_retries.iter().map(|(part, note)| {
                        div()
                            .id(format!("usage-retry-{part}"))
                            .role(Role::Status)
                            .child(safe_text(note.as_deref().unwrap_or("Retrying…")))
                    }))
                    .children(report.incident_details.iter().map(|row| {
                        let recent = if row.label == "Recent incidents" {
                            report.recent_incidents.as_slice()
                        } else {
                            &[]
                        };
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(safe_text(&row.label)),
                            )
                            .children(row.lines.iter().enumerate().map(|(index, line)| {
                                let incident = recent.get(index);
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(safe_text(line))
                                    .children(incident.and_then(|incident| incident.absent))
                                    .children(
                                        incident.and_then(|incident| incident.retry.clone()).map(
                                            |target| {
                                                let submit = submit.clone();
                                                action_button(
                                                    format!(
                                                        "usage-retry-incident-{}",
                                                        target.request
                                                    ),
                                                    "Retry".into(),
                                                    format!("Retry review for {}", safe_text(line)),
                                                    None,
                                                    Rc::new(move || {
                                                        submit(Intent::Usage(
                                                            Control::RetryIncident(target.clone()),
                                                        ))
                                                    }),
                                                )
                                            },
                                        ),
                                    )
                            }))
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
        if query.view == View::Overview {
            let quotas = quota_cards(&report.rows, width, &submit, colors, animate);
            let selected_bar_state = window.use_keyed_state(
                SharedString::from("usage-ledger-selected-bar"),
                cx,
                |_, _| None::<usize>,
            );
            let selected_bar = *selected_bar_state.read(cx);
            let on_select_bar: SelectBar = Rc::new(move |next, cx| {
                selected_bar_state.update(cx, |current, cx| {
                    *current = if *current == next { None } else { next };
                    cx.notify();
                });
            });
            let ledger = ledger_card(LedgerCard {
                ledger: report.ledger.as_ref(),
                range: query.ledger_range,
                metric: query.ledger_metric,
                window_label: Some(query.period_label(now_ms())),
                selected_bar,
                on_select_bar: Some(on_select_bar),
                quotas_open: query.ledger_quotas_open,
                quotas,
                submit: &submit,
                animate,
                colors,
            });
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(section_head("Activity", colors))
                    .child(ledger),
            );
            let limits_submit = submit.clone();
            let incidents_submit = submit.clone();
            body = body.child(
                div()
                    .id("usage-overview-links")
                    .debug_selector(|| "usage-overview-links".into())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(desk::pill(
                        "usage-overview-view-limits".into(),
                        "View limits",
                        Tone::Quiet,
                        34.,
                        colors,
                        Rc::new(move || limits_submit(Intent::Usage(Control::Select(View::Usage)))),
                    ))
                    .child(desk::pill(
                        "usage-overview-view-incidents".into(),
                        "Model incidents",
                        Tone::Quiet,
                        34.,
                        colors,
                        Rc::new(move || {
                            incidents_submit(Intent::Usage(Control::Select(View::Incidents)))
                        }),
                    )),
            );
        }
        if let Some(section) = &report.recorded_consumption {
            body = body.child(
                div()
                    .id("usage-recorded-consumption")
                    .role(Role::Group)
                    .aria_label(safe_text(&section.label))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(colors.divider))
                    .bg(rgb(colors.sheet))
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
        if has_non_quota_rows {
            let breakdown_title = if query.view == View::Incidents {
                "Incident details"
            } else {
                "Breakdown"
            };
            body = body.child(
                section_head(breakdown_title, colors)
                    .id("usage-breakdown-head")
                    .debug_selector(|| "usage-breakdown-head".into()),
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
                            .binary_search_by_key(&index, |(row, _)| *row)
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
                            .flex()
                            .items_center()
                            .gap_2()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .line_height(px(16.))
                            .text_color(rgb(colors.tertiary_ink))
                            .child(safe_text(&row.label).to_uppercase())
                            .into_any_element()
                    };
                    let lines = &row.lines;
                    let links = match &row.accounting {
                        Some(crate::usage::AccountingTarget::Task { session }) => report
                            .task_links
                            .iter()
                            .find(|link| link.session == *session)
                            .zip(revision)
                            .map(|(link, revision)| {
                                task_link_buttons(index, link, revision, &submit)
                            }),
                        _ => None,
                    };
                    desk::sheet_card(colors)
                        .id(format!("usage-row-{index}"))
                        .role(Role::Group)
                        .aria_label(report_row_label(&row.label, &row.lines))
                        .gap_3()
                        .p_4()
                        .hover(move |style| style.shadow(desk::lifted(colors)))
                        .child(heading)
                        .when(!lines.is_empty(), |element| {
                            element.child(stat_grid(lines, f32::from(width) - 42., colors))
                        })
                        .children(links)
                }),
        );
        if !report.activity.is_empty() {
            body = body.child(activity_grid(&report.activity, colors));
        }
        if more_open && !matches!(query.view, View::Overview | View::Usage) {
            body = body.children(quota_cards(&report.rows, width, &submit, colors, animate));
        }
    } else {
        let label = match &state.usage {
            Read::Loading => "Reading the prepared usage report".into(),
            Read::Failed(error) => read_failure_label(error),
            _ => "Usage is not loaded. Use Refresh to read it.".into(),
        };
        body = body.child(div().id("usage-status").role(Role::Status).child(label));
        if matches!(query.view, View::Hourly | View::Monthly) {
            let loading = matches!(state.usage, Read::Loading);
            body = body
                .child(section_head("Activity", colors))
                .child(empty_report_chart(
                    query.view,
                    if loading {
                        Freshness::Loading
                    } else {
                        Freshness::Unavailable
                    },
                    loading,
                    colors,
                ));
        }
        if query.view == View::Overview {
            body = body.child(ledger_card(LedgerCard {
                ledger: None,
                range: query.ledger_range,
                metric: query.ledger_metric,
                window_label: Some(query.period_label(now_ms())),
                selected_bar: None,
                on_select_bar: None,
                quotas_open: query.ledger_quotas_open,
                quotas: None,
                submit: &submit,
                animate,
                colors,
            }));
        }
    }

    let (freshness, updating, saved) = match &state.usage {
        Read::Loading => (Freshness::Loading, false, None),
        Read::Failed(_) | Read::Unavailable => (Freshness::Unavailable, false, None),
        Read::Ready(data) if state.connection.revision() != Some(data.revision) => {
            (Freshness::Stale, false, Some(&data.value))
        }
        Read::Ready(data) => (
            data.value.freshness,
            data.value.preparing,
            Some(&data.value),
        ),
    };
    let freshness_label = saved.map_or_else(
        || freshness.label(updating),
        |report| report.freshness_label(freshness, updating),
    );
    let freshness = (
        freshness_label,
        match freshness {
            Freshness::Loading | Freshness::Partial | Freshness::Stale => colors.warning_graphic,
            Freshness::Unavailable => colors.danger_graphic,
            Freshness::Unknown | Freshness::Empty | Freshness::Snapshot(_) => colors.secondary_ink,
        },
    );
    let has_period_bar = range.is_some() || query.supports_period_nav() || custom_range.is_some();
    let head = div()
        .flex()
        .flex_col()
        .gap_2()
        .pb_3()
        .border_b_1()
        .border_color(rgb(colors.divider))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(desk::page_title(
                            "USAGE REPORTS",
                            query.view.title(),
                            colors,
                        ))
                        .when(more_open, |title| {
                            title.child(
                                div()
                                    .id("usage-view-description")
                                    .font_family(MONO)
                                    .text_size(px(12.))
                                    .text_color(rgb(colors.secondary_ink))
                                    .child(query.view.description()),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .id("usage-freshness")
                                .role(Role::Status)
                                .flex()
                                .items_center()
                                .gap_2()
                                .font_family(MONO)
                                .text_size(px(12.))
                                .text_color(rgb(colors.secondary_ink))
                                .child(desk::dot(freshness.1, 7.))
                                .child(freshness.0),
                        )
                        .when(more_open, |actions| {
                            actions
                                .child(desk::chip(&query.zone.label(), Tone::Quiet, colors))
                                .child(refresh)
                        })
                        .child(
                            desk::pill_with_context(
                                "usage-more".into(),
                                "⌘",
                                Tone::Quiet,
                                36.,
                                colors,
                                Rc::new(move |cx| {
                                    more.update(cx, |open, cx| {
                                        *open = !*open;
                                        cx.notify();
                                    });
                                }),
                            )
                            .aria_label("More"),
                        ),
                ),
        )
        .when(more_open && has_period_bar, |head| {
            head.child(
                div()
                    .id("usage-period-toolbar")
                    .debug_selector(|| "usage-period-toolbar".into())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .children(range)
                    .when(query.supports_period_nav(), |bar| {
                        bar.child(period_nav(query, &submit, colors))
                    })
                    .children(custom_range),
            )
        });
    let mut navigation = Some(navigation);
    if let Some(forms) = incident_forms.filter(|_| more_open) {
        body = body.child(forms);
    }
    let page = div()
        .scene_probe("usage-page")
        .id("usage-page")
        .role(Role::Group)
        .aria_label("Usage")
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .max_w(px(945.))
        .min_h_0()
        .gap_2()
        .pt_4()
        .child(head)
        .when(!rail && !host_rail, |page| page.children(navigation.take()))
        .when(more_open, |page| page.child(controls).child(filters))
        .when_some(state.usage_error.as_deref(), |panel, error| {
            panel.child(
                div()
                    .id("usage-filter-error")
                    .role(Role::Alert)
                    .text_color(rgb(colors.danger_ink))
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
        .child(body);
    div()
        .flex()
        .min_h_0()
        .min_w_0()
        .flex_1()
        .gap_4()
        .children(navigation.filter(|_| rail))
        .child(page.min_w_0())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn published_dashboard() -> (ycoding_schema::usage_dashboard::Ready, serde_json::Value) {
        read_publication("YCODING_TEST_USAGE_DASHBOARD")
    }

    fn read_publication(
        variable: &str,
    ) -> (ycoding_schema::usage_dashboard::Ready, serde_json::Value) {
        use ycoding_schema::{DomainDecode, usage_dashboard};

        let bytes = std::fs::read(std::env::var_os(variable).unwrap()).unwrap();
        let source = std::str::from_utf8(&bytes).unwrap();
        let usage_dashboard::Info::Ready(data) =
            usage_dashboard::Info::decode(&ycoding_schema::parse_json(source).unwrap()).unwrap()
        else {
            panic!("expected a published dashboard");
        };
        (*data, serde_json::from_str(source).unwrap())
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD and YCODING_TEST_EARLIER_DASHBOARD with the same revision"]
    fn usage_feature_receipt_rejects_an_earlier_publication_and_recovers() {
        let (current, dashboard) = published_dashboard();
        let (prior, earlier) = read_publication("YCODING_TEST_EARLIER_DASHBOARD");
        let latest = current
            .features
            .as_ref()
            .expect("current feature publication");
        let previous = prior
            .features
            .as_ref()
            .expect("earlier feature publication");
        assert_eq!(prior.revision, current.revision);
        assert_eq!(previous.as_of, prior.as_of);
        assert_eq!(latest.as_of, current.as_of);
        assert!(
            prior.as_of < current.as_of,
            "expected two distinct publication times"
        );

        let present =
            |value| crate::usage::present(&Default::default(), value, current.as_of.get() as u64);
        let first = present(&earlier);
        assert!(matches!(first.features, Read::Ready(report) if report.as_ref() == previous));
        let mut crossed = dashboard.clone();
        crossed["features"] = earlier["features"].clone();
        let refused = present(&crossed);
        assert!(
            matches!(&refused.features, Read::Failed(reason) if !reason.is_empty()),
            "an earlier feature asOf must be refused even when the Usage revision matches"
        );
        let recovered = present(&dashboard);
        assert!(
            matches!(recovered.features, Read::Ready(report) if report.as_ref() == latest),
            "the next matching feature publication must be readable"
        );
        assert!(recovered.ledger.is_some());
        assert_eq!(
            refused.ledger, recovered.ledger,
            "rejecting stale feature evidence must not discard Activity"
        );
    }

    struct Evidence(crate::usage::Report, &'static str);
    impl Render for Evidence {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let colors = crate::presentation::shell_palette(self.1, false);
            crate::gpui_view::begin_frame(colors, false);
            div().size_full().flex().flex_col().child(features::panel(
                &self.0.features,
                false,
                colors,
                window.viewport_size().width,
                window,
                cx,
            ))
        }
    }

    #[gpui::test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with a completed isolated learning.discovery cycle"]
    fn usage_feature_receipt_keeps_the_published_discovery_decision_without_live_promotion(
        cx: &mut gpui::TestAppContext,
    ) {
        let (data, dashboard) = published_dashboard();
        let evidence = data.features.as_ref().expect("feature evidence");
        let discovery = evidence
            .rows
            .iter()
            .find(|row| row.id.as_str() == Some("learning.discovery"))
            .expect("published discovery cycle");
        assert!(discovery.arms.is_none());
        let decision = discovery.receipt.as_str().unwrap();
        for field in [
            "Retained ",
            "; next ",
            "Isolated Git only.",
            "No live change.",
        ] {
            assert!(decision.contains(field), "missing {field}");
        }
        let report =
            crate::usage::present(&Default::default(), &dashboard, data.as_of.get() as u64);
        let Read::Ready(prepared) = &report.features else {
            panic!("Overview lost the published feature evidence");
        };
        let row = prepared.rows.iter().find(|r| r.id == discovery.id).unwrap();
        let lines = features::receipt(row, None);
        let spoken = report_row_label(row.label.as_str().unwrap(), &lines);
        let uncertainty = discovery.uncertainty.as_ref().unwrap().as_str().unwrap();
        assert_eq!(spoken.matches(decision).count(), 1);
        assert!(spoken.contains(uncertainty));
        assert!(spoken.contains("insufficient evidence · local paired · source check"));
        assert!(!spoken.contains("policy decisions are not reported"));
        assert!(!spoken.contains("improved") && !spoken.contains("promoted"));
        let ordinary = prepared
            .rows
            .iter()
            .find(|r| r.id.as_str() == Some("service.harness"))
            .unwrap();
        assert!(ordinary.arms.is_none());
        assert!(
            features::receipt(ordinary, None)
                .iter()
                .any(|line| line.contains("policy decisions are not reported"))
        );
        for theme in ["dark", "light"] {
            for (width, rem) in [(940., 16.), (480., 20.)] {
                let (_, screen) = cx.add_window_view(|window, _| {
                    window.set_rem_size(px(rem));
                    Evidence(report.clone(), theme)
                });
                screen.simulate_resize(gpui::size(px(width), px(1200.)));
                screen.run_until_parked();
                for control in [
                    "usage-features-toggle",
                    "usage-features-harness",
                    "usage-feature-learning.discovery",
                ] {
                    let button = screen
                        .debug_bounds(control)
                        .unwrap_or_else(|| panic!("missing {control}"));
                    assert!(button.left() >= px(0.) && button.right() <= px(width));
                    screen.simulate_click(button.center(), Default::default());
                    screen.run_until_parked();
                }
                assert!(
                    screen
                        .debug_bounds("usage-feature-service.recall")
                        .is_none()
                );
                let detail = "usage-feature-detail-learning.discovery";
                let receipt = screen
                    .debug_bounds(detail)
                    .expect("selected discovery receipt");
                assert!(receipt.left() >= px(0.) && receipt.right() <= px(width));
                assert!(receipt.bottom() <= px(1200.));
                let focus = screen.update(|window, cx| window.focused(cx).unwrap());
                screen.simulate_keystrokes("escape");
                assert!(screen.debug_bounds(detail).is_none());
                assert!(screen.update(|window, _| focus.is_focused(window)));
                screen.simulate_keystrokes("enter");
                assert_eq!(screen.debug_bounds(detail), Some(receipt));
            }
        }
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD from Core's empty Usage publication"]
    fn usage_feature_receipt_names_missing_reasoning_and_cache() {
        let (data, dashboard) = published_dashboard();
        let source = data
            .features
            .as_ref()
            .expect("prepared feature publication");
        assert!(!source.rows.is_empty() && source.rows.iter().all(|row| row.tokens.is_none()));
        assert!(
            source
                .rows
                .iter()
                .all(|row| row.cache_read_tokens.is_none() && row.cache_write_tokens.is_none())
        );
        let report =
            crate::usage::present(&Default::default(), &dashboard, data.as_of.get() as u64);
        let Read::Ready(prepared) = &report.features else {
            panic!("Overview lost the published feature evidence");
        };
        assert_eq!(prepared.as_ref(), source);
        for row in &prepared.rows {
            let lines = features::receipt(row, None);
            let spoken = report_row_label(row.label.as_str().unwrap(), &lines);
            for label in ["Reasoning", "Cache read", "Cache write"] {
                let fields = lines
                    .iter()
                    .flat_map(|line| line.split(" · "))
                    .filter(|field| field.starts_with(label))
                    .collect::<Vec<_>>();
                let expected = format!("{label} not reported");
                assert_eq!(
                    fields,
                    [expected.as_str()],
                    "{label} must explicitly report missing usage in the receipt"
                );
                assert!(
                    spoken.contains(&expected),
                    "spoken detail must include {label}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with independently reported cache counts and no full token report"]
    fn usage_feature_receipt_preserves_cache_without_token_totals() {
        let (data, dashboard) = published_dashboard();
        let evidence = data
            .features
            .as_ref()
            .expect("prepared feature publication");
        let report =
            crate::usage::present(&Default::default(), &dashboard, data.as_of.get() as u64);
        let Read::Ready(prepared) = &report.features else {
            panic!("Overview lost the published feature evidence");
        };
        assert_eq!(prepared.revision, evidence.revision);
        assert_eq!(prepared.as_of, evidence.as_of);
        let rows = dashboard["features"]["rows"].as_array().unwrap();
        assert!(
            rows.iter().any(|row| row.get("tokens").is_none()
                && (row["cacheReadTokens"].is_number() || row["cacheWriteTokens"].is_number())),
            "the publication must include cache evidence without a token object"
        );
        for source in rows.iter().filter(|row| row.get("tokens").is_none()) {
            let id = source["id"].as_str().unwrap();
            let row = prepared
                .rows
                .iter()
                .find(|row| row.id.as_str() == Some(id))
                .unwrap();
            assert!(row.tokens.is_none());
            let lines = features::receipt(row, None);
            let spoken = report_row_label(row.label.as_str().unwrap(), &lines);
            let fields = lines
                .iter()
                .flat_map(|line| line.split(" · "))
                .collect::<Vec<_>>();
            assert!(fields.contains(&"Reasoning not reported"));
            assert!(
                !fields
                    .iter()
                    .any(|field| field.starts_with("Reported tokens")
                        || field.starts_with("Input ")
                        || field.starts_with("Output ")
                        || field.starts_with("Hit ratio ")),
                "cache evidence alone must not create token totals or a hit ratio"
            );
            for (label, key, count) in [
                ("Cache read", "cacheReadTokens", row.cache_read_tokens),
                ("Cache write", "cacheWriteTokens", row.cache_write_tokens),
            ] {
                let published = source.get(key).map(|n| n.as_f64().unwrap());
                assert_eq!(
                    count.map(|n| n.get()),
                    published,
                    "Desktop lost {key} during decoding"
                );
                let expected = match published {
                    Some(0.) => format!("{label} 0 reported"),
                    Some(n) => format!("{label} ≥{n}"),
                    None => format!("{label} not reported"),
                };
                let prefix = format!("{label} ");
                let matching = fields
                    .iter()
                    .copied()
                    .filter(|field| field.starts_with(&prefix))
                    .collect::<Vec<_>>();
                assert_eq!(
                    matching,
                    [expected.as_str()],
                    "{label} must be independent of a full token report"
                );
                assert!(
                    spoken.contains(&expected),
                    "spoken detail must preserve {label}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD from a real sparse-token publication"]
    fn usage_feature_receipt_preserves_sparse_token_coverage() {
        let (data, dashboard) = published_dashboard();
        let evidence = data
            .features
            .as_ref()
            .expect("prepared feature publication");
        let report =
            crate::usage::present(&Default::default(), &dashboard, data.as_of.get() as u64);
        let Read::Ready(prepared) = &report.features else {
            panic!("Overview lost the published feature evidence");
        };
        assert_eq!(prepared.revision, evidence.revision);
        assert!(
            evidence.rows.iter().any(|row| {
                row.tokens.as_ref().is_some_and(|tokens| {
                    tokens.reasoning.get() == 0.
                        || (tokens.cache.read.get() == 0. && row.cache_read_tokens.is_none())
                        || (tokens.cache.write.get() == 0. && row.cache_write_tokens.is_none())
                })
            }),
            "the publication did not exercise a normalized token zero"
        );
        for row in &evidence.rows {
            let Some(tokens) = &row.tokens else { continue };
            let displayed = prepared
                .rows
                .iter()
                .find(|other| other.id == row.id)
                .unwrap();
            let lines = features::receipt(displayed, None);
            let spoken = report_row_label(displayed.label.as_str().unwrap(), &lines);
            let fields = lines
                .iter()
                .flat_map(|line| line.split(" · "))
                .collect::<Vec<_>>();
            for (label, value, independent) in [
                ("Reasoning", tokens.reasoning, None),
                ("Cache read", tokens.cache.read, row.cache_read_tokens),
                ("Cache write", tokens.cache.write, row.cache_write_tokens),
            ] {
                if independent.is_some_and(|n| n.get() == 0.) {
                    let zero = format!("{label} 0 reported");
                    assert!(
                        fields.contains(&zero.as_str()),
                        "{label} must preserve a measured zero"
                    );
                    assert!(spoken.contains(&zero));
                    assert!(!spoken.contains(&format!("{label} not reported")));
                    continue;
                }
                let value = independent.unwrap_or(value);
                let expected = if value.get() == 0. {
                    format!("{label} not reported")
                } else {
                    format!("{label} ≥{}", value.get())
                };
                assert!(
                    fields.contains(&expected.as_str()),
                    "{label} must distinguish an unreported field from a known lower bound"
                );
                assert!(spoken.contains(&expected));
                assert!(!spoken.contains(&format!("{label} 0 reported")));
            }
        }
    }

    #[gpui::test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD from Core's empty Usage publication"]
    fn usage_feature_comparison_reads_the_published_dashboard(cx: &mut gpui::TestAppContext) {
        let (data, dashboard) = published_dashboard();
        let evidence = data
            .features
            .as_ref()
            .expect("prepared feature publication");
        assert_eq!(evidence.status.as_str(), Some("no_observations"));
        assert_eq!(evidence.collection.as_str(), Some("undecided"));
        let report =
            crate::usage::present(&Default::default(), &dashboard, data.as_of.get() as u64);
        let Read::Ready(prepared) = &report.features else {
            panic!("Overview lost the published feature evidence");
        };
        assert_eq!(prepared.as_ref(), evidence);
        let harness = evidence
            .rows
            .iter()
            .find(|row| row.id.as_str() == Some("service.harness"))
            .unwrap();
        let lines = features::receipt(harness, None);
        assert!(
            lines
                .iter()
                .any(|line| line == harness.receipt.as_str().unwrap())
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Verified not reported"))
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.contains('$') || line.contains("0 of 0 verified"))
        );

        let available_at_900_by_820 = 820. - crate::presentation::tokens::STATUS_STRIP - 162.;
        for (theme, width, rem, filtered_height) in [
            ("dark", 612., 16., available_at_900_by_820),
            ("dark", 940., 16., 1200.),
            ("dark", 480., 20., 1200.),
            ("light", 940., 16., 1200.),
            ("light", 480., 20., 1200.),
            ("light", 612., 16., available_at_900_by_820),
        ] {
            let (page, screen) = cx.add_window_view(|window, _| {
                window.set_rem_size(px(rem));
                Evidence(report.clone(), theme)
            });
            screen.simulate_resize(gpui::size(px(width), px(1200.)));
            screen.run_until_parked();
            let click = |screen: &mut gpui::VisualTestContext, id| {
                let button = screen
                    .debug_bounds(id)
                    .unwrap_or_else(|| panic!("missing {id}"));
                assert!(button.left() >= px(0.) && button.right() <= px(width));
                screen.simulate_click(button.center(), Default::default());
                screen.run_until_parked();
            };
            assert!(
                screen
                    .debug_bounds("usage-features-no_observations")
                    .is_some()
            );
            click(screen, "usage-features-toggle");
            click(screen, "usage-feature-service.harness");
            let details = screen.debug_bounds("usage-feature-receipt").unwrap();
            let list = screen.debug_bounds("usage-feature-list").unwrap();
            assert!(details.right() <= px(width) && details.bottom() <= px(1200.));
            if width < 700. {
                assert!(details.top() >= list.bottom());
            } else {
                assert!(details.left() >= list.right());
            }
            screen.simulate_keystrokes("up");
            assert!(
                screen
                    .debug_bounds("usage-feature-detail-service.recall")
                    .is_some()
            );
            assert!(
                screen
                    .debug_bounds("usage-feature-detail-service.harness")
                    .is_none()
            );
            screen.simulate_keystrokes("down");
            assert!(
                screen
                    .debug_bounds("usage-feature-detail-service.harness")
                    .is_some()
            );
            assert_eq!(screen.debug_bounds("usage-feature-receipt"), Some(details));
            click(screen, "usage-features-sort");
            assert!(
                screen
                    .debug_bounds("usage-feature-detail-service.harness")
                    .is_some()
            );
            click(screen, "usage-features-harness");
            screen.simulate_resize(gpui::size(px(width), px(filtered_height)));
            screen.run_until_parked();
            assert!(
                screen
                    .debug_bounds("usage-feature-service.provider")
                    .is_none()
            );
            assert!(
                screen
                    .debug_bounds("usage-feature-service.recall")
                    .is_none()
            );
            assert!(
                screen
                    .debug_bounds("usage-feature-analytics.telemetry")
                    .is_none()
            );
            assert!(
                screen
                    .debug_bounds("usage-feature-detail-service.harness")
                    .is_some()
            );
            click(screen, "usage-feature-service.harness");
            let anchor = screen
                .debug_bounds("usage-feature-service.harness")
                .unwrap();
            let filtered = screen.debug_bounds("usage-feature-list").unwrap();
            let receipt = screen.debug_bounds("usage-feature-receipt").unwrap();
            assert!(anchor.top() >= filtered.top() && anchor.bottom() <= filtered.bottom());
            if width < 700. {
                assert!(
                    filtered.size.height <= anchor.size.height + px(8.),
                    "one Harness² row must not reserve unused slots: list {filtered:?}, row {anchor:?}"
                );
                assert!(receipt.top() >= filtered.bottom());
            } else {
                assert!(receipt.left() >= filtered.right());
            }
            assert!(
                receipt.size.height >= anchor.size.height
                    && receipt.bottom() <= px(filtered_height)
                    && receipt.left() >= px(0.)
                    && receipt.right() <= px(width),
                "the filtered receipt must fit above the status strip: {receipt:?} in {width} × {filtered_height}"
            );
            let focus = screen.update(|window, cx| window.focused(cx).unwrap());
            page.update(screen, |page, cx| {
                page.0 =
                    crate::usage::present(&Default::default(), &dashboard, data.as_of.get() as u64);
                cx.notify();
            });
            screen.run_until_parked();
            assert_eq!(
                screen.debug_bounds("usage-feature-service.harness"),
                Some(anchor)
            );
            assert_eq!(screen.debug_bounds("usage-feature-list"), Some(filtered));
            assert_eq!(screen.debug_bounds("usage-feature-receipt"), Some(receipt));
            assert!(screen.update(|window, _| focus.is_focused(window)));
            screen.simulate_event(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("escape").unwrap(),
                is_held: true,
                prefer_character_input: false,
            });
            assert!(screen.debug_bounds("usage-feature-receipt").is_some());
            screen.simulate_keystrokes("escape");
            assert!(screen.debug_bounds("usage-feature-receipt").is_none());
            assert!(screen.update(|window, _| focus.is_focused(window)));
            screen.simulate_keystrokes("enter");
            assert!(
                screen
                    .debug_bounds("usage-feature-detail-service.harness")
                    .is_some()
            );
            click(screen, "usage-features-close");
            assert!(screen.debug_bounds("usage-feature-receipt").is_none());
            assert!(screen.update(|window, _| focus.is_focused(window)));
            click(screen, "usage-feature-service.harness");
            assert_eq!(screen.debug_bounds("usage-feature-receipt"), Some(receipt));
            click(screen, "usage-feature-receipt");
            let reader = screen.update(|window, cx| window.focused(cx).unwrap());
            assert!(!screen.update(|window, _| focus.is_focused(window)));
            screen.simulate_keystrokes("pagedown");
            assert!(screen.update(|window, _| reader.is_focused(window)));
            assert_eq!(
                screen.debug_bounds("usage-feature-service.harness"),
                Some(anchor)
            );
            screen.simulate_keystrokes("escape");
            assert!(screen.debug_bounds("usage-feature-receipt").is_none());
            assert!(screen.update(|window, _| focus.is_focused(window)));
            click(screen, "usage-features-filters");
            assert!(
                screen
                    .debug_bounds("usage-features-Feature revision")
                    .is_some()
            );
            assert!(screen.debug_bounds("usage-features-Build").is_none());
            click(screen, "usage-features-Evidence");
            assert!(
                screen
                    .debug_bounds("usage-feature-service.harness")
                    .is_none()
            );
            assert!(screen.debug_bounds("usage-feature-receipt").is_none());
            click(screen, "usage-features-clear");
            assert!(
                screen
                    .debug_bounds("usage-feature-service.provider")
                    .is_some()
            );
            assert!(
                screen
                    .debug_bounds("usage-feature-service.harness")
                    .is_some()
            );
            click(screen, "usage-features-toggle");
            assert!(screen.debug_bounds("usage-feature-list").is_none());
        }
    }

    #[test]
    fn usage_stat_captions_distinguish_counts_from_cost() {
        assert_eq!(stat_split("1"), Some(("Count", "1")));
        assert_eq!(stat_split("$0.25"), Some(("Cost", "$0.25")));
    }

    #[test]
    fn a_failed_usage_read_names_its_cause_and_the_next_action() {
        assert_eq!(
            read_failure_label("Machine did not answer in 10 s."),
            "Could not read Usage: Machine did not answer in 10 s. Use Refresh to retry."
        );
        assert_eq!(
            read_failure_label(""),
            "Could not read Usage. Use Refresh to retry."
        );
    }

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
                        &(Rc::new(|_| {}) as Rc<dyn Fn(Intent)>),
                        crate::presentation::shell_palette("light", false),
                        false,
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
                    false,
                ))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Quotas);
        let track = cx.debug_bounds("usage-quota-track-0").unwrap();
        let fill = cx.debug_bounds("usage-quota-fill-0").unwrap();
        assert_eq!(track.size.width, px(200.));
        assert!((f32::from(fill.size.width) - 80.).abs() < 1.);
        assert!(cx.debug_bounds("usage-quota-left-1").is_some());
        assert!(cx.debug_bounds("usage-quota-track-1").is_none());
        assert!(cx.debug_bounds("usage-quota-fill-1").is_none());
    }

    #[test]
    fn a_quota_window_reads_as_what_is_left_and_never_invents_a_limit() {
        assert_eq!(quota_left(Some(27.)), "73% left");
        assert_eq!(quota_left(Some(130.)), "0% left \u{b7} Danger");
        assert_eq!(quota_left(None), "Provider sent no percentage");
    }

    #[test]
    fn model_incidents_show_recovered_as_not_reported_beside_the_count() {
        let shown = incident_kpis(&ReportSummary {
            primary_caption: "Model incidents".into(),
            primary_value: "4".into(),
            primary_note: None,
            secondary_caption: "Showing".into(),
            secondary_value: "4".into(),
            secondary_note: None,
        });
        assert_eq!(shown.primary_value, "4");
        assert_eq!(shown.secondary_caption, "Recovered");
        assert_eq!(shown.secondary_value, "No recovery data yet");
    }

    #[gpui::test]
    fn ledger_cost_mode_omits_token_split_and_tokens_mode_renders_stacked_bars(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Card(LedgerMetric);
        impl Render for Card {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let ledger = Ledger {
                    steps: Some(2),
                    tokens: Some("100k input · 20k output".into()),
                    cost: Spend::Incomplete(0.),
                    coverage: None,
                    days: vec![crate::usage::SpendDay {
                        date: "2026-12-19".into(),
                        weekday: "Sat",
                        spend: Some(Spend::Unreported),
                        input_tokens: Some(100_000),
                        output_tokens: Some(20_000),
                        bounds: Default::default(),
                    }],
                    models: vec![],
                };
                div().w(px(800.)).child(ledger_card(LedgerCard {
                    ledger: Some(&ledger),
                    range: LedgerRange::Days7,
                    metric: self.0,
                    window_label: None,
                    selected_bar: Some(0),
                    on_select_bar: None,
                    quotas_open: false,
                    quotas: None,
                    submit: &(Rc::new(|_| {}) as Rc<dyn Fn(Intent)>),
                    animate: false,
                    colors: crate::presentation::shell_palette("dark", false),
                }))
            }
        }
        let (_, cost_cx) = cx.add_window_view(|_, _| Card(LedgerMetric::Cost));
        assert!(cost_cx.debug_bounds("usage-day-fill-0").is_none());
        assert!(cost_cx.debug_bounds("usage-day-out-0").is_none());
        assert!(cost_cx.debug_bounds("usage-ledger-detail").is_some());

        let (_, token_cx) = cx.add_window_view(|_, _| Card(LedgerMetric::Tokens));
        assert!(token_cx.debug_bounds("usage-day-fill-0").is_some());
        assert!(token_cx.debug_bounds("usage-day-out-0").is_some());
    }

    #[gpui::test]
    fn ledger_loading_state_shows_status_instead_of_empty_day_tracks(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Loading;
        impl Render for Loading {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().w(px(800.)).child(ledger_card(LedgerCard {
                    ledger: None,
                    range: LedgerRange::Days7,
                    metric: LedgerMetric::Tokens,
                    window_label: None,
                    selected_bar: None,
                    on_select_bar: None,
                    quotas_open: false,
                    quotas: None,
                    submit: &(Rc::new(|_| {}) as Rc<dyn Fn(Intent)>),
                    animate: false,
                    colors: crate::presentation::shell_palette("dark", false),
                }))
            }
        }
        let (_, cx) = cx.add_window_view(|_, _| Loading);
        assert!(cx.debug_bounds("usage-ledger-loading").is_some());
        assert!(cx.debug_bounds("usage-day-track-0").is_none());
    }

    #[gpui::test]
    fn report_views_render_v3_kpi_cards_interactive_chart_and_period_navigation(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::Report;

        struct ModelsPage {
            state: State,
            actions: Rc<RefCell<Vec<Intent>>>,
        }

        impl Render for ModelsPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let actions = self.actions.clone();
                div()
                    .w(px(1000.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(move |intent| actions.borrow_mut().push(intent)),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let actions = Rc::new(RefCell::new(Vec::new()));
        let observe = actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Models;
            state.usage_query.days = Some(7);
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 2,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 2,
                value: Report {
                    summary: Some(ReportSummary {
                        primary_caption: "Top model".into(),
                        primary_value: "GPT-5".into(),
                        primary_note: Some("$4.25 recorded · 4 of 6 priced".into()),
                        secondary_caption: "Models".into(),
                        secondary_value: "2".into(),
                        secondary_note: None,
                    }),
                    bars: vec![
                        ReportBar {
                            label: "GPT-5".into(),
                            input_tokens: 80_000,
                            output_tokens: 20_000,
                            bounds: Default::default(),
                            total_tokens: 100_000,
                            tokens_reported: true,
                            cost: Spend::Priced(4.25),
                            requests: 4,
                            key: Some("openai/gpt-5".into()),
                            workspace: None,
                            session_id: None,
                        },
                        ReportBar {
                            label: "Llama".into(),
                            input_tokens: 40_000,
                            output_tokens: 10_000,
                            bounds: Default::default(),
                            total_tokens: 50_000,
                            tokens_reported: true,
                            cost: Spend::Incomplete(0.0),
                            requests: 2,
                            key: Some("local/llama".into()),
                            workspace: None,
                            session_id: None,
                        },
                    ],
                    ..Default::default()
                },
            });
            ModelsPage {
                state,
                actions: observe,
            }
        });
        assert!(cx.debug_bounds("usage-kpi-grid").is_some());
        assert!(cx.debug_bounds("usage-report-chart").is_some());
        assert!(cx.debug_bounds("usage-report-metric").is_some());
        let more = cx.debug_bounds("usage-more").expect("More button");
        cx.simulate_click(more.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        let prev = cx
            .debug_bounds("usage-period-prev")
            .expect("period prev button");
        cx.simulate_click(prev.center(), Default::default());
        assert_eq!(
            *actions.borrow(),
            vec![Intent::Usage(Control::ShiftPeriod(-1))]
        );
    }

    #[test]
    fn the_usage_rail_names_the_limits_report_provider_limits() {
        assert_eq!(rail_label(View::Usage), "Provider limits");
        assert_eq!(rail_label(View::Incidents), "Incidents");
    }

    #[gpui::test]
    fn a_recent_incident_with_a_retry_draws_a_button_that_sends_it(cx: &mut gpui::TestAppContext) {
        use crate::usage::{IncidentRetry, RecentIncident, Report, Row};

        struct IncidentsPage(State, Rc<RefCell<Vec<Intent>>>);

        impl Render for IncidentsPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let sent = self.1.clone();
                div()
                    .w(px(1000.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.0,
                        Rc::new(move |intent| sent.borrow_mut().push(intent)),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let target = IncidentRetry {
            session: "ses_owner".into(),
            request: "grd_waiting".into(),
        };
        let sent = Rc::new(RefCell::new(Vec::new()));
        let (listed, record) = (target.clone(), sent.clone());
        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Incidents;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 3,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 3,
                value: Report {
                    incident_details: vec![Row {
                        label: "Recent incidents".into(),
                        lines: vec!["Kind guardrail-escalated".into()],
                        incident: None,
                        accounting: None,
                        detail: None,
                        quota: None,
                    }],
                    recent_incidents: vec![RecentIncident {
                        retry: Some(listed),
                        absent: None,
                    }],
                    ..Default::default()
                },
            });
            IncidentsPage(state, record)
        });
        let retry = cx
            .debug_bounds("usage-retry-incident-grd_waiting")
            .expect("retry button");
        cx.simulate_click(retry.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(matches!(
            sent.borrow().as_slice(),
            [Intent::Usage(Control::RetryIncident(clicked))] if *clicked == target
        ));
    }

    #[gpui::test]
    fn model_incidents_lists_the_incidents_before_its_filter_forms(cx: &mut gpui::TestAppContext) {
        use crate::usage::{Report, Row};

        struct IncidentsPage(State);

        impl Render for IncidentsPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .w(px(1000.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.0,
                        Rc::new(|_| {}),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Incidents;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 3,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 3,
                value: Report {
                    rows: vec![Row {
                        label: "OpenAI/synthetic".into(),
                        lines: vec!["1 rejected".into()],
                        incident: None,
                        accounting: None,
                        detail: None,
                        quota: None,
                    }],
                    ..Default::default()
                },
            });
            IncidentsPage(state)
        });
        let more = cx.debug_bounds("usage-more").expect("More button");
        cx.simulate_click(more.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        let list = cx
            .debug_bounds("usage-breakdown-head")
            .expect("incident list heading");
        let forms = cx
            .debug_bounds("usage-incident-filters")
            .expect("incident filter forms");
        assert!(forms.origin.y > list.origin.y);
    }

    #[gpui::test]
    fn provider_limits_view_renders_quota_checks_kpi_and_refresh_actions(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::{QuotaProvider, Report, Row};

        struct LimitsPage {
            state: State,
            actions: Rc<RefCell<Vec<Intent>>>,
        }

        impl Render for LimitsPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let actions = self.actions.clone();
                div()
                    .w(px(1000.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(move |intent| actions.borrow_mut().push(intent)),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let actions = Rc::new(RefCell::new(Vec::new()));
        let observe = actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Usage;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 3,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 3,
                value: Report {
                    summary: Some(ReportSummary {
                        primary_caption: "Quota checks".into(),
                        primary_value: "Unavailable".into(),
                        primary_note: None,
                        secondary_caption: "Providers".into(),
                        secondary_value: "1".into(),
                        secondary_note: None,
                    }),
                    rows: vec![Row {
                        label: "OpenAI".into(),
                        lines: vec![],
                        incident: None,
                        accounting: None,
                        detail: None,
                        quota: Some(QuotaProvider {
                            account: Some("Pro".into()),
                            status: Some("available".into()),
                            windows: vec![QuotaWindow {
                                label: "5 hours".into(),
                                group: None,
                                details: vec!["42%".into(), "Resets in 2h".into()],
                                percent: Some(42.0),
                            }],
                        }),
                    }],
                    ..Default::default()
                },
            });
            LimitsPage {
                state,
                actions: observe,
            }
        });
        assert!(cx.debug_bounds("usage-kpi-grid").is_some());
        assert!(cx.debug_bounds("usage-limits-refresh").is_some());
        let interval = cx
            .debug_bounds("usage-limits-interval")
            .expect("refresh interval button");
        cx.simulate_click(interval.center(), Default::default());
        assert_eq!(
            *actions.borrow(),
            vec![Intent::Show(crate::ui::Page::Settings)]
        );
    }

    #[gpui::test]
    fn usage_task_rows_open_the_task_and_its_owner(cx: &mut gpui::TestAppContext) {
        use crate::usage::{AccountingTarget, Report, Row, TaskLink};

        struct DrillPage {
            state: State,
            actions: Rc<RefCell<Vec<Intent>>>,
        }

        impl Render for DrillPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let actions = self.actions.clone();
                div()
                    .w(px(1000.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(move |intent| actions.borrow_mut().push(intent)),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let actions = Rc::new(RefCell::new(Vec::new()));
        let observe = actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Tasks;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 4,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 4,
                value: Report {
                    rows: vec![Row {
                        label: "Target".into(),
                        lines: vec!["Owner: Release run".into()],
                        incident: None,
                        quota: None,
                        accounting: Some(AccountingTarget::Task {
                            session: "ses_task".into(),
                        }),
                        detail: None,
                    }],
                    task_links: vec![TaskLink {
                        session: "ses_task".into(),
                        owner: Some("ses_owner".into()),
                    }],
                    ..Default::default()
                },
            });
            DrillPage {
                state,
                actions: observe,
            }
        });
        for selector in ["usage-task-link-0", "usage-owner-link-0"] {
            let link = cx.debug_bounds(selector).expect("task row link");
            cx.simulate_click(link.center(), Default::default());
        }
        assert_eq!(
            *actions.borrow(),
            ["ses_task", "ses_owner"].map(|session_id| Intent::SelectSession {
                revision: 4,
                session_id: session_id.into(),
            })
        );
    }

    #[gpui::test]
    fn session_and_project_retained_details_expose_direct_drilldown_actions(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::{Report, Row, RowDetail};

        struct DrillPage {
            state: State,
            actions: Rc<RefCell<Vec<Intent>>>,
        }

        impl Render for DrillPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let actions = self.actions.clone();
                div()
                    .w(px(1000.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(move |intent| actions.borrow_mut().push(intent)),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        for (view, key, selector, expected) in [
            (
                View::Sessions,
                "ses_target",
                "usage-open-session",
                Intent::SelectSession {
                    revision: 4,
                    session_id: "ses_target".into(),
                },
            ),
            (
                View::Projects,
                "/tmp/proj-alpha",
                "usage-open-project",
                Intent::Show(crate::ui::Page::Projects),
            ),
        ] {
            let actions = Rc::new(RefCell::new(Vec::new()));
            let observe = actions.clone();
            let (_, cx) = cx.add_window_view(move |_, _| {
                let mut state = State {
                    page: crate::ui::Page::Usage,
                    ..Default::default()
                };
                state.usage_query.view = view;
                state.connection.phase = crate::ui::ConnectionPhase::Ready {
                    revision: 4,
                    version: "synthetic".into(),
                    pid: 1,
                };
                state.usage = Read::Ready(crate::ui::AtRevision {
                    revision: 4,
                    value: Report {
                        rows: vec![Row {
                            label: "Target".into(),
                            lines: vec![],
                            incident: None,
                            quota: None,
                            accounting: None,
                            detail: Some(RowDetail {
                                key: key.into(),
                                lines: vec!["Cost $1.00".into()],
                            }),
                        }],
                        ..Default::default()
                    },
                });
                DrillPage {
                    state,
                    actions: observe,
                }
            });
            let row = cx.debug_bounds("usage-retained-details-0").unwrap();
            cx.simulate_click(row.center(), Default::default());
            assert!(actions.borrow().is_empty());
            let open = cx.debug_bounds(selector).expect("drilldown action button");
            cx.simulate_click(open.center(), Default::default());
            assert_eq!(*actions.borrow(), vec![expected]);
        }
    }

    #[test]
    fn a_long_summary_value_shrinks_until_it_fits_the_narrowest_two_column_card() {
        for value in [
            "$213.32",
            "$4.86 recorded",
            "No recovery data yet",
            "openai/gpt-5.4-codex",
        ] {
            let size = super::kpi_value_size(value);
            assert!(
                size * 0.6 * value.chars().count() as f32 <= super::KPI_TEXT_TRACK,
                "{value} at {size}"
            );
        }
        assert_eq!(super::kpi_value_size("$213.32"), 36.);
    }

    #[gpui::test]
    fn provider_limits_counts_the_listed_providers_and_keeps_actions_below_them(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::{QuotaProvider, Report, Row};

        struct LimitsPage(State);
        impl Render for LimitsPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .w(px(700.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.0,
                        Rc::new(|_| {}),
                        crate::presentation::shell_palette("dark", false),
                        px(662.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Usage;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 2,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 2,
                value: Report {
                    summary: Some(ReportSummary {
                        primary_caption: "Quota checks".into(),
                        primary_value: "Not loaded".into(),
                        primary_note: None,
                        secondary_caption: "Providers".into(),
                        secondary_value: "0".into(),
                        secondary_note: None,
                    }),
                    rows: vec![Row {
                        label: "OpenAI".into(),
                        lines: vec![],
                        incident: None,
                        accounting: None,
                        detail: None,
                        quota: Some(QuotaProvider {
                            account: None,
                            status: None,
                            windows: vec![],
                        }),
                    }],
                    ..Default::default()
                },
            });
            LimitsPage(state)
        });
        let card = cx.debug_bounds("usage-quota-card-0").unwrap();
        let actions = cx.debug_bounds("usage-limits-actions").unwrap();
        assert!(
            actions.top() >= card.bottom(),
            "actions follow the providers"
        );
    }

    #[gpui::test]
    fn overview_renders_top_kpi_grid_and_v3_limits_and_incidents_links(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::Report;

        struct OverviewPage {
            state: State,
            actions: Rc<RefCell<Vec<Intent>>>,
        }

        impl Render for OverviewPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let actions = self.actions.clone();
                div()
                    .w(px(1000.))
                    .h(px(1200.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(move |intent| actions.borrow_mut().push(intent)),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let actions = Rc::new(RefCell::new(Vec::new()));
        let observe = actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Overview;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 5,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 5,
                value: Report {
                    summary: Some(ReportSummary {
                        primary_caption: "Total spend".into(),
                        primary_value: "$213.32".into(),
                        primary_note: None,
                        secondary_caption: "Recorded steps".into(),
                        secondary_value: "4,653".into(),
                        secondary_note: None,
                    }),
                    ledger: Some(Ledger {
                        steps: Some(4653),
                        tokens: Some("1.3M input · 420k output".into()),
                        cost: Spend::Priced(213.32),
                        coverage: None,
                        days: vec![],
                        models: vec![],
                    }),
                    ..Default::default()
                },
            });
            OverviewPage {
                state,
                actions: observe,
            }
        });
        assert!(cx.debug_bounds("usage-kpi-grid").is_some());
        let limits = cx
            .debug_bounds("usage-overview-view-limits")
            .expect("View limits button on Overview");
        cx.simulate_click(limits.center(), Default::default());
        let incidents = cx
            .debug_bounds("usage-overview-view-incidents")
            .expect("Model incidents button on Overview");
        cx.simulate_click(incidents.center(), Default::default());
        assert_eq!(
            *actions.borrow(),
            vec![
                Intent::Usage(Control::Select(View::Usage)),
                Intent::Usage(Control::Select(View::Incidents)),
            ]
        );
    }

    #[gpui::test]
    fn report_chart_selects_latest_bar_by_default_and_matches_v3_plot_height(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::{Report, Row};

        struct ChartPage {
            state: State,
        }

        impl Render for ChartPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .w(px(1000.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(|_| {}),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Models;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 6,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 6,
                value: Report {
                    bars: vec![
                        ReportBar {
                            label: "Gemini".into(),
                            input_tokens: 800_000,
                            output_tokens: 200_000,
                            bounds: Default::default(),
                            total_tokens: 1_000_000,
                            tokens_reported: true,
                            cost: Spend::Priced(12.50),
                            requests: 14,
                            key: Some("google/gemini".into()),
                            workspace: None,
                            session_id: None,
                        },
                        ReportBar {
                            label: "OpenAI".into(),
                            input_tokens: 400_000,
                            output_tokens: 100_000,
                            bounds: Default::default(),
                            total_tokens: 500_000,
                            tokens_reported: true,
                            cost: Spend::Priced(6.25),
                            requests: 7,
                            key: Some("openai/gpt".into()),
                            workspace: None,
                            session_id: None,
                        },
                    ],
                    rows: vec![Row {
                        label: "Gemini".into(),
                        lines: vec!["1M tokens".into()],
                        incident: None,
                        quota: None,
                        accounting: None,
                        detail: None,
                    }],
                    ..Default::default()
                },
            });
            ChartPage { state }
        });
        assert!(cx.debug_bounds("usage-report-chart-detail").is_some());
        let bar = cx
            .debug_bounds("usage-report-bar-0")
            .expect("first report bar");
        assert!(
            bar.size.height >= px(160.),
            "v3 chart bar column should match 188px plot scale, got {:?}",
            bar.size.height
        );
        assert!(cx.debug_bounds("usage-breakdown-head").is_some());
    }

    #[gpui::test]
    fn revamp_usage_chart_heading_tracks_the_selected_period_and_zone(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::{gpui_view::spoken_log, usage::Report};

        struct PeriodPage(State);

        impl Render for PeriodPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                spoken_log::take();
                div().size_full().flex().flex_col().child(render(
                    &self.0,
                    Rc::new(|_| panic!("reading the period must not dispatch an action")),
                    crate::presentation::shell_palette("dark", false),
                    window.viewport_size().width,
                    false,
                    window,
                    cx,
                ))
            }
        }

        let (page, screen) = cx.add_window_view(|_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 7,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage_query.view = View::Hourly;
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 7,
                value: Report {
                    bars: vec![ReportBar {
                        label: "2024-02-29T08:00 UTC".into(),
                        input_tokens: 10,
                        output_tokens: 2,
                        total_tokens: 12,
                        tokens_reported: true,
                        bounds: Default::default(),
                        cost: Spend::Unreported,
                        requests: 1,
                        key: Some("2024-02-29T08:00:00.000Z".into()),
                        workspace: None,
                        session_id: None,
                    }],
                    ..Default::default()
                },
            });
            PeriodPage(state)
        });
        screen.simulate_resize(gpui::size(px(950.), px(816.)));
        for (control, expected) in [
            (Control::SetRange(None), "All time · UTC"),
            (Control::SetRange(Some(1)), "Today · UTC"),
            (Control::SetRange(Some(7)), "Last 7 days · UTC"),
            (Control::Select(View::Monthly), "Last 7 days · UTC"),
            (Control::SetRange(Some(30)), "Last 30 days · UTC"),
            (
                Control::CustomRange("2024-02-29..2024-03-02".into()),
                "2024-02-29 – 2024-03-01 UTC",
            ),
            (Control::Select(View::Hourly), "2024-02-29 – 2024-03-01 UTC"),
            (Control::Select(View::Models), "Activity"),
        ] {
            page.update(screen, |page, cx| {
                page.0.usage_query.change(control, None).unwrap();
                cx.notify();
            });
            screen.run_until_parked();
            assert!(screen.debug_bounds("usage-report-chart").is_some());
            let headings = spoken_log::names()
                .into_iter()
                .filter(|heading| heading.contains(" · max "))
                .collect::<Vec<_>>();
            assert_eq!(headings, [format!("{expected} · max 100 tokens")]);
        }
    }

    #[gpui::test]
    fn header_range_and_period_nav_do_not_overlap_on_monthly_or_narrow_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::Report;

        struct MonthlyPage {
            state: State,
            width: gpui::Pixels,
        }

        impl Render for MonthlyPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .w(self.width)
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(|_| {}),
                        crate::presentation::shell_palette("dark", false),
                        self.width,
                        false,
                        window,
                        cx,
                    ))
            }
        }

        for width in [px(960.), px(640.)] {
            let (_, cx) = cx.add_window_view(move |_, _| {
                let mut state = State {
                    page: crate::ui::Page::Usage,
                    ..Default::default()
                };
                state.usage_query.view = View::Monthly;
                state.usage_query.days = Some(30);
                state.connection.phase = crate::ui::ConnectionPhase::Ready {
                    revision: 7,
                    version: "synthetic".into(),
                    pid: 1,
                };
                state.usage = Read::Ready(crate::ui::AtRevision {
                    revision: 7,
                    value: Report::default(),
                });
                MonthlyPage { state, width }
            });
            let more = cx.debug_bounds("usage-more").expect("More button");
            cx.simulate_click(more.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            let range_30 = cx
                .debug_bounds("usage-range-30")
                .expect("30 days range button");
            let period = cx
                .debug_bounds("usage-period-nav")
                .expect("period navigation group");
            assert!(
                period.left() >= range_30.right() || period.top() >= range_30.bottom(),
                "range and period nav overlapped at {width:?}: range={range_30:?}, period={period:?}"
            );
        }
    }

    #[gpui::test]
    fn provider_limits_uses_v3_quota_track_height(cx: &mut gpui::TestAppContext) {
        use crate::usage::{QuotaProvider, Report, Row};

        struct LimitsTrackPage {
            state: State,
        }

        impl Render for LimitsTrackPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .w(px(1000.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(|_| {}),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Usage;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 8,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 8,
                value: Report {
                    rows: vec![Row {
                        label: "OpenAI".into(),
                        lines: vec![],
                        incident: None,
                        accounting: None,
                        detail: None,
                        quota: Some(QuotaProvider {
                            account: Some("Pro".into()),
                            status: Some("available".into()),
                            windows: vec![QuotaWindow {
                                label: "5 hours".into(),
                                group: None,
                                details: vec!["Resets in 2h 12m".into()],
                                percent: Some(27.0),
                            }],
                        }),
                    }],
                    ..Default::default()
                },
            });
            LimitsTrackPage { state }
        });
        let track = cx
            .debug_bounds("usage-quota-track-0")
            .expect("quota progress track");
        assert_eq!(track.size.height, px(7.));
    }

    #[gpui::test]
    fn calendar_reports_keep_loading_distinct_from_zero_and_render_the_period_provider_legend(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::present;
        use serde_json::json;
        struct Calendar(State, f32, &'static str);
        impl Render for Calendar {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .w(px(self.1))
                    .h(px(816.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.0,
                        Rc::new(|_| {}),
                        crate::presentation::shell_palette(self.2, false),
                        px(self.1),
                        false,
                        window,
                        cx,
                    ))
            }
        }
        for (width, theme) in [(950., "light"), (1363., "dark")] {
            let (page, cx) = cx.add_window_view(move |_, _| {
                let mut state = State {
                    page: crate::ui::Page::Usage,
                    ..Default::default()
                };
                state.connection.phase = crate::ui::ConnectionPhase::Ready {
                    revision: 9,
                    version: "local".into(),
                    pid: 1,
                };
                state.usage_query.view = View::Monthly;
                state.usage = Read::Ready(crate::ui::AtRevision {
                    revision: 9,
                    value: present(
                        &state.usage_query,
                        &json!({"status":"ready","asOf":10,"revision":"r1"}),
                        10,
                    ),
                });
                Calendar(state, width, theme)
            });
            assert!(cx.debug_bounds("usage-report-chart-pending").is_some());
            assert!(cx.debug_bounds("usage-report-bar-0").is_none());
            assert!(cx.debug_bounds("usage-report-providers").is_none());
            let data = json!({"status":"ready","asOf":20,"revision":"r2",
                "breakdown":{"scope":"backend","group":"month","total":{"logical":7},"rowCount":2,
                    "rows":[{"key":"2026-10","label":"2026-10","logical":3},{"key":"2026-11","label":"2026-11","logical":4}]},
                "monthly":{"scope":"backend","group":"provider","total":{"logical":7},"rowCount":3,
                    "rows":[{"key":"alpha","label":"alpha","dimensions":{"group":"provider","providerID":"alpha"},"logical":4},
                        {"key":"beta","label":"beta","dimensions":{"group":"provider","providerID":"beta"},"logical":2},
                        {"key":"other","label":"other","dimensions":{"group":"provider","providerID":"other"},"logical":1}]}});
            for scope in ["backend", "session", "backend"] {
                let mut next = data.clone();
                next["monthly"]["scope"] = json!(scope);
                page.update(cx, |page, cx| {
                    page.0.usage = Read::Ready(crate::ui::AtRevision {
                        revision: 9,
                        value: present(&page.0.usage_query, &next, 20),
                    });
                    cx.notify();
                });
                cx.run_until_parked();
                assert!(cx.debug_bounds("usage-report-chart-pending").is_none());
                assert!(cx.debug_bounds("usage-report-bar-0").is_some());
                assert_eq!(
                    cx.debug_bounds("usage-report-providers").is_some(),
                    scope == "backend"
                );
            }
        }
    }

    #[gpui::test]
    fn empty_subreport_renders_honest_chart_frame_and_compact_density_without_fake_bars(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::Report;

        struct EmptyReportPage {
            state: State,
        }

        impl Render for EmptyReportPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .w(px(1200.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(|_| {}),
                        crate::presentation::shell_palette("dark", false),
                        px(1200.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Models;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 9,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 9,
                value: Report::default(),
            });
            EmptyReportPage { state }
        });
        let empty_chart = cx
            .debug_bounds("usage-report-chart-empty")
            .expect("empty subreport should keep an honest chart frame");
        assert!(
            empty_chart.size.height >= px(160.),
            "empty chart frame should match v3 plot height, got {:?}",
            empty_chart.size.height
        );
        assert!(
            cx.debug_bounds("usage-report-bar-0").is_none(),
            "empty report must not fabricate bars"
        );
    }

    #[gpui::test]
    fn project_drilldown_selects_matching_project_family_and_falls_back_to_projects_page(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::ui::{Participant, ProjectGroup};
        use crate::usage::{Report, Row, RowDetail};

        struct ProjectDrillPage {
            state: State,
            actions: Rc<RefCell<Vec<Intent>>>,
        }

        impl Render for ProjectDrillPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let actions = self.actions.clone();
                div()
                    .w(px(1000.))
                    .h(px(760.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(move |intent| actions.borrow_mut().push(intent)),
                        crate::presentation::shell_palette("dark", false),
                        px(960.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let actions = Rc::new(RefCell::new(Vec::new()));
        let observe = actions.clone();
        let (_, cx) = cx.add_window_view(move |_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Projects;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 4,
                version: "synthetic".into(),
                pid: 1,
            };
            state.projects = Read::Ready(crate::ui::AtRevision {
                revision: 4,
                value: vec![ProjectGroup {
                    id: "grp_alpha".into(),
                    name: "Alpha".into(),
                    outcome: None,
                    revision: 1,
                    active: true,
                    master: Participant {
                        session_id: "ses_master".into(),
                        title: "Alpha master".into(),
                        directory: "/tmp/proj-alpha".into(),
                        state: "active".into(),
                    },
                    members: Vec::new(),
                }],
            });
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 4,
                value: Report {
                    rows: vec![Row {
                        label: "Alpha".into(),
                        lines: vec![],
                        incident: None,
                        quota: None,
                        accounting: None,
                        detail: Some(RowDetail {
                            key: "/tmp/proj-alpha".into(),
                            lines: vec!["Workspace /tmp/proj-alpha".into()],
                        }),
                    }],
                    ..Default::default()
                },
            });
            ProjectDrillPage {
                state,
                actions: observe,
            }
        });
        let row = cx.debug_bounds("usage-retained-details-0").unwrap();
        cx.simulate_click(row.center(), Default::default());
        let open = cx
            .debug_bounds("usage-open-project")
            .expect("project drilldown action button");
        cx.simulate_click(open.center(), Default::default());
        assert_eq!(
            *actions.borrow(),
            vec![Intent::SelectProject("grp_alpha".into())]
        );
    }

    #[gpui::test]
    fn ledger_card_exposes_restore_totals_control_when_bar_is_selected(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::{Ledger, Report, SpendDay};

        struct OverviewPage {
            state: State,
        }

        impl Render for OverviewPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .w(px(1100.))
                    .h(px(860.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(|_| {}),
                        crate::presentation::shell_palette("dark", false),
                        px(1080.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Overview;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 4,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 4,
                value: Report {
                    ledger: Some(Ledger {
                        steps: Some(4),
                        tokens: Some("2.0k input · 500 output".into()),
                        cost: Spend::Priced(1.25),
                        coverage: None,
                        days: vec![SpendDay {
                            date: "2026-12-21".into(),
                            weekday: "Mon",
                            spend: Some(Spend::Priced(1.25)),
                            input_tokens: Some(2_000),
                            output_tokens: Some(500),
                            bounds: Default::default(),
                        }],
                        models: Vec::new(),
                    }),
                    ..Default::default()
                },
            });
            OverviewPage { state }
        });
        assert!(cx.debug_bounds("usage-ledger-detail").is_none());
        let bar = cx
            .debug_bounds("usage-day-track-0")
            .expect("first ledger bar");
        cx.simulate_click(bar.center(), Default::default());
        assert!(cx.debug_bounds("usage-ledger-detail").is_some());
        let restore = cx
            .debug_bounds("usage-ledger-restore-totals")
            .expect("Restore totals control when a bar is selected");
        cx.simulate_click(restore.center(), Default::default());
        assert!(cx.debug_bounds("usage-ledger-detail").is_none());
    }

    #[gpui::test]
    fn performance_stats_renders_v3_activity_chart_from_reported_bars(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::usage::{Report, ReportBar};

        struct StatsPage {
            state: State,
        }

        impl Render for StatsPage {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                div()
                    .w(px(1100.))
                    .h(px(800.))
                    .flex()
                    .flex_col()
                    .child(render(
                        &self.state,
                        Rc::new(|_| {}),
                        crate::presentation::shell_palette("dark", false),
                        px(1080.),
                        false,
                        window,
                        cx,
                    ))
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| {
            let mut state = State {
                page: crate::ui::Page::Usage,
                ..Default::default()
            };
            state.usage_query.view = View::Stats;
            state.connection.phase = crate::ui::ConnectionPhase::Ready {
                revision: 4,
                version: "synthetic".into(),
                pid: 1,
            };
            state.usage = Read::Ready(crate::ui::AtRevision {
                revision: 4,
                value: Report {
                    bars: vec![ReportBar {
                        label: "12-21".into(),
                        input_tokens: 12_000,
                        output_tokens: 3_000,
                        bounds: Default::default(),
                        total_tokens: 15_000,
                        tokens_reported: true,
                        cost: Spend::Priced(2.4),
                        requests: 8,
                        key: Some("2026-12-21".into()),
                        workspace: None,
                        session_id: None,
                    }],
                    ..Default::default()
                },
            });
            StatsPage { state }
        });
        assert!(cx.debug_bounds("usage-report-chart").is_some());
        assert!(cx.debug_bounds("usage-report-bar-0").is_some());
    }

    #[test]
    fn usage_cost_card_is_read_with_its_estimate_note() {
        assert_eq!(
            kpi_label("Total spend", "$4.20", Some("estimate · not a bill")),
            "Total spend: $4.20, estimate · not a bill"
        );
        assert_eq!(kpi_label("Recorded steps", "8", None), "Recorded steps: 8");
    }

    #[test]
    fn usage_report_row_is_read_with_the_figures_it_draws() {
        assert_eq!(
            report_row_label(
                "Total",
                &["Total cost $0.50 recorded".into(), "p50 420 ms".into()]
            ),
            "Total, Total cost $0.50 recorded, p50 420 ms"
        );
        assert_eq!(report_row_label("Sessions", &[]), "Sessions");
    }

    #[test]
    fn usage_details_name_every_figure_and_say_which_is_not_reported() {
        assert_eq!(
            spoken_figures(&[
                "Input 12".into(),
                "Cache write 3".into(),
                "Cost $0.50".into()
            ]),
            [
                "Input 12",
                "Cache write 3",
                "Cost $0.50",
                "Output not reported",
                "Cache read not reported",
            ]
        );
    }

    #[test]
    fn cache_accounting_spoken_figures_do_not_contradict_partial_cache_only_evidence() {
        let line = "Partial cache counts: read ≥12 · write ≥8";
        assert_eq!(
            spoken_figures(&[line.into()]),
            [
                line,
                "Input not reported",
                "Output not reported",
                "Cost not reported"
            ]
        );
    }
}
