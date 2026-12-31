use std::{cmp::Ordering, collections::BTreeSet, rc::Rc, sync::Arc};

use gpui::{
    App, Div, Entity, FocusHandle, FontWeight, Pixels, Role, ScrollHandle, Stateful, Window, div,
    prelude::*, px, rgb,
};
use ycoding_client::wording::grouped;
use ycoding_schema::{
    LosslessString,
    feature_value::{Report, Row},
    schema::{Finite, NonNegativeInt},
};

use super::{SceneProbe, action_button_with_context, desk};
use crate::{
    gpui_host::{
        icons::{self, Icon},
        shell,
    },
    presentation::{ShellPalette, tokens},
    ui::Read,
    usage::{retained_row_target, utc_timestamp},
    view::safe_text,
};

const MISSING: &str = "not reported";

fn text(value: &LosslessString) -> &str {
    value.as_str().filter(|s| !s.is_empty()).unwrap_or(MISSING)
}

fn words(value: &LosslessString) -> String {
    text(value).replace('_', " ")
}

fn count(n: NonNegativeInt) -> String {
    grouped(n.get() as u64)
}

fn stamp(time: NonNegativeInt) -> String {
    utc_timestamp(time.get() as u64)
}

fn day(time: NonNegativeInt) -> String {
    stamp(time)
        .split_whitespace()
        .next()
        .unwrap_or(MISSING)
        .to_owned()
}

fn harness(row: &Row) -> bool {
    let id = text(&row.id);
    id == "service.harness" || id.starts_with("service.harness_") || id.starts_with("learning.")
}

fn counts(values: &[(&str, Option<NonNegativeInt>)]) -> Option<String> {
    let fields = values
        .iter()
        .filter_map(|(label, value)| value.map(|n| format!("{label} {}", count(n))))
        .collect::<Vec<_>>();
    (!fields.is_empty()).then(|| fields.join(" · "))
}

fn verified(row: &Row) -> String {
    match (row.verified, row.observations) {
        (Some(n), Some(total)) if total.get() > 0 => {
            format!("Verified {} of {}", count(n), count(total))
        }
        (Some(n), _) => format!("Verified {}", count(n)),
        _ => format!("Verified {MISSING}"),
    }
}

fn amount(value: Finite) -> String {
    format!("${}", value.get())
}

fn cost(row: &Row) -> Option<String> {
    let known = row.known_cost?;
    let incomplete = row.priced.zip(row.physical).is_some_and(|(p, n)| p < n)
        || row
            .cost_basis
            .as_ref()
            .is_some_and(|basis| text(basis).contains("incomplete"));
    Some(if incomplete {
        format!("{} · incomplete", amount(known))
    } else {
        amount(known)
    })
}

fn effect(row: &Row) -> Option<String> {
    let effect = row.effect?.get();
    let mut label = format!("Effect {effect:+}");
    if let (Some(lo), Some(hi)) = (row.lower, row.upper) {
        label.push_str(&format!(" [{} to {}]", lo.get(), hi.get()));
    }
    Some(label)
}

pub(super) fn receipt(row: &Row, date: Option<&str>) -> Vec<String> {
    let mut lines = vec![
        format!(
            "{} · v{} · {}",
            text(&row.id),
            count(row.version),
            words(&row.coverage)
        ),
        format!(
            "{} · {} · {}",
            words(&row.status),
            words(&row.basis),
            words(&row.unit)
        ),
    ];
    if let Some(reason) = &row.reason {
        lines.push(format!("Reason: {}", words(reason)));
    }
    lines.extend(effect(row));
    if let Some(uncertainty) = &row.uncertainty {
        lines.push(format!("Uncertainty: {}", text(uncertainty)));
    } else if row.effect.is_some() {
        lines.push(format!("Uncertainty {MISSING}"));
    }
    lines.push(text(&row.receipt).to_owned());
    lines.push(verified(row));
    lines.extend(counts(&[
        ("Observations", row.observations),
        ("Eligible", row.eligible),
        ("Assigned", row.assigned),
        ("Attempted", row.attempted),
        ("Exposed", row.exposed),
    ]));
    lines.extend(counts(&[
        ("Failed", row.failed),
        ("Cancelled", row.cancelled),
        ("Pending", row.pending),
        ("Unknown", row.unknown),
        ("Overlap", row.overlap),
    ]));
    for arm in row.arms.iter().flatten() {
        let facts = counts(&[
            ("Observations", Some(arm.observations)),
            ("Attempted", Some(arm.attempted)),
            ("Exposed", Some(arm.exposed)),
            ("Verified", arm.verified),
            ("Failed", arm.failed),
            ("Cancelled", arm.cancelled),
            ("Pending", arm.pending),
            ("Unknown", Some(arm.unknown)),
            ("Confirmed", arm.confirmed),
            ("Rejected", arm.rejected),
            ("Ambiguous", arm.ambiguous),
            ("Timed out", arm.timed_out),
            ("Evicted", arm.evicted),
            ("Recurring", arm.recurring),
            ("Path failures", arm.path_failures),
        ]);
        lines.push(format!(
            "{}: {}",
            words(&arm.name),
            facts.unwrap_or_default()
        ));
    }
    if harness(row) && row.id.as_str() != Some("learning.discovery") && row.arms.is_none() {
        lines.push("Harness² holdout outcomes and policy decisions are not reported here.".into());
    }
    lines.extend(counts(&[
        ("Logical requests", row.logical),
        ("Physical attempts", row.physical),
        ("Fallbacks", row.fallback),
    ]));
    lines.extend(counts(&[
        ("Usage reported", row.reported),
        ("Priced", row.priced),
    ]));
    if let Some(cost) = cost(row) {
        let basis = row
            .cost_basis
            .as_ref()
            .map(words)
            .unwrap_or_else(|| "basis not reported".into());
        lines.push(format!("Known subtotal {cost} · {basis}"));
    } else {
        lines.push("Cost not reported".into());
    }
    if let Some(value) = row.cost_per_verified {
        lines.push(format!("Cost per verified outcome {}", amount(value)));
    }
    let tokens = row.tokens.as_ref();
    if let Some(tokens) = tokens {
        lines.push(format!(
            "Reported tokens · Input {} · Output {}",
            tokens.input.get(),
            tokens.output.get()
        ));
    }
    let subtotal = |reported: Option<Finite>, normalized: Option<Finite>| match reported
        .or_else(|| normalized.filter(|n| n.get() > 0.))
    {
        Some(n) if n.get() == 0. => "0 reported".to_owned(),
        Some(n) => format!("≥{}", n.get()),
        None => MISSING.to_owned(),
    };
    lines.push(format!(
        "Reasoning {} · Cache read {} · Cache write {}",
        subtotal(None, tokens.map(|t| t.reasoning)),
        subtotal(row.cache_read_tokens, tokens.map(|t| t.cache.read)),
        subtotal(row.cache_write_tokens, tokens.map(|t| t.cache.write))
    ));
    lines.extend(counts(&[(
        "Estimated added context tokens",
        row.context_tokens,
    )]));
    lines.extend(counts(&[
        ("Latency samples", row.latency_samples),
        ("p50 ms", row.p50_ms),
        ("p95 ms", row.p95_ms),
        ("p99 ms", row.p99_ms),
    ]));
    for (label, value) in [
        ("Build", &row.build),
        ("Task class", &row.task_class),
        ("Provider", &row.provider_id),
        ("Model", &row.model_id),
        ("Route", &row.route),
    ] {
        if let Some(value) = value {
            lines.push(format!("{label}: {}", text(value)));
        }
    }
    for point in row.trend.iter().flatten() {
        let at = day(point.from);
        if date.is_some_and(|date| at != date) {
            continue;
        }
        let mut line = format!(
            "{at} UTC · {} {}",
            count(point.observations),
            if matches!(text(&row.id), "service.harness" | "service.recall") {
                "exposures"
            } else {
                "observations"
            }
        );
        if let Some(extra) = counts(&[("Failed", point.failed), ("Physical", point.physical)]) {
            line.push_str(&format!(" · {extra}"));
        }
        if let Some(known) = point.known_cost {
            line.push_str(&format!(" · Known subtotal {}", amount(known)));
        }
        lines.push(line);
    }
    lines
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Sort {
    #[default]
    Published,
    Name,
    Observations,
    Verified,
    Cost,
    Latency,
}

impl Sort {
    fn next(self) -> Self {
        match self {
            Self::Published => Self::Name,
            Self::Name => Self::Observations,
            Self::Observations => Self::Verified,
            Self::Verified => Self::Cost,
            Self::Cost => Self::Latency,
            Self::Latency => Self::Published,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Published => "Published order",
            Self::Name => "Feature",
            Self::Observations => "Observations",
            Self::Verified => "Verified",
            Self::Cost => "Known cost",
            Self::Latency => "p95 latency",
        }
    }

    fn compare(self, a: &Row, b: &Row, reversed: bool) -> Ordering {
        let direction = |order: Ordering| if reversed { order.reverse() } else { order };
        let metric = |r: &Row| {
            match self {
                Self::Observations => r.observations,
                Self::Verified => r.verified,
                Self::Latency => r.p95_ms,
                _ => None,
            }
            .map(|n| n.get() as f64)
        };
        let value = |r: &Row| {
            if self == Self::Cost {
                r.known_cost.map(Finite::get)
            } else {
                metric(r)
            }
        };
        match self {
            Self::Published => return Ordering::Equal,
            Self::Name => direction(a.label.cmp(&b.label)),
            _ => match (value(a), value(b)) {
                (Some(a), Some(b)) => direction(b.total_cmp(&a)),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            },
        }
        .then_with(|| a.id.cmp(&b.id))
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Dimension {
    Status,
    Version,
    Build,
    Task,
    Provider,
    Model,
    Route,
    Day,
}

impl Dimension {
    const ALL: [Self; 8] = [
        Self::Status,
        Self::Version,
        Self::Build,
        Self::Task,
        Self::Provider,
        Self::Model,
        Self::Route,
        Self::Day,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Status => "Evidence",
            Self::Version => "Feature revision",
            Self::Build => "Build",
            Self::Task => "Task class",
            Self::Provider => "Provider",
            Self::Model => "Model",
            Self::Route => "Route",
            Self::Day => "Trend day (UTC)",
        }
    }

    fn values(self, row: &Row) -> Vec<String> {
        let value = match self {
            Self::Status => return vec![words(&row.status)],
            Self::Version => return vec![format!("v{}", count(row.version))],
            Self::Build => &row.build,
            Self::Task => &row.task_class,
            Self::Provider => &row.provider_id,
            Self::Model => &row.model_id,
            Self::Route => &row.route,
            Self::Day => {
                return row
                    .trend
                    .iter()
                    .flatten()
                    .map(|point| day(point.from))
                    .collect();
            }
        };
        value.iter().map(|s| text(s).to_owned()).collect()
    }
}

#[derive(Default)]
struct Controls {
    open: bool,
    filters_open: bool,
    harness: bool,
    filters: std::collections::BTreeMap<Dimension, String>,
    sort: Sort,
    reversed: bool,
    selected: Option<String>,
    return_focus: Option<FocusHandle>,
    scroll: ScrollHandle,
    prior_ids: Vec<String>,
}

impl Controls {
    fn rows<'a>(&self, report: &'a Report) -> Vec<&'a Row> {
        let mut rows = report
            .rows
            .iter()
            .filter(|row| {
                (!self.harness || harness(row))
                    && self
                        .filters
                        .iter()
                        .all(|(dim, value)| dim.values(row).contains(value))
            })
            .collect::<Vec<_>>();
        if self.sort == Sort::Published && self.reversed {
            rows.reverse();
        } else if self.sort != Sort::Published {
            rows.sort_by(|a, b| self.sort.compare(a, b, self.reversed));
        }
        rows
    }
}

fn action(
    controls: &Entity<Controls>,
    id: &str,
    label: String,
    pressed: Option<bool>,
    colors: ShellPalette,
    change: impl Fn(&mut Controls) + 'static,
) -> Stateful<Div> {
    let controls = controls.clone();
    shell::text_action(
        action_button_with_context(
            format!("usage-features-{id}"),
            label.clone(),
            label,
            pressed,
            Rc::new(move |cx| {
                controls.update(cx, |state, cx| {
                    change(state);
                    cx.notify();
                })
            }),
        ),
        colors,
    )
    .min_w_0()
    .max_w_full()
}

fn toolbar(report: &Report, controls: &Entity<Controls>, colors: ShellPalette, cx: &App) -> Div {
    let state = controls.read(cx);
    let mut bar = div()
        .flex()
        .flex_wrap()
        .gap_1()
        .items_center()
        .child(action(
            controls,
            "sort",
            format!("Sort: {}", state.sort.label()),
            None,
            colors,
            |s| {
                s.sort = s.sort.next();
                s.reversed = false;
            },
        ))
        .child(action(
            controls,
            "reverse",
            "Reverse".into(),
            Some(state.reversed),
            colors,
            |s| s.reversed = !s.reversed,
        ));
    if report.rows.iter().any(harness) {
        bar = bar.child(action(
            controls,
            "harness",
            "Harness² only".into(),
            Some(state.harness),
            colors,
            |s| s.harness = !s.harness,
        ));
    }
    let filter = if state.filters.is_empty() {
        "Filters".into()
    } else {
        format!("Filters ({})", state.filters.len())
    };
    bar = bar.child(
        action(controls, "filters", filter, None, colors, |s| {
            s.filters_open = !s.filters_open
        })
        .aria_expanded(state.filters_open),
    );
    if !state.filters.is_empty() || state.harness {
        bar = bar.child(action(
            controls,
            "clear",
            "Clear filters".into(),
            None,
            colors,
            |s| {
                s.harness = false;
                s.filters.clear();
            },
        ));
    }
    if !state.filters_open {
        return bar;
    }
    let mut filters = div().flex().flex_wrap().gap_1().min_w_0();
    for dim in Dimension::ALL {
        let options = report
            .rows
            .iter()
            .flat_map(|row| dim.values(row))
            .collect::<BTreeSet<_>>();
        let current = state.filters.get(&dim);
        if options.is_empty() && current.is_none() {
            continue;
        }
        let next = options
            .into_iter()
            .find(|choice| current.is_none_or(|v| choice > v));
        let label = format!("{}: {}", dim.label(), current.map_or("Any", String::as_str));
        filters = filters.child(action(
            controls,
            dim.label(),
            label,
            Some(current.is_some()),
            colors,
            move |s| {
                if let Some(next) = &next {
                    s.filters.insert(dim, next.clone());
                } else {
                    s.filters.remove(&dim);
                }
            },
        ));
    }
    div().flex().flex_col().gap_1().child(bar).child(filters)
}

fn status_ink(state: &str, colors: ShellPalette) -> u32 {
    match state {
        "improved" => colors.success_ink,
        "regressed" | "unavailable" => colors.danger_ink,
        "partial" | "stale" | "legacy" | "mixed" | "insufficient_evidence" => colors.warning_ink,
        _ => colors.secondary_ink,
    }
}

fn summary(row: &Row) -> String {
    let mut facts = vec![words(&row.basis)];
    if let Some(observations) = row.observations {
        facts.push(format!("{} observations", count(observations)));
    }
    if row.verified.is_some() {
        facts.push(verified(row));
    }
    if let Some(cost) = cost(row) {
        facts.push(format!("Known subtotal {cost}"));
    }
    if let Some(latency) = row.p95_ms {
        facts.push(format!("p95 {} ms", count(latency)));
    }
    facts.join(" · ")
}

fn register(
    rows: &[&Row],
    controls: &Entity<Controls>,
    colors: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> (Stateful<Div>, Option<FocusHandle>) {
    let handles = Rc::new(
        rows.iter()
            .map(|row| {
                let id = text(&row.id).to_owned();
                let focus = window
                    .use_keyed_state(format!("feature-focus-{id}"), cx, |_, cx| {
                        cx.focus_handle().tab_stop(true)
                    })
                    .read(cx)
                    .clone();
                (id, focus)
            })
            .collect::<Vec<_>>(),
    );
    let height = window.rem_size().max(px(16.)) * 4.5;
    let page = rows.len().clamp(1, 4);
    controls.update(cx, |state, cx| {
        let scroll = &state.scroll;
        let (index, offset) = scroll.logical_scroll_top();
        let ids = handles.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        if state.prior_ids != ids {
            if let Some(next) = state
                .prior_ids
                .get(index)
                .and_then(|old| ids.iter().position(|id| id == old))
            {
                scroll.set_offset(gpui::point(px(0.), offset - height * next as f32));
            }
            if let Some(selected) = state
                .selected
                .as_ref()
                .and_then(|key| ids.iter().position(|id| id == key))
            {
                scroll.scroll_to_item(selected);
            }
            state.prior_ids = ids;
        }
        if let Some(focus) = state.return_focus.take() {
            window.focus(&focus, cx);
        }
    });
    let scroll = controls.read(cx).scroll.clone();
    let selected = controls.read(cx).selected.as_deref();
    let opener = handles
        .iter()
        .find(|(id, _)| selected == Some(id.as_str()))
        .map(|(_, focus)| focus.clone());
    let list = div()
        .id("usage-feature-list")
        .scene_probe("usage-feature-list")
        .debug_selector(|| "usage-feature-list".into())
        .role(Role::List)
        .aria_label("Feature comparison. Use arrow keys to move and Enter to inspect a receipt.")
        .flex()
        .flex_col()
        .min_w_0()
        .flex_1()
        .h(height * page as f32)
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .when(rows.is_empty(), |list| {
            list.child(
                div()
                    .p_3()
                    .child("No matching features. Clear filters to show all rows."),
            )
        });
    let entries = rows.iter().zip(handles.iter()).map(|(row, (id, focus))| {
        let active = selected == Some(id.as_str());
        let title = text(&row.label);
        let mut outcome = words(&row.status);
        if let Some(effect) = effect(row) {
            outcome.push_str(&format!(" · {effect}"));
        }
        let metrics = summary(row);
        let label = format!("{title}, {outcome}, {metrics}. View evidence receipt");
        let body = div()
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(colors.ink))
                            .child(title.to_owned()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_color(rgb(status_ink(text(&row.status), colors)))
                            .child(outcome),
                    )
                    .child(
                        desk::tabular(div())
                            .truncate()
                            .text_color(rgb(colors.secondary_ink))
                            .child(metrics),
                    ),
            )
            .child(icons::icon(
                Icon::ChevronRight,
                tokens::ICON_ROW,
                colors.current_ink,
            ));
        let key = id.clone();
        let selection = controls.clone();
        action_button_with_context(
            format!("usage-feature-{id}"),
            body,
            label,
            Some(active),
            Rc::new(move |cx| {
                selection.update(cx, |state, cx| {
                    state.selected = Some(key.clone());
                    cx.notify();
                })
            }),
        )
        .track_focus(focus)
        .aria_expanded(active)
        .flex()
        .items_center()
        .flex_none()
        .h(height)
        .px_2()
        .py_0()
        .min_w_0()
        .w_full()
        .rounded_none()
        .border_l_2()
        .border_color(rgb(if active {
            colors.accent_graphic
        } else {
            colors.divider
        }))
        .hover(move |style| style.bg(rgb(colors.hover)))
        .focus_visible(move |style| {
            style
                .border_color(rgb(colors.focus))
                .bg(rgb(colors.selected))
        })
    });
    let list = list.children(entries);
    let selection = controls.clone();
    let list = list.on_key_down(move |event, window, cx| {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let Some(index) = handles
            .iter()
            .position(|(_, handle)| handle.is_focused(window))
        else {
            return;
        };
        let Some(next) = retained_row_target(index, handles.len(), page, &event.keystroke.key)
        else {
            return;
        };
        let (id, focus) = &handles[next];
        window.focus(focus, cx);
        scroll.scroll_to_item(next);
        selection.update(cx, |state, cx| {
            state.selected = Some(id.clone());
            cx.notify();
        });
        cx.stop_propagation();
    });
    (list, opener)
}

fn detail(
    row: &Row,
    report: &Report,
    controls: &Entity<Controls>,
    selected: FocusHandle,
    colors: ShellPalette,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let id = text(&row.id);
    let title = text(&row.label);
    let date = controls
        .read(cx)
        .filters
        .get(&Dimension::Day)
        .map(String::as_str);
    let mut lines = receipt(row, date);
    lines.push(format!(
        "Legacy {} · Unknown {}",
        count(report.legacy),
        count(report.unknown)
    ));
    lines.extend(counts(&[("Dropped samples", report.dropped_samples)]));
    lines.push(format!(
        "Usage revision: {}",
        safe_text(text(&report.revision))
    ));
    let label = super::report_row_label(&format!("Evidence receipt for {title}"), &lines);
    let scroll = window
        .use_keyed_state(format!("feature-receipt-scroll-{id}"), cx, |_, _| {
            ScrollHandle::new()
        })
        .read(cx)
        .clone();
    let close = action(
        controls,
        "close",
        "Close".into(),
        None,
        colors,
        move |state| {
            state.selected = None;
            state.return_focus = Some(selected.clone());
        },
    )
    .aria_label("Close evidence receipt");
    let content = desk::tabular(div())
        .id("usage-feature-receipt")
        .scene_probe("usage-feature-receipt")
        .debug_selector(|| "usage-feature-receipt".into())
        .role(Role::Group)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(tokens::RADIUS_DETAIL))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |style| style.border_color(rgb(colors.focus)))
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .on_key_down(move |event, window, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let mut offset = scroll.offset();
            let page = scroll.bounds().size.height;
            offset.y = match event.keystroke.key.as_str() {
                "up" => offset.y + window.line_height(),
                "down" => offset.y - window.line_height(),
                "pageup" => offset.y + page,
                "pagedown" => offset.y - page,
                "home" => px(0.),
                "end" => -scroll.max_offset().y,
                _ => return,
            };
            scroll.set_offset(offset);
            window.refresh();
            cx.stop_propagation();
        })
        .children(
            lines
                .into_iter()
                .map(|line| div().min_w_0().flex_none().child(line)),
        );
    let selector = format!("usage-feature-detail-{id}");
    div()
        .id(selector.clone())
        .scene_probe(&selector)
        .debug_selector(move || selector)
        .flex()
        .flex_col()
        .min_w_0()
        .flex_1()
        .h(window.rem_size().max(px(16.)) * 18.)
        .bg(rgb(colors.recess))
        .rounded(px(tokens::RADIUS_CONTROL))
        .p_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_owned()),
                )
                .child(close),
        )
        .child(content)
}

fn metadata(report: &Report) -> String {
    let mut fields = vec!["Backend".to_owned()];
    match (report.from, report.to) {
        (Some(from), Some(to)) => fields.push(format!("{} – {} UTC", day(from), day(to))),
        (Some(from), None) => fields.push(format!("From {} UTC", day(from))),
        (None, Some(to)) => fields.push(format!("Through {} UTC", day(to))),
        _ => {}
    }
    fields.push(match text(&report.collection) {
        "disabled" => "Collection off".into(),
        "enabled" => "Collection on".into(),
        _ => "Collection undecided".into(),
    });
    fields.push(format!("Updated {}", stamp(report.as_of)));
    fields.join(" · ")
}

pub(super) fn panel(
    evidence: &Read<Arc<Report>>,
    stale: bool,
    colors: ShellPalette,
    width: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let controls = window.use_keyed_state("usage-feature-controls", cx, |_, _| Controls::default());
    let open = controls.read(cx).open;
    let (status, message) = match evidence {
        Read::Loading => ("loading", "Loading feature evidence".into()),
        Read::Unavailable => ("unavailable", "Feature evidence unavailable".into()),
        Read::Failed(reason) => ("unavailable", safe_text(reason)),
        Read::Ready(report) => {
            let status = text(&report.status);
            let label = words(&report.status);
            (
                status,
                if stale && status != "stale" {
                    format!("Stale · {label}")
                } else {
                    label
                },
            )
        }
    };
    let selector = format!("usage-features-{status}");
    let heading = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap_x_3()
        .gap_y_1()
        .child(
            div()
                .id("usage-feature-heading")
                .role(Role::Heading)
                .aria_label("Feature comparison")
                .font_weight(FontWeight::SEMIBOLD)
                .child("Feature comparison"),
        )
        .child(
            div()
                .id("usage-feature-status")
                .role(Role::Status)
                .aria_label(message.clone())
                .text_color(rgb(status_ink(
                    if stale && matches!(evidence, Read::Ready(_)) {
                        "stale"
                    } else {
                        status
                    },
                    colors,
                )))
                .child(message),
        );
    let mut panel = desk::sheet_card(colors)
        .id("usage-features")
        .scene_probe(&selector)
        .debug_selector(move || selector)
        .role(Role::Group)
        .aria_label("Feature comparison")
        .w_full()
        .flex_none()
        .text_size(gpui::rems(tokens::BODY.size / 16.))
        .line_height(gpui::rems(tokens::BODY.line / 16.))
        .text_color(rgb(colors.ink))
        .gap_2()
        .p_3();
    let Read::Ready(report) = evidence else {
        return panel.child(heading);
    };
    let toggle_focus = window
        .use_keyed_state("feature-toggle-focus", cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        })
        .read(cx)
        .clone();
    let toggle = action(
        &controls,
        "toggle",
        if open {
            "Hide comparison"
        } else {
            "Compare features"
        }
        .into(),
        None,
        colors,
        |s| s.open = !s.open,
    )
    .aria_expanded(open)
    .track_focus(&toggle_focus);
    let info = metadata(report);
    panel = panel
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(heading)
                .when(!report.rows.is_empty(), |head| head.child(toggle)),
        )
        .child(
            div()
                .id("usage-feature-publication")
                .role(Role::Group)
                .aria_label(info.clone())
                .font_family(desk::MONO)
                .text_color(rgb(colors.secondary_ink))
                .text_size(gpui::rems(0.75))
                .child(info),
        );
    if !open || report.rows.is_empty() {
        return panel;
    }
    let rows = controls.read(cx).rows(report);
    let selected = controls.read(cx).selected.clone();
    let selected = rows
        .iter()
        .copied()
        .find(|row| Some(text(&row.id)) == selected.as_deref());
    let (list, opener) = register(&rows, &controls, colors, window, cx);
    let narrow = width < window.rem_size().max(px(16.)) * 44.;
    let list = list.when(narrow, |list| list.flex_none().w_full());
    let mut body = div()
        .flex()
        .min_w_0()
        .gap_2()
        .when(narrow, |body| body.flex_col())
        .child(list);
    if let Some((row, focus)) = selected.zip(opener.clone()) {
        body = body.child(
            detail(row, report, &controls, focus, colors, window, cx)
                .when(narrow, |panel| panel.flex_none().w_full()),
        );
    }
    let filters = toolbar(report, &controls, colors, cx);
    panel.child(filters)
        .child(div().text_color(rgb(colors.secondary_ink)).child("Totals cover the published window. Trend days filter points only. Overlapping costs are not additive."))
        .child(body)
        .on_key_down(move |event, window, cx| {
            if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() { return; }
            cx.stop_propagation();
            if event.is_held { return; }
            controls.update(cx, |s, cx| {
                if let Some(focus) = &opener {
                    s.selected = None;
                    window.focus(focus, cx);
                } else {
                    s.open = false;
                    window.focus(&toggle_focus, cx);
                }
                cx.notify();
            });
        })
}
