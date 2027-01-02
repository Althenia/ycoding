use super::*;
use crate::terminal::{safe, trim_cells, wrap_words};
use std::cmp::Ordering;
use ycoding_schema::{
    DomainDecode, LosslessString,
    feature_value::{Arm, Report, Row},
    schema::{Finite, NonNegativeInt},
};

const FIELDS: [&str; 9] = [
    "Feature name",
    "Scope",
    "Build",
    "Task class",
    "Model",
    "Provider",
    "Route",
    "Feature revision",
    "Status",
];
const SORTS: [(Sort, &str); 3] = [
    (Sort::Key, "name"),
    (Sort::Steps, "samples"),
    (Sort::Cost, "cost"),
];
const MISSING: &str = "not reported";

#[derive(Default)]
pub(super) struct Comparison {
    pub(super) open: bool,
    pub(super) chart_due: bool,
    pub(super) range: Range,
    pub(super) invalid_range: bool,
    report: Option<Report>,
    problem: Option<&'static str>,
    filters: [Option<String>; FIELDS.len()],
    sort: Option<(Sort, bool)>,
    order: Vec<usize>,
    selected: Option<LosslessString>,
    offset: Cell<usize>,
    page: Cell<usize>,
}

pub(super) struct Receipt {
    id: LosslessString,
    version: NonNegativeInt,
    anchor: Cell<(usize, usize)>,
    learning: Option<Learning>,
}

struct Learning {
    publication: LosslessString,
    as_of: NonNegativeInt,
    version: NonNegativeInt,
    previous: (usize, usize),
}

fn text(value: &LosslessString) -> String {
    safe(value.as_str().filter(|s| !s.is_empty()).unwrap_or(MISSING))
}

fn words(value: &LosslessString) -> String {
    humanize(&text(value))
}

fn status(value: &LosslessString) -> (String, Color) {
    let ink = match value.as_str() {
        Some("regressed" | "unavailable") => ERROR,
        Some("improved") => SUCCESS,
        Some("insufficient_evidence" | "stale" | "partial" | "mixed" | "unknown") => WARNING,
        Some("measured") => INFO,
        _ => SUBDUED,
    };
    (words(value), ink)
}

fn count(n: NonNegativeInt) -> String {
    wording::grouped(n.get() as u64)
}

fn amount(value: Finite) -> String {
    format!("${}", value.get())
}

fn partial_cost(row: &Row) -> bool {
    row.priced
        .zip(row.physical)
        .is_some_and(|(priced, attempts)| priced < attempts)
        || row
            .cost_basis
            .as_ref()
            .and_then(LosslessString::as_str)
            .is_some_and(|basis| basis.ends_with("incomplete") || basis.ends_with("subtotal"))
}

fn cost(row: &Row) -> String {
    match row.known_cost {
        Some(value) if partial_cost(row) => format!("{} · incomplete", amount(value)),
        Some(value) => amount(value),
        None if row.priced.is_some_and(|n| n.get() == 0)
            && row.physical.is_some_and(|n| n.get() > 0) =>
        {
            wording::NOT_PRICED.to_owned()
        }
        None => MISSING.to_owned(),
    }
}

fn effect(row: &Row) -> String {
    row.effect
        .map_or_else(|| MISSING.to_owned(), |n| format!("{:+}", n.get()))
}

fn counts(items: &[(&str, Option<NonNegativeInt>)]) -> String {
    items
        .iter()
        .filter_map(|(label, n)| n.map(|n| format!("{label}: {}", count(n))))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn arm_counts(arm: &Arm) -> String {
    counts(&[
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
    ])
}

fn tokens(row: &Row) -> String {
    let tokens = row.tokens.as_ref();
    let subtotal = |observed: Option<Finite>, normalized: Option<Finite>| match observed
        .or_else(|| normalized.filter(|n| n.get() > 0.0))
        .map(Finite::get)
    {
        Some(0.0) => "0 reported".to_owned(),
        Some(n) if n.fract() == 0.0 => format!("≥{}", format_number(n)),
        Some(n) => format!("≥{n}"),
        None => MISSING.to_owned(),
    };
    let mut fields = Vec::new();
    if let Some(tokens) = tokens {
        fields.push(format!(
            "Reported input: {}",
            format_number(tokens.input.get())
        ));
        fields.push(format!(
            "Reported output: {}",
            format_number(tokens.output.get())
        ));
    } else if row.cache_read_tokens.is_none() && row.cache_write_tokens.is_none() {
        fields.push(format!("Tokens: {MISSING}"));
    }
    for (label, observed, normalized) in [
        ("Reasoning", None, tokens.map(|t| t.reasoning)),
        (
            "Cache read",
            row.cache_read_tokens,
            tokens.map(|t| t.cache.read),
        ),
        (
            "Cache write",
            row.cache_write_tokens,
            tokens.map(|t| t.cache.write),
        ),
    ] {
        fields.push(format!("{label}: {}", subtotal(observed, normalized)));
    }
    fields.join(" · ")
}

struct ReceiptLine {
    anchor: (usize, usize),
    cells: Vec<Glyph>,
}

fn discovery(report: &Report) -> Option<&Row> {
    report
        .rows
        .iter()
        .find(|row| row.id.as_str() == Some("learning.discovery"))
}

impl Receipt {
    fn position(&self, lines: &[ReceiptLine], page: usize) -> usize {
        lines
            .partition_point(|line| line.anchor <= self.anchor.get())
            .saturating_sub(1)
            .min(lines.len().saturating_sub(page))
    }
}

fn summary(row: &Row) -> String {
    let mut parts = vec![words(&row.basis), words(&row.unit)];
    if row.effect.is_some() {
        parts.push(format!("Effect: {}", effect(row)));
    }
    if let Some(n) = row.observations {
        parts.push(format!("{} observations", count(n)));
    }
    if let Some(n) = row.verified {
        parts.push(format!("{} verified", count(n)));
    }
    if let Some(n) = row.p95_ms {
        parts.push(format!("p95 {} ms", count(n)));
    }
    if row.known_cost.is_some() {
        parts.push(format!("Known: {}", cost(row)));
    }
    parts.join(" · ")
}

fn field(row: &Row, report: &Report, index: usize) -> Option<String> {
    let value = match index {
        0 => &row.label,
        1 => &report.scope,
        2 => row.build.as_ref()?,
        3 => row.task_class.as_ref()?,
        4 => row.model_id.as_ref()?,
        5 => row.provider_id.as_ref()?,
        6 => row.route.as_ref()?,
        7 => return Some(row.version.get().to_string()),
        8 => return Some(words(&row.status)),
        _ => return None,
    };
    (!value.is_empty()).then(|| text(value))
}

pub(super) fn filter_title(index: usize) -> String {
    format!("Filter by {}", FIELDS[index].to_lowercase())
}

fn compare(left: &Row, right: &Row, (sort, ascending): (Sort, bool)) -> Ordering {
    let directed = |order: Ordering| if ascending { order } else { order.reverse() };
    let numeric = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => directed(a.total_cmp(&b)),
        _ => b.is_some().cmp(&a.is_some()),
    };
    match sort {
        Sort::Key => directed(left.label.cmp(&right.label)),
        Sort::Steps => numeric(
            left.observations.map(|n| n.get() as f64),
            right.observations.map(|n| n.get() as f64),
        ),
        Sort::Cost => numeric(
            left.known_cost.map(Finite::get),
            right.known_cost.map(Finite::get),
        ),
        _ => Ordering::Equal,
    }
    .then_with(|| left.id.cmp(&right.id))
}

impl Comparison {
    pub(super) fn report_available(&self) -> bool {
        self.report.is_some()
    }

    pub(super) fn publish(&mut self, result: &mut io::Result<Value>) {
        let publication = match result {
            Ok(info) if info["status"] == "ready" => {
                let value = info.get_mut("features").map(Value::take);
                value
                    .and_then(|value| ycoding_client::to_json(wire::encode(value)).ok())
                    .and_then(|value| Report::decode(&value).ok())
                    .filter(|report| {
                        report
                            .revision
                            .as_str()
                            .is_some_and(|revision| info["revision"] == revision)
                            && (info["asOf"].as_i64() == Some(report.as_of.get())
                                || info["asOf"].as_f64().is_some_and(|n| {
                                    n.is_finite()
                                        && n.fract() == 0.0
                                        && n.abs() <= 9_007_199_254_740_991.0
                                        && n as i64 == report.as_of.get()
                                }))
                    })
                    .ok_or("No matching feature report for this dashboard update.")
            }
            Ok(info) if info["status"] == "preparing" => {
                self.report = None;
                self.problem = None;
                return;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.report = None;
                self.problem = None;
                return;
            }
            Ok(_) => Err("The dashboard is unavailable."),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                Err("Access to this dashboard was denied.")
            }
            Err(_) => Err("The dashboard could not be read."),
        };
        match publication {
            Ok(report) => {
                let previous = self.position().zip(self.selected.clone());
                self.problem = None;
                self.report = Some(report);
                self.reorder();
                if let Some((position, id)) = previous
                    && self.selected.as_ref() == Some(&id)
                    && let Some(next) = self.position()
                {
                    let row = position.saturating_sub(self.offset.get());
                    self.offset.set(next.saturating_sub(row));
                }
            }
            Err(problem) => {
                self.report = None;
                self.problem = Some(problem);
            }
        }
    }

    fn selected_row(&self) -> Option<&Row> {
        let id = self.selected.as_ref()?;
        self.report.as_ref()?.rows.iter().find(|row| &row.id == id)
    }

    fn position(&self) -> Option<usize> {
        let report = self.report.as_ref()?;
        let selected = self.selected.as_ref()?;
        self.order
            .iter()
            .position(|&index| &report.rows[index].id == selected)
    }

    fn reorder(&mut self) {
        let Some(report) = &self.report else { return };
        self.order = report
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                self.filters
                    .iter()
                    .enumerate()
                    .all(|(at, filter)| {
                        filter.as_ref().is_none_or(|filter| {
                            if at == 0 {
                                let query = filter.to_lowercase();
                                text(&row.label).to_lowercase().contains(&query)
                                    || text(&row.id).to_lowercase().contains(&query)
                            } else {
                                field(row, report, at)
                                    .is_some_and(|value| value.eq_ignore_ascii_case(filter))
                            }
                        })
                    })
                    .then_some(index)
            })
            .collect();
        if let Some(sort) = self.sort {
            self.order
                .sort_by(|&left, &right| compare(&report.rows[left], &report.rows[right], sort));
        }
        if self.position().is_none() {
            self.selected = self
                .order
                .first()
                .map(|&index| report.rows[index].id.clone());
            self.offset.set(0);
        }
    }

    pub(super) fn options(&self) -> Vec<SelectOption> {
        let option =
            |title: &str, value: Option<String>, description: Option<String>| SelectOption {
                title: title.to_owned(),
                description,
                category: String::new(),
                keywords: String::new(),
                current: value.is_some(),
                footer: value.unwrap_or_default(),
            };
        let mut options = FIELDS
            .iter()
            .enumerate()
            .map(|(index, title)| {
                let hint = self.report.as_ref().map(|report| {
                    if index == 0 {
                        return "Contains text or ID".to_owned();
                    }
                    let values = report
                        .rows
                        .iter()
                        .filter_map(|row| field(row, report, index))
                        .collect::<std::collections::BTreeSet<_>>();
                    if values.is_empty() {
                        return MISSING.to_owned();
                    }
                    values.into_iter().collect::<Vec<_>>().join(", ")
                });
                option(title, self.filters[index].clone(), hint)
            })
            .collect::<Vec<_>>();
        options.push(option(
            "Trend dates",
            (!matches!(self.range, Range::All)).then(|| self.range.label()),
            Some("Dated points only; totals unchanged".into()),
        ));
        options.push(option("Clear filters", None, None));
        options
    }

    pub(super) fn choose_filter(&mut self, index: usize) -> Option<Dialog> {
        if let Some(filter) = self.filters.get(index) {
            let mut value = Editor::default();
            value.insert(filter.as_deref().unwrap_or_default());
            return Some(Dialog::Filter(index, value));
        }
        if index == FIELDS.len() {
            return Some(Dialog::Range(self.range.index()));
        }
        self.filters = Default::default();
        self.set_range(Range::All);
        self.reorder();
        None
    }

    pub(super) fn filter(&mut self, index: usize, value: &str) {
        self.filters[index] = (!value.is_empty()).then(|| safe(value));
        self.reorder();
    }

    pub(super) fn set_range(&mut self, range: Range) {
        self.range = range;
        self.invalid_range = false;
    }

    fn move_selection(&mut self, key: Key) {
        let Some(index) = self.position() else { return };
        let last = self.order.len() - 1;
        let page = self.page.get().max(1);
        let next = match key {
            Key::Up => index.saturating_sub(1),
            Key::Down => index + 1,
            Key::PageUp => index.saturating_sub(page),
            Key::PageDown => index + page,
            Key::Home => 0,
            Key::End => last,
            _ => return,
        }
        .min(last);
        if let Some(report) = &self.report {
            self.selected = Some(report.rows[self.order[next]].id.clone());
        }
    }
}

impl Usage {
    pub(super) fn feature_scope(&self) -> String {
        self.features
            .report
            .as_ref()
            .map_or_else(String::new, |report| {
                format!("{} · {}", text(&report.scope), self.controls.zone.word())
            })
    }

    pub(super) fn feature_heading(&self, canvas: &mut Canvas) {
        let right = canvas.width.saturating_sub(3);
        let mut x = 3;
        let mut action = |key, binding: &str, label: &str| {
            let at = x;
            let hint = hints(&[(binding, label)]);
            let end = at + hint.len();
            if end <= right {
                canvas.place_from(at, 3, &hint);
                self.hit(3, at, end, Click::Key(key));
                x = end + 3;
            }
        };
        if !self.features.open {
            action(Key::Enter, "enter", "Features");
            let (state, ink) = match &self.features.report {
                Some(report) => status(&report.status),
                None if self.features.problem.is_some() => ("unavailable".into(), ERROR),
                None => ("loading".into(), WARNING),
            };
            canvas.draw(
                x,
                3,
                right,
                &[span(&trim_cells(&state, right.saturating_sub(x)), ink)],
            );
            return;
        }
        for (sort, name) in SORTS {
            let suffix = match self.features.sort {
                Some((key, true)) if key == sort => " ▲",
                Some((key, false)) if key == sort => " ▼",
                _ => "",
            };
            action(
                Key::Char(sort.bind()),
                &sort.bind().to_string(),
                &format!("{name}{suffix}"),
            );
        }
        action(
            Key::Char('f'),
            "f",
            if right < 44 { "filter" } else { "filters" },
        );
        if let Some(index) = self.features.position() {
            let position = format!("{} / {}", index + 1, self.features.order.len());
            let at = right.saturating_sub(position.len());
            if at >= x {
                canvas.draw(at, 3, right, &[span(&position, LABEL)]);
            }
        }
    }

    pub(super) fn feature_footer(&self, width: usize) -> (usize, Vec<Vec<Glyph>>) {
        let actions = [
            ("↑↓", "select"),
            ("enter", "receipt"),
            ("r", "refresh"),
            ("esc", "back"),
        ];
        let (mut rows, hits) = arrange(
            &actions.map(|item| hints(&[item])),
            &[],
            width.saturating_sub(6),
        );
        let top = self.size.get().1.saturating_sub(rows.len().max(3))
            + 3usize.saturating_sub(rows.len()) / 2;
        for ((row, x, len), key) in
            hits.into_iter()
                .skip(1)
                .zip([Key::Enter, Key::Char('r'), Key::Escape])
        {
            self.hit(top + row, x + 3, x + 3 + len, Click::Key(key));
        }
        for row in &mut rows {
            row.splice(..0, vec![Glyph::blank(); 3]);
        }
        (rows.len(), rows)
    }

    fn updated(&self, report: &Report) -> String {
        format!(
            "Updated {} {}",
            self.stamp(report.as_of.get() as f64),
            self.controls.zone.word()
        )
    }

    fn window(&self, report: &Report) -> String {
        let stamp = |ms: NonNegativeInt| self.stamp(ms.get() as f64);
        match (report.from, report.to) {
            (Some(from), Some(to)) => format!("Window: {} → {}", stamp(from), stamp(to)),
            (Some(from), None) => format!("Window from {}", stamp(from)),
            (None, Some(to)) => format!("Window to {}", stamp(to)),
            _ => format!("Window: {MISSING}"),
        }
    }

    fn evidence(&self, report: &Report, row: &Row) -> Vec<Span> {
        let (state, ink) = status(&row.status);
        let mut parts = vec![
            bold(&text(&row.label), TEXT),
            span(
                &format!("{state} · {} · {}", words(&row.basis), words(&row.coverage)),
                ink,
            ),
            span(
                &format!(
                    "{} · {} · {}",
                    text(&report.scope),
                    self.updated(report),
                    self.window(report)
                ),
                SUBDUED,
            ),
            span(
                &format!(
                    "{} · Feature revision: {} · Unit: {}",
                    text(&row.id),
                    row.version.get(),
                    words(&row.unit)
                ),
                SUBDUED,
            ),
        ];
        if let Some(reason) = &row.reason {
            parts.push(span(&format!("Reason: {}", words(reason)), TEXT));
        }
        let mut result = format!("Effect: {}", effect(row));
        if let Some(lower) = row.lower {
            result.push_str(&format!(" · Lower: {}", lower.get()));
        }
        if let Some(upper) = row.upper {
            result.push_str(&format!(" · Upper: {}", upper.get()));
        }
        result.push_str(&format!(
            " · Uncertainty: {}",
            row.uncertainty
                .as_ref()
                .map_or_else(|| MISSING.into(), text)
        ));
        parts.push(span(&result, TEXT));
        let dimensions = (2..=6)
            .filter_map(|index| {
                field(row, report, index).map(|value| format!("{}: {value}", FIELDS[index]))
            })
            .collect::<Vec<_>>();
        if !dimensions.is_empty() {
            parts.push(span(&dimensions.join(" · "), SUBDUED));
        }
        parts.push(span("EVIDENCE", LABEL));
        parts.push(span(&text(&row.receipt), TEXT));
        let observations = counts(&[
            ("Observations", row.observations),
            ("Eligible", row.eligible),
            ("Assigned", row.assigned),
            ("Attempted", row.attempted),
            ("Exposed", row.exposed),
            ("Overlap", row.overlap),
        ]);
        if !observations.is_empty() {
            parts.push(span(&observations, TEXT));
        }
        let mut outcomes = counts(&[
            ("Failed", row.failed),
            ("Cancelled", row.cancelled),
            ("Pending", row.pending),
            ("Unknown", row.unknown),
        ]);
        if let Some(verified) = row.verified {
            let mut label = format!("Verified: {}", count(verified));
            if let Some(total) = row.observations.filter(|n| n.get() > 0) {
                label.push_str(&format!(" of {}", count(total)));
            }
            if !outcomes.is_empty() {
                label.push_str(" · ");
            }
            outcomes.insert_str(0, &label);
        }
        if !outcomes.is_empty() {
            parts.push(span(&outcomes, TEXT));
        }
        if let Some(arms) = &row.arms {
            for arm in arms {
                parts.push(bold(&words(&arm.name), TEXT));
                parts.push(span(&arm_counts(arm), TEXT));
            }
        }
        parts.push(span("RESOURCES", LABEL));
        let attempts = counts(&[
            ("Logical requests", row.logical),
            ("Physical attempts", row.physical),
            ("Usage reported", row.reported),
            ("Priced", row.priced),
            ("Fallback", row.fallback),
            ("Added context tokens (estimate)", row.context_tokens),
        ]);
        if !attempts.is_empty() {
            parts.push(span(&attempts, TEXT));
        }
        let mut cost_line = format!("Known subtotal: {}", cost(row));
        if let Some(basis) = &row.cost_basis {
            cost_line.push_str(&format!(" · {}", words(basis)));
        }
        if let Some(cost) = row.cost_per_verified {
            cost_line.push_str(&format!(" · Per verified result: {}", amount(cost)));
        }
        parts.push(span(
            &cost_line,
            if partial_cost(row) { WARNING } else { TEXT },
        ));
        parts.push(span(&tokens(row), TEXT));
        let latency = counts(&[
            ("Samples", row.latency_samples),
            ("p50", row.p50_ms),
            ("p95", row.p95_ms),
            ("p99", row.p99_ms),
        ]);
        if !latency.is_empty() {
            parts.push(span(&format!("Latency (ms) · {latency}"), TEXT));
        }
        parts.push(span("Attributable CPU and memory: not reported", SUBDUED));
        if row.id.as_str() == Some("service.harness") {
            parts.push(span(
                "Exposure does not establish a learning outcome.",
                SUBDUED,
            ));
            if let Some(discovery) = discovery(report) {
                parts.push(span(
                    &format!("Learning · {}", text(&discovery.label)),
                    INFO,
                ));
            }
        }
        if matches!(
            row.id.as_str(),
            Some("learning.discovery" | "service.harness_trial" | "learning.comparison")
        ) {
            parts.push(span("LEARNING CONTROLS", LABEL));
            parts.push(span("Inspect from the Git root: ycoding-runtime harness learning or ycoding-runtime harness status.", TEXT));
            parts.push(span("To pause new trials, set harness.trials to false in global settings. This does not cancel a running trial.", SUBDUED));
            parts.push(span("To restore a previous learning policy, verify both revisions, then use ycoding-runtime harness revert-learning <current-revision> <previous-revision>.", SUBDUED));
        }
        if let Some(trend) = &row.trend {
            let dates = self
                .features
                .range
                .bounds_shifted(self.now(), 0, &self.controls.zone);
            let label = if dates.is_none() {
                "TREND".to_owned()
            } else {
                format!("TREND · {} · totals unchanged", self.features.range.label())
            };
            parts.push(span(&label, LABEL));
            let start = parts.len();
            let measure = if matches!(row.id.as_str(), Some("service.harness" | "service.recall")) {
                "Exposures"
            } else {
                "Observations"
            };
            for point in trend {
                let timestamp = point.from.get() as f64;
                if dates.is_some_and(|(from, to)| !(from..to).contains(&timestamp)) {
                    continue;
                }
                let figures = counts(&[
                    (measure, Some(point.observations)),
                    ("Failed", point.failed),
                    ("Physical", point.physical),
                ]);
                let mut line = format!("{} · {figures}", self.stamp(timestamp));
                if let Some(cost) = point.known_cost {
                    line.push_str(&format!(" · Known subtotal: {}", amount(cost)));
                }
                parts.push(span(&line, TEXT));
            }
            if parts.len() == start {
                parts.push(span("No dated points in this range.", SUBDUED));
            }
        } else if !matches!(self.features.range, Range::All) {
            parts.push(span(
                "No dated trend reported. Totals are unchanged.",
                SUBDUED,
            ));
        }
        parts.push(span("PUBLICATION", LABEL));
        let coverage = counts(&[
            ("Legacy", Some(report.legacy)),
            ("Unknown", Some(report.unknown)),
            ("Dropped samples", report.dropped_samples),
        ]);
        parts.push(span(
            &format!(
                "{} · Collection: {} · {coverage}",
                words(&report.status),
                words(&report.collection)
            ),
            SUBDUED,
        ));
        parts.push(span(
            &format!("Revision: {}", text(&report.revision)),
            SUBDUED,
        ));
        parts
    }

    fn receipt_source(&self, receipt: &Receipt) -> Option<(&Report, &Row)> {
        let report = self.features.report.as_ref()?;
        let row = self.features.selected_row()?;
        if row.id != receipt.id || row.version != receipt.version {
            return None;
        }
        Some((report, row))
    }

    pub(super) fn learning_link(&self, receipt: &Receipt) -> bool {
        receipt.learning.is_none()
            && self.receipt_source(receipt).is_some_and(|(report, row)| {
                row.id.as_str() == Some("service.harness") && discovery(report).is_some()
            })
    }

    pub(super) fn receipt_key(&self, mut receipt: Receipt, key: Key) -> Option<Dialog> {
        if key == Key::Escape {
            let learning = receipt.learning.take()?;
            receipt.anchor.set(learning.previous);
        } else if key == Key::Char('l') && self.learning_link(&receipt) {
            if let Some(report) = self.features.report.as_ref()
                && let Some(row) = discovery(report)
            {
                receipt.learning = Some(Learning {
                    publication: report.revision.clone(),
                    as_of: report.as_of,
                    version: row.version,
                    previous: receipt.anchor.replace((0, 0)),
                });
            }
        } else {
            self.scroll_receipt(&receipt, key);
        }
        Some(Dialog::Receipt(receipt))
    }

    fn receipt_lines(&self, receipt: &Receipt) -> Vec<ReceiptLine> {
        let width = crate::dialog::palette_geometry(self.size.get())
            .2
            .saturating_sub(6)
            .max(1);
        let source = self.receipt_source(receipt).and_then(|(report, row)| {
            let Some(link) = &receipt.learning else {
                return Some((report, row));
            };
            let linked = discovery(report)?;
            (link.publication == report.revision
                && link.as_of == report.as_of
                && link.version == linked.version)
                .then_some((report, linked))
        });
        let parts = match source {
            Some((report, row)) => self.evidence(report, row),
            None if self.features.report.is_none() && self.features.problem.is_none() => {
                vec![span("Loading feature evidence", WARNING)]
            }
            _ => vec![span(
                "This receipt is unavailable in the current publication.",
                ERROR,
            )],
        };
        let mut lines = Vec::new();
        for (part, (value, ink, strong)) in parts.into_iter().enumerate() {
            let mut offset = 0;
            for line in wrap_words(&value, width) {
                let cells = glyphs(&[styled(&line, ink, strong)]);
                lines.push(ReceiptLine {
                    anchor: (part, offset),
                    cells: if ink == LABEL {
                        ruled(cells, width)
                    } else {
                        cells
                    },
                });
                offset += line.split_whitespace().map(str::len).sum::<usize>();
            }
        }
        lines
    }

    fn scroll_receipt(&self, receipt: &Receipt, key: Key) {
        let lines = self.receipt_lines(receipt);
        let page = self.details_viewport().max(1);
        let current = receipt.position(&lines, page);
        let limit = lines.len().saturating_sub(page);
        let next = match key {
            Key::Up => current.saturating_sub(1),
            Key::Down => current + 1,
            Key::PageUp => current.saturating_sub(page),
            Key::PageDown => current + page,
            Key::Home => 0,
            Key::End => limit,
            _ => return,
        }
        .min(limit);
        if let Some(line) = lines.get(next) {
            receipt.anchor.set(line.anchor);
        }
    }

    pub(super) fn receipt_panel(&self, receipt: &Receipt, size: (usize, usize)) -> Panel {
        let (_, _, width, _) = crate::dialog::palette_geometry(size);
        let lines = self.receipt_lines(receipt);
        let viewport = self.details_viewport().min(lines.len());
        let start = receipt.position(&lines, viewport);
        let height = crate::dialog::bounded_height(size.1, viewport + 4);
        let mut canvas = Canvas::new(width, height);
        for index in 0..height {
            canvas.fill(index, PANEL);
        }
        canvas.draw(
            3,
            1,
            width.saturating_sub(8),
            &[bold("Evidence receipt", TEXT)],
        );
        canvas.draw(width.saturating_sub(7), 1, width, &[span("esc", SUBDUED)]);
        for (index, line) in lines.iter().skip(start).take(viewport).enumerate() {
            canvas.place_from(3, 2 + index, &line.cells);
        }
        let mut hint = if lines.len() > viewport {
            format!(
                "PgUp/PgDn scroll · {}–{} of {}",
                start + 1,
                start + viewport,
                lines.len()
            )
        } else {
            "esc back".to_owned()
        };
        if self.learning_link(receipt) {
            hint.insert_str(0, "l Learning   ");
        }
        canvas.draw(
            3,
            viewport + 2,
            width.saturating_sub(3),
            &[span(&hint, SUBDUED)],
        );
        Panel {
            x: 0,
            y: 0,
            width,
            lines: canvas.frame().lines,
            cursor: None,
        }
        .centered(size)
    }

    pub(super) fn draw_features(&self, canvas: &mut Canvas, top: usize, bottom: usize) {
        let features = &self.features;
        let inner = canvas.width.saturating_sub(6);
        let right = inner + 3;
        let mut y = top;
        let mut line = |spans: &[Span]| {
            if y < bottom {
                canvas.draw(3, y, right, spans);
                y += 1;
            }
        };
        let Some(report) = &features.report else {
            if let Some(problem) = features.problem {
                line(&[bold("▌ Feature evidence unavailable", ERROR)]);
                for message in wrap_words(problem, inner) {
                    line(&[span(&message, SUBDUED)]);
                }
                line(&[span("Press r to read the prepared report.", SUBDUED)]);
            } else {
                line(&[bold("▌ Loading feature evidence", WARNING)]);
                line(&[span("Waiting for the prepared dashboard.", SUBDUED)]);
            }
            return;
        };
        let (state, ink) = status(&report.status);
        let collection = format!("Collection: {}", words(&report.collection));
        let update = self.updated(report);
        let update_ink = if self.loading { WARNING } else { SUBDUED };
        let mut header = vec![bold(&state, ink)];
        if cell_width(&state) + 3 + collection.len() > inner {
            line(&header);
            header.clear();
        } else {
            header.push(span("   ", SUBDUED));
        }
        header.push(span(&collection, TEXT));
        let header_len = header.iter().map(|part| cell_width(&part.0)).sum::<usize>();
        if header_len + update.len() + 3 <= inner {
            header.push(span(&pad_start(&update, inner - header_len), update_ink));
            line(&header);
        } else {
            line(&header);
            line(&[span(&update, update_ink)]);
        }
        if inner >= 72 {
            let scope = format!(
                "{}   Legacy: {} · Unknown: {}",
                self.window(report),
                count(report.legacy),
                count(report.unknown)
            );
            line(&[span(&trim_cells(&scope, inner), SUBDUED)]);
        }
        let mut filters = features
            .filters
            .iter()
            .enumerate()
            .filter_map(|(i, value)| value.as_ref().map(|v| format!("{}: {v}", FIELDS[i])))
            .collect::<Vec<_>>();
        if !matches!(features.range, Range::All) {
            filters.push(format!("Trend only: {}", features.range.label()));
        }
        if !filters.is_empty() {
            line(&[span(&trim_cells(&filters.join(" · "), inner), INFO)]);
        }
        if features.invalid_range {
            line(&[span("Use YYYY-MM-DD..YYYY-MM-DD (To excluded)", ERROR)]);
        }
        if features.order.is_empty() {
            let empty = if report.rows.is_empty() {
                "No published feature rows"
            } else {
                "No features match these filters"
            };
            line(&[bold(empty, TEXT)]);
            line(&[span("f filters", SUBDUED)]);
            return;
        }
        let remaining = bottom.saturating_sub(y);
        if remaining == 0 {
            return;
        }
        let wide = inner >= 72;
        let stride = if wide || remaining < 2 { 1 } else { 2 };
        let mut label_width = inner.saturating_sub(2 + 23 + 10 + 10);
        let mut reserve = |width: usize, present: bool| {
            if present && label_width >= 23 + width {
                label_width -= width;
                return true;
            }
            false
        };
        let with_effect = reserve(10, report.rows.iter().any(|row| row.effect.is_some()));
        let with_cost = reserve(
            23,
            report
                .rows
                .iter()
                .any(|row| row.known_cost.is_some() || row.priced.is_some()),
        );
        let with_basis = reserve(22, true);
        let columns = |canvas: &mut Canvas, y: usize, row: Option<&Row>, selected: bool| {
            let mut x = 5;
            let mut cell = |width: usize, title: &str, value: String, ink: Color, numeric: bool| {
                let label = match row {
                    None => title.to_owned(),
                    Some(_) if numeric && cell_width(&value) > width => "…".to_owned(),
                    Some(_) => trim_cells(&value, width),
                };
                let at = if numeric {
                    x + width.saturating_sub(cell_width(&label))
                } else {
                    x
                };
                canvas.draw(
                    at,
                    y,
                    x + width,
                    &[styled(
                        &label,
                        if row.is_none() { LABEL } else { ink },
                        selected,
                    )],
                );
                x += width + 1;
            };
            cell(
                label_width.saturating_sub(1),
                "FEATURE",
                row.map_or_else(String::new, |r| text(&r.label)),
                TEXT,
                false,
            );
            let (state, ink) = row.map_or_else(|| (String::new(), LABEL), |r| status(&r.status));
            cell(22, "RESULT", state, ink, false);
            if with_basis {
                cell(
                    21,
                    "BASIS",
                    row.map_or_else(String::new, |r| words(&r.basis)),
                    SUBDUED,
                    false,
                );
            }
            if with_effect {
                cell(
                    9,
                    "EFFECT",
                    row.filter(|r| r.effect.is_some())
                        .map_or_else(String::new, effect),
                    TEXT,
                    true,
                );
            }
            cell(
                9,
                "SAMPLES",
                row.and_then(|r| r.observations)
                    .map_or_else(String::new, count),
                TEXT,
                true,
            );
            cell(
                9,
                "VERIFIED",
                row.and_then(|r| r.verified).map_or_else(String::new, count),
                TEXT,
                true,
            );
            if with_cost {
                cell(
                    22,
                    "KNOWN COST",
                    row.map_or_else(String::new, cost),
                    SUBDUED,
                    true,
                );
            }
        };
        if wide && remaining > 1 {
            columns(canvas, y, None, false);
            y += 1;
        }
        let preview = bottom.saturating_sub(y) >= 4 * stride + 2;
        let page = (bottom.saturating_sub(y + 2 * usize::from(preview)) / stride).max(1);
        let selected = features.position().unwrap_or(0);
        let offset = features
            .offset
            .get()
            .min(features.order.len().saturating_sub(page))
            .min(selected)
            .max((selected + 1).saturating_sub(page));
        features.offset.set(offset);
        features.page.set(page);
        for (position, &index) in features.order.iter().enumerate().skip(offset).take(page) {
            let row = &report.rows[index];
            let chosen = position == selected;
            for line in y..y + stride {
                if chosen {
                    canvas.fill_span(3, right, line, SELECTED);
                    canvas.draw(3, line, right, &[bold("▌", ACTIVE)]);
                }
                self.hit(line, 3, right, Click::Feature(row.id.clone()));
            }
            if wide {
                columns(canvas, y, Some(row), chosen);
            } else {
                let width = inner.saturating_sub(2);
                let (state, ink) = status(&row.status);
                let label = trim_cells(&text(&row.label), width);
                canvas.draw(5, y, right, &[styled(&label, TEXT, chosen)]);
                if stride == 2 {
                    let mut result = state;
                    if row.effect.is_some() {
                        result.push_str(&format!(" · {}", effect(row)));
                    }
                    if let Some(n) = row.observations {
                        let suffix = format!(" · {} samples", count(n));
                        if cell_width(&result) + suffix.len() <= width {
                            result.push_str(&suffix);
                        }
                    }
                    canvas.draw(5, y + 1, right, &[span(&trim_cells(&result, width), ink)]);
                }
            }
            y += stride;
        }
        if preview && let Some(row) = features.selected_row() {
            let heading = format!("{} · {}", text(&row.label), words(&row.coverage));
            canvas.place_from(
                3,
                y,
                &ruled(glyphs(&[span(&trim_cells(&heading, inner), LABEL)]), inner),
            );
            canvas.draw(
                3,
                y + 1,
                right,
                &[span(&trim_cells(&summary(row), inner), TEXT)],
            );
        }
    }

    pub(super) fn select_feature(&mut self, id: LosslessString) {
        if !self.features.open
            || self.features.report.as_ref().is_none_or(|report| {
                !self
                    .features
                    .order
                    .iter()
                    .any(|&index| report.rows[index].id == id)
            })
        {
            return;
        }
        if self.features.selected.as_ref() == Some(&id) {
            self.open_receipt();
        } else {
            self.features.selected = Some(id);
        }
    }

    fn open_receipt(&mut self) {
        if let Some(row) = self.features.selected_row() {
            self.dialog = Some(Dialog::Receipt(Receipt {
                id: row.id.clone(),
                version: row.version,
                anchor: Cell::new((0, 0)),
                learning: None,
            }));
        }
    }

    pub(super) fn feature_key(&mut self, key: Key) -> Vec<Request> {
        match key {
            Key::Escape => {
                self.features.open = false;
                if std::mem::take(&mut self.features.chart_due) {
                    return self.chart_refresh().into_iter().collect();
                }
            }
            Key::Enter => self.open_receipt(),
            Key::Char('r') if !self.loading => {
                return self.refresh(false, false).into_iter().collect();
            }
            Key::Char('f') => self.open_group(),
            Key::Char(key) => {
                if let Some(&(next, _)) = SORTS.iter().find(|(sort, _)| sort.bind() == key) {
                    let sort = self
                        .features
                        .sort
                        .map_or((next, next == Sort::Key), |current| {
                            Sort::toggle(current, next)
                        });
                    self.features.sort = Some(sort);
                    self.features.reorder();
                }
            }
            key => self.features.move_selection(key),
        }
        Vec::new()
    }
}
