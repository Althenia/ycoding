use std::rc::Rc;

use gpui::{
    App, Div, FontWeight, Role, ScrollHandle, SharedString, Window, div, prelude::*, px, rgb,
};

use crate::{
    gpui_view,
    presentation::ShellPalette,
    ui::{AtRevision, Read},
    usage::{
        DockBar, DockSeries, LedgerMetric, LedgerRange, QuotaProvider, QuotaSeverity, Report,
        Spend, build_ledger_bars, compact_tokens, ledger_preset_for_screen,
    },
    view::safe_text,
};

const BAR_TRACK_HEIGHT: f32 = 124.;

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::gpui_host) struct Chosen {
    week: Option<LedgerRange>,
    four_weeks: Option<LedgerRange>,
}

impl Chosen {
    fn range(self, preset: LedgerRange) -> LedgerRange {
        match preset {
            LedgerRange::Days7 => self.week,
            LedgerRange::Weeks4 => self.four_weeks,
        }
        .unwrap_or(preset)
    }

    fn keep(&mut self, preset: LedgerRange, range: LedgerRange) {
        match preset {
            LedgerRange::Days7 => self.week = Some(range),
            LedgerRange::Weeks4 => self.four_weeks = Some(range),
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::gpui_host) struct State {
    preset: LedgerRange,
    pub(super) range: LedgerRange,
    pub(super) metric: LedgerMetric,
    pub(super) quotas_open: bool,
    pub(super) selected_bar: Option<usize>,
    pub(super) project: Option<String>,
    pub(super) quota_overrides: Vec<(String, bool)>,
    pub(super) scroll: ScrollHandle,
}

impl State {
    pub(super) fn for_screen(id: usize, chosen: Chosen) -> Option<Self> {
        let (preset, metric, quotas_open) = ledger_preset_for_screen(id)?;
        Some(Self {
            preset,
            range: chosen.range(preset),
            metric,
            quotas_open,
            selected_bar: None,
            project: None,
            quota_overrides: Vec::new(),
            scroll: ScrollHandle::new(),
        })
    }

    pub(super) fn apply_screen(&mut self, id: usize, chosen: Chosen) -> bool {
        let Some((preset, metric, quotas_open)) = ledger_preset_for_screen(id) else {
            return false;
        };
        self.preset = preset;
        self.range = chosen.range(preset);
        self.metric = metric;
        self.quotas_open = quotas_open;
        self.selected_bar = None;
        self.project = None;
        self.quota_overrides.clear();
        true
    }

    pub(super) fn set_range(&mut self, range: LedgerRange, chosen: &mut Chosen) {
        chosen.keep(self.preset, range);
        self.range = range;
        self.selected_bar = None;
        self.project = None;
    }

    pub(super) fn set_metric(&mut self, metric: LedgerMetric) {
        self.metric = metric;
    }

    pub(super) fn toggle_quotas(&mut self) {
        self.quotas_open = !self.quotas_open;
        self.quota_overrides.clear();
    }

    pub(super) fn toggle_quota_provider(&mut self, key: String) {
        let next = !self.provider_open(&key);
        if let Some((_, open)) = self
            .quota_overrides
            .iter_mut()
            .find(|(existing, _)| existing == &key)
        {
            *open = next;
        } else {
            self.quota_overrides.push((key, next));
        }
    }

    pub(super) fn provider_open(&self, key: &str) -> bool {
        self.quota_overrides
            .iter()
            .find(|(existing, _)| existing == key)
            .map_or(self.quotas_open, |(_, open)| *open)
    }

    pub(super) fn select_bar(&mut self, index: Option<usize>) {
        self.selected_bar = match (self.selected_bar, index) {
            (Some(current), Some(next)) if current == next => None,
            (_, next) => next,
        };
    }
}

pub(super) fn move_bar_index(current: usize, count: usize, key: &str) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        "left" => Some((current + count - 1) % count),
        "right" => Some((current + 1) % count),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

fn format_cost(amount: f64) -> String {
    Spend::Priced(amount).label()
}

pub(super) fn headline_text(report: Option<&Report>, series: &DockSeries) -> String {
    let Some(report) = report else {
        return "—".into();
    };
    if report.ledger.is_none() {
        return "—".into();
    }
    match series.metric {
        LedgerMetric::Tokens => {
            let total = series.total_input.saturating_add(series.total_output);
            if series.measured_days == 0 {
                "No requests".into()
            } else if !series.bars.iter().any(|bar| bar.tokens_reported) {
                "No counts".into()
            } else {
                series.bounds.total(total)
            }
        }
        LedgerMetric::Cost => {
            if series.measured_days == 0 {
                "No requests".into()
            } else if series.all_priced {
                series
                    .total_cost
                    .map_or_else(|| "$0.00 · incomplete".into(), format_cost)
            } else if series.partial_cost {
                series.total_cost.map_or_else(
                    || "$0.00 · incomplete".into(),
                    |sum| format!("{} · incomplete", format_cost(sum)),
                )
            } else {
                "$0.00 · incomplete".into()
            }
        }
    }
}

pub(super) fn bar_detail_text(bar: &DockBar, _metric: LedgerMetric) -> String {
    if bar.measured_days == 0 {
        return format!("{} · no requests · no spend", bar.label);
    }
    let tokens = if bar.tokens_reported {
        format!(
            "{} in · {} out",
            bar.bounds.input(bar.input_tokens),
            bar.bounds.output(bar.output_tokens)
        )
    } else {
        "no counts".into()
    };
    let cost = match bar.cost {
        Some(amount) if bar.partial_cost => format!(
            "{} · incomplete ({} unpriced)",
            format_cost(amount),
            bar.unpriced_days
        ),
        Some(amount) => format_cost(amount),
        None => "$0.00 · incomplete".into(),
    };
    format!("{} · {tokens} · {cost}", bar.label)
}

fn axis_label(value: f64, metric: LedgerMetric) -> String {
    match metric {
        LedgerMetric::Cost => format_cost(value),
        LedgerMetric::Tokens => compact_tokens(value.round().max(0.0) as u64),
    }
}

fn quota_details(quota: &QuotaProvider, lines: &[String]) -> String {
    let mut details = Vec::new();
    if let Some(account) = &quota.account {
        details.push(safe_text(account));
    }
    for window in &quota.windows {
        if let Some(group) = &window.group {
            details.push(safe_text(group));
        }
        details.push(safe_text(&window.label));
        details.extend(window.details.iter().map(|line| safe_text(line)));
    }
    details.extend(lines.iter().map(|line| safe_text(line)));
    details.join(" · ")
}

fn quota_status_label(percent: Option<f64>, status: Option<&str>) -> String {
    match (percent, status) {
        (Some(used), _) => format!("{:.0}% left", (100.0 - used).clamp(0.0, 100.0)),
        (None, None | Some("unsupported")) => "Provider sent no percentage".to_owned(),
        (None, Some(status)) => status.to_owned(),
    }
}

fn quota_provider_key(label: &str, quota: &QuotaProvider) -> String {
    match quota.account.as_deref() {
        Some(account) => format!("{label}::{account}"),
        None => label.to_owned(),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::gpui_host) enum DockAction {
    Range(LedgerRange),
    Metric(LedgerMetric),
    AllReports,
    OpenContext,
    Refresh,
    ToggleQuotas,
    ToggleQuotaProvider(String),
    Project(String),
    SelectBar(Option<usize>),
}

fn seg_button(
    id: &'static str,
    label: &'static str,
    active: bool,
    palette: ShellPalette,
    action: Rc<dyn Fn()>,
) -> gpui::Stateful<Div> {
    gpui_view::action_button(id.into(), label.into(), label.into(), Some(active), action)
        .debug_selector(move || id.into())
        .h(px(26.))
        .px_2()
        .py_0()
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(12.))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .bg(rgb(if active {
            palette.sheet
        } else {
            palette.recess
        }))
        .text_color(rgb(if active {
            palette.ink
        } else {
            palette.secondary_ink
        }))
        .hover(move |style| style.text_color(rgb(palette.ink)))
        .focus_visible(move |style| style.border_1().border_color(rgb(palette.focus)))
}

fn seg_group(
    id: &'static str,
    aria_label: &'static str,
    buttons: impl IntoIterator<Item = gpui::Stateful<Div>>,
    palette: ShellPalette,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .role(Role::Group)
        .aria_label(aria_label)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(palette.subtle))
        .bg(rgb(palette.recess))
        .children(buttons)
}

fn bar_grid_lines(palette: ShellPalette) -> impl IntoElement {
    let color = palette.subtle;
    gpui::canvas(
        |bounds, _, _| bounds,
        move |_, bounds, window, _| {
            for frac in [0.0_f32, 0.5_f32] {
                let y = f32::from(bounds.size.height) * frac;
                let mut x = 0.0_f32;
                let width = f32::from(bounds.size.width);
                while x < width {
                    let dash = 3.0_f32.min(width - x);
                    window.paint_quad(gpui::fill(
                        gpui::Bounds::new(
                            gpui::point(bounds.origin.x + px(x), bounds.origin.y + px(y)),
                            gpui::size(px(dash), px(1.)),
                        ),
                        rgb(color),
                    ));
                    x += 7.0;
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

pub(super) struct Data<'a> {
    pub usage: &'a Read<AtRevision<Report>>,
    pub projects: Option<&'a Read<Vec<crate::usage::ReportBar>>>,
}

pub(super) fn render(
    dock: &State,
    data: Data<'_>,
    revision: Option<u64>,
    palette: ShellPalette,
    on_action: Rc<dyn Fn(DockAction)>,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Stateful<Div> {
    let usage = data.usage;
    let (report, stale_revision) = match usage {
        Read::Ready(at) => (Some(&at.value), revision != Some(at.revision)),
        _ => (None, false),
    };
    let days = report
        .and_then(|report| report.ledger.as_ref())
        .map_or(&[][..], |ledger| ledger.days.as_slice());
    let series = build_ledger_bars(days, dock.range, dock.metric);
    let headline = headline_text(report, &series);
    let axis = series.axis_limit.max(1.0);
    let bar_count = series.bars.len();
    let selected_bar = report
        .and_then(|report| report.ledger.as_ref())
        .and(dock.selected_bar)
        .and_then(|index| series.bars.get(index));

    let range_group = seg_group(
        "usage-dock-range",
        "Usage period",
        [
            seg_button(
                "usage-dock-range-7d",
                "7 days",
                dock.range == LedgerRange::Days7,
                palette,
                {
                    let on_action = on_action.clone();
                    Rc::new(move || on_action(DockAction::Range(LedgerRange::Days7)))
                },
            ),
            seg_button(
                "usage-dock-range-4w",
                "4 weeks",
                dock.range == LedgerRange::Weeks4,
                palette,
                {
                    let on_action = on_action.clone();
                    Rc::new(move || on_action(DockAction::Range(LedgerRange::Weeks4)))
                },
            ),
        ],
        palette,
    );
    let all_reports = gpui_view::action_button(
        "usage-dock-all-reports".into(),
        "All reports ›".into(),
        "Open all usage reports".into(),
        None,
        {
            let on_action = on_action.clone();
            Rc::new(move || on_action(DockAction::AllReports))
        },
    )
    .debug_selector(|| "usage-dock-all-reports".into())
    .h(px(28.))
    .px_2()
    .py_0()
    .flex()
    .flex_none()
    .items_center()
    .rounded(px(6.))
    .bg(rgb(palette.sheet))
    .text_size(px(12.))
    .font_weight(FontWeight::MEDIUM)
    .text_color(rgb(palette.secondary_ink))
    .hover(move |style| style.text_color(rgb(palette.ink)))
    .focus_visible(move |style| style.border_1().border_color(rgb(palette.focus)));

    let metric_group = seg_group(
        "usage-dock-metric",
        "Usage metric",
        [
            seg_button(
                "usage-dock-metric-tokens",
                "Tokens",
                dock.metric == LedgerMetric::Tokens,
                palette,
                {
                    let on_action = on_action.clone();
                    Rc::new(move || on_action(DockAction::Metric(LedgerMetric::Tokens)))
                },
            ),
            seg_button(
                "usage-dock-metric-cost",
                "Cost",
                dock.metric == LedgerMetric::Cost,
                palette,
                {
                    let on_action = on_action.clone();
                    Rc::new(move || on_action(DockAction::Metric(LedgerMetric::Cost)))
                },
            ),
        ],
        palette,
    );

    let mut focus_handles = Vec::with_capacity(bar_count);
    for index in 0..bar_count {
        let handle = window.use_keyed_state(
            SharedString::from(format!("usage-dock-bar-focus-{index}")),
            cx,
            |_, cx| cx.focus_handle(),
        );
        focus_handles.push(handle.read(cx).clone());
    }

    let bars_row = div()
        .id("usage-dock-bars")
        .debug_selector(|| "usage-dock-bars".into())
        .role(Role::Group)
        .aria_label(match dock.range {
            LedgerRange::Days7 => "Daily usage bars",
            LedgerRange::Weeks4 => "Weekly usage bars",
        })
        .flex()
        .items_stretch()
        .gap_2()
        .h(px(BAR_TRACK_HEIGHT + 22.))
        .pb_1()
        .border_b_1()
        .border_color(rgb(palette.subtle))
        .child(
            div()
                .flex()
                .flex_col()
                .justify_between()
                .flex_none()
                .pb(px(20.))
                .font_family(crate::fonts::MONO_FAMILY)
                .text_size(px(10.))
                .text_color(rgb(palette.tertiary_ink))
                .child(if report.is_some() {
                    axis_label(axis, dock.metric)
                } else {
                    "—".into()
                })
                .child(if report.is_some() {
                    axis_label(axis / 2.0, dock.metric)
                } else {
                    "—".into()
                })
                .child("0"),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .flex()
                .items_end()
                .gap_1()
                .child(bar_grid_lines(palette))
                .children(series.bars.iter().enumerate().map(|(index, bar)| {
                    let bar_tokens = bar.input_tokens.saturating_add(bar.output_tokens);
                    let height = if report.is_some() && bar.value > 0.0 {
                        ((bar.value / axis) as f32 * BAR_TRACK_HEIGHT).clamp(2.0, BAR_TRACK_HEIGHT)
                    } else {
                        0.0
                    };
                    let out_ratio = (dock.metric == LedgerMetric::Tokens
                        && bar_tokens > 0
                        && bar.output_tokens > 0)
                        .then_some(bar.output_tokens as f32 / bar_tokens as f32);
                    let is_selected = dock.selected_bar == Some(index);
                    let faded = dock.selected_bar.is_some() && !is_selected;
                    let fill_color = if dock.metric == LedgerMetric::Cost && bar.partial_cost {
                        palette.warning_graphic
                    } else {
                        palette.accent_graphic
                    };
                    let selector = format!("usage-dock-bar-{index}");
                    let on_click = on_action.clone();
                    let on_key = on_action.clone();
                    let focus = focus_handles[index].clone();
                    let all_focus = focus_handles.clone();
                    let aria = bar_detail_text(bar, dock.metric);
                    let bar_label = bar.label.clone();
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector.clone())
                        .role(Role::Button)
                        .aria_label(aria)
                        .aria_toggled(if is_selected {
                            gpui::Toggled::True
                        } else {
                            gpui::Toggled::False
                        })
                        .track_focus(&focus)
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_end()
                        .gap_1()
                        .cursor_pointer()
                        .focus_visible(move |style| {
                            style
                                .rounded(px(4.))
                                .border_1()
                                .border_color(rgb(palette.focus))
                        })
                        .on_click(move |_, _, _| {
                            on_click(DockAction::SelectBar(Some(index)));
                        })
                        .on_key_down(move |event, window, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                                on_key(DockAction::SelectBar(Some(index)));
                                cx.stop_propagation();
                                return;
                            }
                            if event.keystroke.key == "escape" {
                                if is_selected {
                                    on_key(DockAction::SelectBar(None));
                                    cx.stop_propagation();
                                }
                                return;
                            }
                            if let Some(target) =
                                move_bar_index(index, bar_count, &event.keystroke.key)
                            {
                                on_key(DockAction::SelectBar(Some(target)));
                                if let Some(handle) = all_focus.get(target) {
                                    window.focus(handle, cx);
                                }
                                cx.stop_propagation();
                            }
                        })
                        .child(
                            div()
                                .w_full()
                                .h(px(BAR_TRACK_HEIGHT))
                                .flex()
                                .items_end()
                                .justify_center()
                                .when(height > 0.0, |slot| {
                                    slot.child(
                                        div()
                                            .w_full()
                                            .max_w(px(35.))
                                            .h(px(height))
                                            .rounded_t(px(4.))
                                            .overflow_hidden()
                                            .when(faded, |el| el.opacity(0.4))
                                            .bg(rgb(fill_color))
                                            .when_some(out_ratio, |el, ratio| {
                                                el.child(
                                                    div()
                                                        .w_full()
                                                        .h(px((height * ratio).max(1.0)))
                                                        .bg(rgb(palette.note_graphic)),
                                                )
                                            }),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .font_family(crate::fonts::MONO_FAMILY)
                                .text_size(px(10.))
                                .line_height(px(14.))
                                .text_color(rgb(if is_selected {
                                    palette.ink
                                } else {
                                    palette.tertiary_ink
                                }))
                                .child(bar_label),
                        )
                })),
        );

    let unit_row = match selected_bar {
        Some(bar) => div()
            .id("usage-dock-unit")
            .role(Role::Status)
            .font_family(crate::fonts::MONO_FAMILY)
            .text_size(px(11.))
            .text_color(rgb(palette.ink))
            .child(bar_detail_text(bar, dock.metric)),
        None if series.bars.iter().any(|bar| bar.tokens_reported) => div()
            .id("usage-dock-unit")
            .role(Role::Status)
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .font_family(crate::fonts::MONO_FAMILY)
            .text_size(px(11.))
            .text_color(rgb(palette.secondary_ink))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .size(px(8.))
                            .rounded(px(2.))
                            .bg(rgb(palette.accent_graphic)),
                    )
                    .child(format!("{} input", series.bounds.input(series.total_input))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .size(px(8.))
                            .rounded(px(2.))
                            .bg(rgb(palette.note_graphic)),
                    )
                    .child(format!(
                        "{} output",
                        series.bounds.output(series.total_output)
                    )),
            ),
        None => div()
            .id("usage-dock-unit")
            .role(Role::Status)
            .font_family(crate::fonts::MONO_FAMILY)
            .text_size(px(11.))
            .text_color(rgb(palette.secondary_ink))
            .child(if report.is_none() {
                "Waiting for usage report"
            } else if series.measured_days > 0 {
                "No token counts reported"
            } else {
                "No requests in this period"
            }),
    };

    let status_banner = match usage {
        Read::Loading => Some((
            "Reading the prepared usage report…".to_owned(),
            false,
            false,
        )),
        Read::Failed(error) => Some((
            format!("Could not read Usage: {}", safe_text(error)),
            true,
            true,
        )),
        Read::Unavailable => Some(("Usage report is not loaded yet.".to_owned(), false, true)),
        Read::Ready(_) if stale_revision => Some((
            "Showing the last confirmed usage snapshot.".to_owned(),
            false,
            true,
        )),
        Read::Ready(_) => None,
    };

    let quota_rows: Vec<_> = report
        .map_or(&[][..], |report| report.rows.as_slice())
        .iter()
        .filter_map(|row| row.quota.as_ref().map(|quota| (row, quota)))
        .collect();
    let quota_count = quota_rows.len();

    let mut quotas_section = div()
        .id("usage-dock-quotas")
        .flex()
        .flex_col()
        .gap_2()
        .pt_2()
        .border_t_1()
        .border_color(rgb(palette.subtle))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.ink))
                                .child("Provider quotas"),
                        )
                        .child(
                            div()
                                .font_family(crate::fonts::MONO_FAMILY)
                                .text_size(px(11.))
                                .text_color(rgb(palette.tertiary_ink))
                                .child(if quota_count > 0 {
                                    format!("{quota_count} reported")
                                } else {
                                    "None reported".into()
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            gpui_view::action_button(
                                "usage-dock-quotas-toggle".into(),
                                if dock.quotas_open {
                                    "Hide".into()
                                } else {
                                    "Show".into()
                                },
                                "Toggle provider quota details".into(),
                                Some(dock.quotas_open),
                                {
                                    let on_action = on_action.clone();
                                    Rc::new(move || on_action(DockAction::ToggleQuotas))
                                },
                            )
                            .debug_selector(|| "usage-dock-quotas-toggle".into())
                            .aria_expanded(dock.quotas_open)
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(24.))
                            .px_2()
                            .py_0()
                            .text_size(px(11.))
                            .bg(rgb(palette.sheet))
                            .text_color(rgb(palette.secondary_ink))
                            .focus_visible(move |style| {
                                style.border_1().border_color(rgb(palette.focus))
                            }),
                        )
                        .child(
                            gpui_view::action_button(
                                "usage-dock-refresh-quotas".into(),
                                "Refresh".into(),
                                "Refresh usage and quotas".into(),
                                None,
                                {
                                    let on_action = on_action.clone();
                                    Rc::new(move || on_action(DockAction::Refresh))
                                },
                            )
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(24.))
                            .px_2()
                            .py_0()
                            .text_size(px(11.))
                            .bg(rgb(palette.sheet))
                            .text_color(rgb(palette.secondary_ink))
                            .focus_visible(move |style| {
                                style.border_1().border_color(rgb(palette.focus))
                            }),
                        ),
                ),
        );

    if quota_rows.is_empty() {
        quotas_section = quotas_section.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child("No provider quota limits reported yet."),
        );
    } else {
        for (index, (row, quota)) in quota_rows.into_iter().enumerate() {
            let key = quota_provider_key(&row.label, quota);
            let open = dock.provider_open(&key);
            let primary = quota.windows.first();
            let percent = primary.and_then(|window| window.percent);
            let status_label = quota_status_label(percent, quota.status.as_deref());
            let fill_color = match percent.map(QuotaSeverity::for_percent) {
                Some(QuotaSeverity::Danger) => palette.danger_graphic,
                Some(QuotaSeverity::Warning) => palette.warning_graphic,
                Some(QuotaSeverity::Normal) => palette.accent_graphic,
                None => palette.subtle,
            };
            let id = format!("usage-dock-quota-{index}");
            let selector = id.clone();
            let toggle_key = key.clone();
            let on_toggle = on_action.clone();
            let summary = div()
                .w_full()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(rgb(palette.ink))
                                .child(safe_text(&row.label)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family(crate::fonts::MONO_FAMILY)
                                .text_size(px(11.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.ink))
                                .child(status_label),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(5.))
                        .rounded(px(3.))
                        .overflow_hidden()
                        .bg(rgb(palette.hover))
                        .when_some(percent, |track, used| {
                            let left = ((100.0 - used).clamp(0.0, 100.0) / 100.0) as f32;
                            track.child(div().h_full().w(gpui::relative(left)).bg(rgb(fill_color)))
                        }),
                );
            let details = quota_details(quota, &row.lines);
            quotas_section = quotas_section.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(px(6.))
                    .bg(rgb(palette.recess))
                    .child(
                        gpui_view::action_button_with_body(
                            id.clone(),
                            summary,
                            format!("{} quota details", safe_text(&row.label)),
                            None,
                            Rc::new(move || {
                                on_toggle(DockAction::ToggleQuotaProvider(toggle_key.clone()))
                            }),
                        )
                        .debug_selector(move || selector.clone())
                        .aria_expanded(open)
                        .w_full()
                        .px_0()
                        .py_0()
                        .bg(rgb(palette.recess))
                        .focus_visible(move |style| {
                            style
                                .rounded(px(4.))
                                .border_1()
                                .border_color(rgb(palette.focus))
                        }),
                    )
                    .when(open && !details.is_empty(), |card| {
                        card.child(
                            div()
                                .id(SharedString::from(format!(
                                    "usage-dock-quota-detail-{index}"
                                )))
                                .text_size(px(11.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(details),
                        )
                    }),
            );
        }
    }

    let mut projects = div()
        .id("usage-dock-projects")
        .flex()
        .flex_col()
        .gap_1()
        .text_size(px(12.))
        .text_color(rgb(palette.ink))
        .child("By project");
    match data.projects {
        Some(Read::Ready(rows)) if !rows.is_empty() => {
            for (index, row) in rows.iter().enumerate() {
                let Some(key) = row.key.clone() else { continue };
                let open = dock.project.as_ref() == Some(&key);
                let action = on_action.clone();
                let name = safe_text(&row.label);
                let tokens = crate::usage::bar_value_label(row, crate::usage::ReportMetric::Tokens);
                let cost = row.cost.label();
                let trailing = match dock.metric {
                    LedgerMetric::Tokens => &tokens,
                    LedgerMetric::Cost => &cost,
                };
                let selector = format!("usage-dock-project-{index}");
                projects = projects.child(
                    gpui_view::action_button(
                        selector.clone(),
                        format!("{name} · {trailing}"),
                        format!("Inspect {name} · {trailing}"),
                        Some(open),
                        Rc::new(move || action(DockAction::Project(key.clone()))),
                    )
                    .debug_selector(move || selector)
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .px_2()
                    .bg(rgb(palette.recess)),
                );
                if open {
                    let mut detail = format!("{tokens} · {cost} · {} requests", row.requests);
                    if let Some(workspace) = &row.workspace {
                        detail.push_str(&format!(" · Workspace {}", safe_text(workspace)));
                    }
                    projects = projects.child(
                        div()
                            .id(format!("usage-dock-project-detail-{index}"))
                            .role(Role::Status)
                            .text_color(rgb(palette.secondary_ink))
                            .child(detail),
                    );
                }
            }
        }
        Some(Read::Ready(_)) => projects = projects.child("No project usage rows for this period."),
        Some(Read::Failed(error)) => projects = projects.child(safe_text(error)),
        Some(Read::Loading) => projects = projects.child("Reading project usage…"),
        _ => projects = projects.child("Project usage not reported."),
    }

    let models = report
        .and_then(|report| report.ledger.as_ref())
        .map_or(&[][..], |ledger| ledger.models.as_slice());
    let mut models_section = div()
        .id("usage-dock-models")
        .flex()
        .flex_col()
        .gap_2()
        .pt_3()
        .border_t_1()
        .border_color(rgb(palette.subtle))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(palette.ink))
                        .child("By model"),
                )
                .child(
                    div()
                        .font_family(crate::fonts::MONO_FAMILY)
                        .text_size(px(11.))
                        .text_color(rgb(palette.tertiary_ink))
                        .child(match dock.metric {
                            LedgerMetric::Cost => "Spend",
                            LedgerMetric::Tokens => "Tokens",
                        }),
                ),
        );
    if models.is_empty() {
        models_section = models_section.child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child("No model usage rows for this period."),
        );
    } else {
        for model in models.iter().take(6) {
            let trailing = match dock.metric {
                LedgerMetric::Cost => model.cost.label(),
                LedgerMetric::Tokens => match (&model.input, &model.output) {
                    (Some(input), Some(output)) => format!("{input} / {output}"),
                    _ => "No counts".into(),
                },
            };
            models_section = models_section.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(palette.subtle))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(palette.ink))
                            .child(safe_text(&model.name)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(crate::fonts::MONO_FAMILY)
                            .text_size(px(11.))
                            .text_color(rgb(palette.secondary_ink))
                            .child(trailing),
                    ),
            );
        }
    }

    let context_link = gpui_view::action_button(
        "usage-dock-context-link".into(),
        "Context window ›".into(),
        "Return to Context window".into(),
        None,
        {
            let on_action = on_action.clone();
            Rc::new(move || on_action(DockAction::OpenContext))
        },
    )
    .debug_selector(|| "usage-dock-context-link".into())
    .w_full()
    .h(px(32.))
    .px_2()
    .py_0()
    .flex()
    .items_center()
    .justify_between()
    .rounded(px(6.))
    .border_1()
    .border_color(rgb(palette.subtle))
    .bg(rgb(palette.recess))
    .text_size(px(12.))
    .text_color(rgb(palette.ink))
    .focus_visible(move |style| style.border_1().border_color(rgb(palette.focus)));

    div()
        .id("usage-dock")
        .debug_selector(|| "usage-dock".into())
        .role(Role::Group)
        .aria_label("Usage summary")
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w_0()
        .text_color(rgb(palette.ink))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(range_group)
                .child(all_reports),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(match dock.metric {
                                    LedgerMetric::Cost => "Total spend",
                                    LedgerMetric::Tokens => "Total tokens",
                                }),
                        )
                        .child(
                            div()
                                .id("usage-dock-total")
                                .debug_selector(|| "usage-dock-total".into())
                                .font_family(crate::fonts::MONO_FAMILY)
                                .text_size(px(18.))
                                .line_height(px(22.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette.ink))
                                .child(headline),
                        ),
                )
                .child(metric_group),
        )
        .when_some(status_banner, |body, (message, is_error, show_refresh)| {
            let on_action = on_action.clone();
            body.child(
                div()
                    .id("usage-dock-status")
                    .role(Role::Status)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(12.))
                    .text_color(rgb(if is_error {
                        palette.danger_ink
                    } else {
                        palette.secondary_ink
                    }))
                    .child(div().min_w_0().child(message))
                    .when(show_refresh, |row| {
                        row.child(
                            gpui_view::action_button(
                                "usage-dock-refresh".into(),
                                "Refresh".into(),
                                "Refresh usage report".into(),
                                None,
                                Rc::new(move || on_action(DockAction::Refresh)),
                            )
                            .debug_selector(|| "usage-dock-refresh".into())
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(px(24.))
                            .px_2()
                            .py_0()
                            .text_size(px(11.))
                            .bg(rgb(palette.sheet))
                            .text_color(rgb(palette.ink)),
                        )
                    }),
            )
        })
        .child(bars_row)
        .child(unit_row)
        .child(quotas_section)
        .child(projects)
        .child(models_section)
        .child(context_link)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{Freshness, Ledger, ModelSpend, QuotaWindow, Row, SpendDay};
    use gpui::{Context, Render};

    fn sample_days() -> Vec<SpendDay> {
        vec![
            SpendDay {
                date: "2026-12-13".into(),
                weekday: "Sun",
                spend: Some(Spend::Priced(1.50)),
                input_tokens: Some(100_000),
                output_tokens: Some(20_000),
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-14".into(),
                weekday: "Mon",
                spend: None,
                input_tokens: None,
                output_tokens: None,
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-15".into(),
                weekday: "Tue",
                spend: Some(Spend::Incomplete(0.80)),
                input_tokens: Some(50_000),
                output_tokens: Some(10_000),
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-16".into(),
                weekday: "Wed",
                spend: Some(Spend::Priced(2.20)),
                input_tokens: Some(180_000),
                output_tokens: Some(40_000),
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-17".into(),
                weekday: "Thu",
                spend: Some(Spend::Unreported),
                input_tokens: Some(10_000),
                output_tokens: Some(5_000),
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-18".into(),
                weekday: "Fri",
                spend: Some(Spend::Priced(0.50)),
                input_tokens: Some(40_000),
                output_tokens: Some(10_000),
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-19".into(),
                weekday: "Sat",
                spend: Some(Spend::Priced(3.00)),
                input_tokens: Some(220_000),
                output_tokens: Some(55_000),
                bounds: Default::default(),
            },
        ]
    }

    fn sample_report() -> Report {
        Report {
            freshness: Freshness::Snapshot(1_766_100_000),
            rows: vec![Row {
                label: "OpenAI".into(),
                lines: vec!["Synced".into()],
                incident: None,
                quota: Some(QuotaProvider {
                    account: Some("work".into()),
                    status: Some("available".into()),
                    windows: vec![QuotaWindow {
                        label: "5h window".into(),
                        group: None,
                        details: vec!["Resets soon".into()],
                        percent: Some(68.0),
                    }],
                }),
                accounting: None,
                detail: None,
            }],
            ledger: Some(Ledger {
                steps: Some(12),
                tokens: Some("600K input · 140K output".into()),
                cost: Spend::Incomplete(8.0),
                coverage: None,
                days: sample_days(),
                models: vec![ModelSpend {
                    name: "openai/gpt-5.4-codex".into(),
                    steps: 12,
                    input: Some("600K".into()),
                    output: Some("140K".into()),
                    cost: Spend::Incomplete(8.0),
                }],
            }),
            ..Report::default()
        }
    }

    #[test]
    fn quota_disclosure_keeps_the_profile_and_all_reported_windows() {
        let mut report = sample_report();
        let row = &mut report.rows[0];
        let quota = row.quota.as_mut().unwrap();
        quota.windows.push(QuotaWindow {
            label: "Weekly".into(),
            group: Some("API".into()),
            details: vec!["Remaining $12.50".into()],
            percent: None,
        });
        let details = quota_details(quota, &row.lines);
        assert_eq!(
            details,
            "work · 5h window · Resets soon · API · Weekly · Remaining $12.50 · Synced"
        );
    }

    #[test]
    fn screen_presets_16_and_17_match_usage_ledger_and_reject_other_ids() {
        let s16 = State::for_screen(16, Chosen::default()).expect("screen 16 preset");
        assert_eq!(s16.range, LedgerRange::Days7);
        assert_eq!(s16.metric, LedgerMetric::Tokens);
        assert!(!s16.quotas_open);

        let mut s17 = State::for_screen(17, Chosen::default()).expect("screen 17 preset");
        assert_eq!(s17.range, LedgerRange::Weeks4);
        assert_eq!(s17.metric, LedgerMetric::Cost);
        assert!(s17.quotas_open);

        s17.select_bar(Some(2));
        s17.toggle_quota_provider("OpenAI::work".into());
        assert!(!s17.provider_open("OpenAI::work"));
        assert!(s17.apply_screen(16, Chosen::default()));
        assert_eq!(s17.range, LedgerRange::Days7);
        assert_eq!(s17.metric, LedgerMetric::Tokens);
        assert!(!s17.quotas_open);
        assert_eq!(s17.selected_bar, None);
        assert!(s17.quota_overrides.is_empty());

        for invalid in [0, 14, 15, 117, 129, 999] {
            assert!(State::for_screen(invalid, Chosen::default()).is_none());
            assert!(!s17.apply_screen(invalid, Chosen::default()));
        }
    }

    #[test]
    fn a_chosen_range_survives_returning_to_the_screen_and_reopening_the_dock() {
        let mut chosen = Chosen::default();
        let mut dock = State::for_screen(17, chosen).unwrap();
        assert_eq!(dock.range, LedgerRange::Weeks4);
        dock.set_range(LedgerRange::Days7, &mut chosen);
        assert!(dock.apply_screen(17, chosen));
        assert_eq!(dock.range, LedgerRange::Days7);
        assert_eq!(
            State::for_screen(17, chosen).unwrap().range,
            LedgerRange::Days7
        );
        assert!(dock.apply_screen(16, chosen));
        dock.set_range(LedgerRange::Weeks4, &mut chosen);
        assert_eq!(
            State::for_screen(16, chosen).unwrap().range,
            LedgerRange::Weeks4
        );
        assert_eq!(
            State::for_screen(17, chosen).unwrap().range,
            LedgerRange::Days7
        );
    }

    #[test]
    fn bar_keyboard_navigation_wraps_jumps_and_ignores_unrelated_keys() {
        assert_eq!(move_bar_index(0, 7, "left"), Some(6));
        assert_eq!(move_bar_index(6, 7, "right"), Some(0));
        assert_eq!(move_bar_index(3, 7, "home"), Some(0));
        assert_eq!(move_bar_index(3, 7, "end"), Some(6));
        assert_eq!(move_bar_index(3, 7, "up"), None);
        assert_eq!(move_bar_index(0, 0, "right"), None);
    }

    #[test]
    fn day_details_distinguish_zero_usage_from_unreported_counts() {
        for (tokens, detail) in [(None, "no counts"), (Some(0), "0 in · 0 out")] {
            let day = SpendDay {
                date: "2026-12-19".into(),
                weekday: "Sat",
                spend: Some(Spend::Priced(0.)),
                input_tokens: tokens,
                output_tokens: tokens,
                bounds: Default::default(),
            };
            let series = build_ledger_bars(&[day], LedgerRange::Days7, LedgerMetric::Tokens);
            assert_eq!(
                bar_detail_text(&series.bars[0], LedgerMetric::Tokens),
                format!("Sat · {detail} · $0.00")
            );
        }
    }

    #[test]
    fn cache_accounting_dock_keeps_the_input_bound_through_weekly_grouping() {
        let entry = serde_json::json!({"key":"1970-01-29","logical":1,"usageReportedRequests":1,
            "tokens":{"input":60,"output":11,"reasoning":2,"cache":{"read":25,"write":8}},
            "cacheReadReported":true,"cacheWriteReported":false,"cost":1.25});
        let data = serde_json::json!({"status":"ready","daily":{"total":entry,"rows":[entry]}});
        for range in [LedgerRange::Days7, LedgerRange::Weeks4] {
            let query = crate::usage::Query {
                ledger_range: range,
                ..Default::default()
            };
            let report = crate::usage::present(&query, &data, 28 * 86_400_000);
            let days = &report.ledger.as_ref().unwrap().days;
            let series = build_ledger_bars(days, range, LedgerMetric::Tokens);
            assert_eq!(headline_text(Some(&report), &series), "≥106");
            let last = series.bars.last().unwrap();
            assert_eq!(
                bar_detail_text(last, LedgerMetric::Tokens),
                format!("{} · ≥93 in · 13 out · $1.25", last.label)
            );
        }
    }

    #[test]
    fn headline_and_bar_details_keep_unreported_and_incomplete_prices_distinct() {
        let report = sample_report();
        let days = &report.ledger.as_ref().unwrap().days;

        let tokens = build_ledger_bars(days, LedgerRange::Days7, LedgerMetric::Tokens);
        assert_eq!(headline_text(Some(&report), &tokens), "740k");
        assert_eq!(headline_text(None, &tokens), "—");

        let partial_cost = build_ledger_bars(days, LedgerRange::Days7, LedgerMetric::Cost);
        assert_eq!(
            headline_text(Some(&report), &partial_cost),
            "$8.00 · incomplete"
        );
        assert_eq!(
            bar_detail_text(&partial_cost.bars[1], LedgerMetric::Cost),
            "Mon · no requests · no spend"
        );
        assert_eq!(
            bar_detail_text(&partial_cost.bars[4], LedgerMetric::Cost),
            "Thu · 10k in · 5k out · $0.00 · incomplete"
        );

        let unpriced_only = vec![SpendDay {
            date: "2026-12-19".into(),
            weekday: "Sat",
            spend: Some(Spend::Unreported),
            input_tokens: Some(1_000),
            output_tokens: Some(500),
            bounds: Default::default(),
        }];
        let unpriced_series =
            build_ledger_bars(&unpriced_only, LedgerRange::Days7, LedgerMetric::Cost);
        assert_eq!(
            headline_text(Some(&report), &unpriced_series),
            "$0.00 · incomplete"
        );
    }

    #[gpui::test]
    fn usage_dock_renders_controls_bars_quotas_and_fits_narrow_and_wide_dock_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        struct TestDock {
            dock: State,
            usage: Read<AtRevision<Report>>,
            width: f32,
        }
        impl Render for TestDock {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let palette = crate::presentation::shell_palette("dark", true);
                div().w(px(self.width)).p_3().child(render(
                    &self.dock,
                    Data {
                        usage: &self.usage,
                        projects: None,
                    },
                    Some(1),
                    palette,
                    Rc::new(|_| {}),
                    window,
                    cx,
                ))
            }
        }
        let (view, cx) = cx.add_window_view(|_, _| TestDock {
            dock: State::for_screen(16, Chosen::default()).unwrap(),
            usage: Read::Ready(AtRevision {
                revision: 1,
                value: sample_report(),
            }),
            width: 304.,
        });
        let dock_bounds = cx
            .debug_bounds("usage-dock")
            .expect("usage-dock must render");
        assert!(f32::from(dock_bounds.size.width) <= 304.);
        assert!(cx.debug_bounds("usage-dock-range-7d").is_some());
        assert!(cx.debug_bounds("usage-dock-range-4w").is_some());
        assert!(cx.debug_bounds("usage-dock-all-reports").is_some());
        assert!(cx.debug_bounds("usage-dock-metric-tokens").is_some());
        assert!(cx.debug_bounds("usage-dock-metric-cost").is_some());
        assert!(cx.debug_bounds("usage-dock-bars").is_some());
        assert!(cx.debug_bounds("usage-dock-bar-0").is_some());
        assert!(cx.debug_bounds("usage-dock-quotas-toggle").is_some());
        assert!(cx.debug_bounds("usage-dock-quota-0").is_some());
        assert!(cx.debug_bounds("usage-dock-context-link").is_some());
        let narrow_bar_w = cx.debug_bounds("usage-dock-bar-0").unwrap().size.width;

        view.update(cx, |state, cx| {
            state.width = 520.;
            cx.notify();
        });
        cx.run_until_parked();
        let wide_bar_w = cx.debug_bounds("usage-dock-bar-0").unwrap().size.width;
        assert!(wide_bar_w > narrow_bar_w);
    }

    #[gpui::test]
    fn usage_dock_dispatches_range_metric_reports_context_and_quota_actions(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::cell::RefCell;
        struct TestActions {
            dock: State,
            seen: Rc<RefCell<Vec<DockAction>>>,
        }
        impl Render for TestActions {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let palette = crate::presentation::shell_palette("dark", true);
                let seen = self.seen.clone();
                div().w(px(358.)).p_3().child(render(
                    &self.dock,
                    Data {
                        usage: &Read::Unavailable,
                        projects: Some(&Read::Ready(vec![crate::usage::ReportBar {
                            key: Some("opaque::team/7".into()),
                            label: "Studio".into(),
                            total_tokens: 2000,
                            input_tokens: 1800,
                            output_tokens: 200,
                            bounds: Default::default(),
                            tokens_reported: true,
                            cost: Spend::Priced(4.50),
                            requests: 3,
                            workspace: None,
                            session_id: None,
                        }])),
                    },
                    Some(1),
                    palette,
                    Rc::new(move |action| seen.borrow_mut().push(action)),
                    window,
                    cx,
                ))
            }
        }
        let seen = Rc::new(RefCell::new(Vec::new()));
        let trace = seen.clone();
        let (_, cx) = cx.add_window_view(move |_, _| TestActions {
            dock: State::for_screen(17, Chosen::default()).unwrap(),
            seen: trace,
        });
        for (selector, expected) in [
            ("usage-dock-range-7d", DockAction::Range(LedgerRange::Days7)),
            (
                "usage-dock-metric-tokens",
                DockAction::Metric(LedgerMetric::Tokens),
            ),
            ("usage-dock-all-reports", DockAction::AllReports),
            ("usage-dock-context-link", DockAction::OpenContext),
            ("usage-dock-quotas-toggle", DockAction::ToggleQuotas),
            ("usage-dock-refresh", DockAction::Refresh),
            (
                "usage-dock-project-0",
                DockAction::Project("opaque::team/7".into()),
            ),
        ] {
            let bounds = cx.debug_bounds(selector).expect(selector);
            cx.simulate_click(bounds.center(), Default::default());
            assert_eq!(seen.borrow().last(), Some(&expected));
        }
    }

    #[gpui::test]
    fn empty_usage_dock_keeps_chart_frame_and_compact_density_without_fake_bars(
        cx: &mut gpui::TestAppContext,
    ) {
        struct EmptyDock {
            dock: State,
        }

        impl Render for EmptyDock {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let usage = Read::Ready(AtRevision {
                    revision: 1,
                    value: Report::default(),
                });
                div().w(px(358.)).h(px(640.)).child(render(
                    &self.dock,
                    Data {
                        usage: &usage,
                        projects: None,
                    },
                    Some(1),
                    crate::presentation::shell_palette("dark", false),
                    Rc::new(|_| {}),
                    window,
                    cx,
                ))
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| EmptyDock {
            dock: State::for_screen(16, Chosen::default()).unwrap(),
        });
        let bars = cx
            .debug_bounds("usage-dock-bars")
            .expect("empty usage dock chart frame");
        let total = cx
            .debug_bounds("usage-dock-total")
            .expect("usage dock headline total");
        assert!(
            bars.size.height >= px(100.),
            "chart frame should retain plot height on empty data, got {:?}",
            bars.size.height
        );
        let gap = bars.top() - total.bottom();
        assert!(
            gap <= px(10.),
            "compact v3 density between total and chart frame should be <= 10px, got {:?}",
            gap
        );
    }
}

#[cfg(test)]
mod quota_status_tests {
    use super::quota_status_label;

    #[test]
    fn a_provider_without_a_quota_window_names_the_missing_percentage() {
        assert_eq!(
            quota_status_label(None, Some("unsupported")),
            "Provider sent no percentage"
        );
        assert_eq!(
            quota_status_label(None, None),
            "Provider sent no percentage"
        );
        assert_eq!(quota_status_label(None, Some("error")), "error");
        assert_eq!(
            quota_status_label(Some(27.0), Some("unsupported")),
            "73% left"
        );
    }
}
