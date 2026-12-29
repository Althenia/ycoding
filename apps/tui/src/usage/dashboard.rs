use super::*;

pub(super) const METRICS: [&str; 3] = ["Tokens", "Cost", "Requests"];
pub(super) const METRIC_KEY: char = 'n';
pub(super) const TABLE_KEY: char = 'v';
const BAR_HEIGHT: usize = 5;
const NOT_REPORTED: &str = "not reported";

pub(super) struct Bar {
    pub(super) label: String,
    pub(super) value: Option<f64>,
    lower_bound: bool,
}

pub(super) fn cards(items: &[(&str, String)], width: usize) -> Vec<Vec<Glyph>> {
    noted_cards(items, &[], width)
}

pub(super) fn noted_cards(
    items: &[(&str, String)],
    notes: &[&str],
    width: usize,
) -> Vec<Vec<Glyph>> {
    let per = if width >= 44 { items.len().max(1) } else { 1 };
    let card = (width.saturating_sub(per - 1) / per).max(4);
    let inner = card - 4;
    let mut rows = Vec::new();
    for (row, chunk) in items.chunks(per).enumerate() {
        let note = |index: usize| notes.get(row * per + index).copied().unwrap_or_default();
        let noted = (0..chunk.len()).any(|index| !note(index).is_empty());
        let mut lines = vec![Vec::new(); 4 + usize::from(noted)];
        for (index, (label, value)) in chunk.iter().enumerate() {
            if index > 0 {
                lines.iter_mut().for_each(|line| line.push(Glyph::blank()));
            }
            let edge = |left: &str, right: &str| {
                glyphs(&[span(
                    &format!("{left}{}{right}", "─".repeat(card - 2)),
                    BORDER,
                )])
            };
            let body = |text: Span| {
                let used = cell_width(&text.0);
                let mut cells = glyphs(&[span("│ ", BORDER), text]);
                cells.extend((used..inner).map(|_| Glyph::blank()));
                cells.extend(glyphs(&[span(" │", BORDER)]));
                cells
            };
            lines[0].extend(edge("┌", "┐"));
            lines[1].extend(body(span(&truncate(label, inner), SUBDUED)));
            lines[2].extend(body(bold(&truncate(value, inner), TEXT)));
            if noted {
                lines[3].extend(body(span(&truncate(note(index), inner), SUBDUED)));
            }
            lines[3 + usize::from(noted)].extend(edge("└", "┘"));
        }
        rows.extend(lines);
    }
    rows
}

pub(super) fn limit_card(
    name: &str,
    left: Option<f64>,
    note: &str,
    width: usize,
) -> Vec<Vec<Glyph>> {
    let card = width.max(8);
    let inner = card - 4;
    let edge = |from: &str, to: &str| {
        glyphs(&[span(&format!("{from}{}{to}", "─".repeat(card - 2)), BORDER)])
    };
    let body = |content: Vec<Glyph>| {
        let used = content.len();
        let mut cells = glyphs(&[span("│ ", BORDER)]);
        cells.extend(content);
        cells.extend((used..inner).map(|_| Glyph::blank()));
        cells.extend(glyphs(&[span(" │", BORDER)]));
        cells
    };
    let value = left.map_or_else(
        || NOT_REPORTED.to_owned(),
        |left| format!("{}% left", to_fixed(left, 0)),
    );
    let room = inner.saturating_sub(cell_width(&value) + 1);
    let name = truncate(name, room.max(1));
    let gap = inner.saturating_sub(cell_width(&name) + cell_width(&value));
    let filled = left.map_or(0, |left| (left / 100.0 * inner as f64).round() as usize);
    vec![
        edge("┌", "┐"),
        body(glyphs(&[
            bold(&name, TEXT),
            span(&" ".repeat(gap), SUBDUED),
            span(&value, SUCCESS),
        ])),
        body(
            (0..inner)
                .map(|at| {
                    if at < filled {
                        Glyph::new("▔", SUCCESS, false)
                    } else {
                        Glyph::new("▔", SEPARATOR, false)
                    }
                })
                .collect(),
        ),
        body(glyphs(&[span(&truncate(note, inner), SUBDUED)])),
        edge("└", "┘"),
    ]
}

fn longest_task(report: &Value, rows: &[Value]) -> String {
    let complete = report["rowCount"]
        .as_u64()
        .is_some_and(|count| count <= rows.len() as u64);
    rows.iter()
        .filter(|_| complete)
        .filter_map(|row| Some((row["duration"]["milliseconds"].as_u64()?, row)))
        .max_by_key(|(milliseconds, _)| *milliseconds)
        .map_or_else(
            || NOT_REPORTED.to_owned(),
            |(_, row)| super::task_duration(row),
        )
}

pub(super) fn last_success(at: Option<f64>, now: f64) -> String {
    match at {
        Some(at) => {
            let minutes = ((now - at).max(0.0) / 60_000.0).floor() as u64;
            let unit = if minutes == 1 { "minute" } else { "minutes" };
            format!("Last successful read {minutes} {unit} ago")
        }
        None => "Last successful read not reported".to_owned(),
    }
}

pub(super) fn tabs(metric: usize) -> (Vec<Glyph>, Vec<(usize, usize)>) {
    let mut cells = Vec::new();
    let mut places = Vec::new();
    for (index, name) in METRICS.iter().enumerate() {
        if index > 0 {
            cells.extend(glyphs(&[span("   ", SUBDUED)]));
        }
        let from = cells.len();
        cells.extend(glyphs(&[if index == metric {
            bold(name, INFO)
        } else {
            span(name, SUBDUED)
        }]));
        places.push((from, cells.len()));
    }
    cells.extend(glyphs(&[
        span("   ", SUBDUED),
        bold(&METRIC_KEY.to_string(), TEXT),
        span(" next", SUBDUED),
    ]));
    (cells, places)
}

pub(super) fn metric_value(row: &Value, metric: usize) -> Option<f64> {
    match metric {
        1 => measured(row, Sort::Cost),
        2 => measured(row, Sort::Steps),
        _ => measured(row, Sort::Tokens),
    }
}

pub(super) fn metric_text(value: Option<f64>, metric: usize) -> String {
    match (value, metric) {
        (None, _) => NOT_REPORTED.to_owned(),
        (Some(value), 1) => money(value),
        (Some(value), 2) => format!("{} requests", format_number(value)),
        (Some(value), _) => format!("{} tokens", compact_number(value)),
    }
}

pub(super) fn bars(items: &[Bar], metric: usize, chosen: usize, width: usize) -> Vec<Vec<Glyph>> {
    if items.is_empty() {
        return vec![glyphs(&[span("nothing recorded", SUBDUED)])];
    }
    let slot = (width / items.len()).clamp(2, 10);
    let shown = (width / slot).max(1).min(items.len());
    let first = items.len().saturating_sub(shown).min(chosen);
    let visible = &items[first..first + shown];
    let peak = visible
        .iter()
        .filter_map(|bar| bar.value)
        .fold(0.0, f64::max);
    let bar_width = (slot - 1).min(6);
    let mut rows = Vec::new();
    for level in (1..=BAR_HEIGHT).rev() {
        let mut cells = Vec::new();
        for (index, bar) in visible.iter().enumerate() {
            let height = match bar.value {
                Some(value) if value > 0.0 && peak > 0.0 => {
                    ((value / peak * BAR_HEIGHT as f64).ceil() as usize).max(1)
                }
                _ => 0,
            };
            let (symbol, ink) = if level <= height {
                (
                    "▆",
                    if first + index == chosen {
                        INFO
                    } else {
                        SUCCESS
                    },
                )
            } else if level == 1 {
                ("·", SEPARATOR)
            } else {
                (" ", SUBDUED)
            };
            cells.extend((0..bar_width).map(|_| Glyph::new(symbol, ink, false)));
            cells.extend((bar_width..slot).map(|_| Glyph::blank()));
        }
        rows.push(cells);
    }
    let mut axis = Vec::new();
    for (index, bar) in visible.iter().enumerate() {
        let ink = if first + index == chosen { INFO } else { LABEL };
        axis.push(span(&pad_end(&truncate(&bar.label, slot - 1), slot), ink));
    }
    rows.push(glyphs(&axis));
    if let Some(bar) = items.get(chosen) {
        let value = metric_text(bar.value, metric);
        let value = if bar.lower_bound && bar.value.is_some() {
            format!("≥{value}")
        } else {
            value
        };
        let room = width.saturating_sub(cell_width(&value) + 2);
        let label = truncate(&bar.label, room.max(1));
        let gap = width.saturating_sub(cell_width(&label) + cell_width(&value));
        rows.push(glyphs(&[
            bold(&label, TEXT),
            span(&" ".repeat(gap), SUBDUED),
            span(&value, SUCCESS),
        ]));
    }
    rows
}

fn bar_label(row: &Value, group: &str) -> String {
    let key = wire::field(row, "key").unwrap_or("");
    match group {
        "day" => key.get(5..10).unwrap_or(key).to_owned(),
        "hour" => key.get(11..16).unwrap_or(key).to_owned(),
        "month" => key.get(..7).unwrap_or(key).to_owned(),
        _ if row["model"].is_object() => wire::field(&row["model"], "id").unwrap_or("").to_owned(),
        _ => report_label(row, group),
    }
}

fn largest(rows: &[Value], metric: usize) -> Option<&Value> {
    rows.iter()
        .filter(|row| metric_value(row, metric).is_some())
        .max_by(|left, right| {
            metric_value(left, metric)
                .unwrap_or(0.0)
                .total_cmp(&metric_value(right, metric).unwrap_or(0.0))
        })
}

pub(super) fn performance(total: &Value) -> [(&'static str, String); 3] {
    let speed = &total["speed"];
    let missing = || NOT_REPORTED.to_owned();
    let first = speed["firstOutputP50Ms"]
        .as_f64()
        .map_or_else(missing, |value| format!("{} ms", format_number(value)));
    let rate = speed["outputTokensPerSecond"]
        .as_f64()
        .map_or_else(missing, |value| format!("{} tok/s", to_fixed(value, 1)));
    let read = cache_read(total, compact_number);
    [
        ("First token", first),
        ("Output per second", rate),
        ("Cache read", or_missing(read)),
    ]
}

impl Usage {
    fn summary_cards(&self, report: &Value, group: &str) -> Vec<(&'static str, String)> {
        let rows = report["rows"].as_array().map_or(&[][..], Vec::as_slice);
        let total = &report["total"];
        let count = report["rowCount"]
            .as_f64()
            .map_or_else(|| NOT_REPORTED.to_owned(), format_number);
        let named = |row: Option<&Value>| {
            row.map_or_else(|| NOT_REPORTED.to_owned(), |row| bar_label(row, group))
        };
        let distinct = |field: &str| {
            let values = rows
                .iter()
                .filter_map(|row| row["model"][field].as_str())
                .collect::<std::collections::BTreeSet<_>>();
            if values.is_empty() {
                NOT_REPORTED.to_owned()
            } else {
                values.len().to_string()
            }
        };
        match group {
            "day" => {
                let tokens = token_total(total, compact_number);
                let average = report["rowCount"]
                    .as_f64()
                    .filter(|count| *count > 0.0 && !tokens.is_empty())
                    .map_or_else(
                        || NOT_REPORTED.to_owned(),
                        |count| {
                            let bound = if token_lower_bound(total, known_tokens(total)) {
                                "≥"
                            } else {
                                ""
                            };
                            format!(
                                "{bound}{} tokens",
                                compact_number(known_tokens(total) / count)
                            )
                        },
                    );
                vec![
                    ("Daily average", average),
                    ("Most active", named(largest(rows, 0))),
                ]
            }
            "hour" => vec![
                ("Busiest hour", named(largest(rows, 0))),
                (
                    "Peak requests",
                    metric_text(largest(rows, 2).and_then(|row| metric_value(row, 2)), 2),
                ),
            ],
            "month" => vec![
                (
                    "Monthly spend",
                    or_missing(
                        rows.iter()
                            .max_by_key(|row| wire::field(row, "key").map(str::to_owned))
                            .map(table_cost)
                            .unwrap_or_default(),
                    ),
                ),
                ("Providers", distinct("providerID")),
            ],
            "session" => vec![("Sessions", count), ("Active", self.active_count())],
            "project" => vec![("Projects", count), ("Machines", NOT_REPORTED.to_owned())],
            "agent" => vec![("Agents", count), ("Active hosts", NOT_REPORTED.to_owned())],
            "prompt" => vec![
                ("Turns", count),
                (
                    "Cached input",
                    or_missing(cache_read(total, compact_number)),
                ),
            ],
            "task" => vec![("Tasks", count), ("Longest", longest_task(report, rows))],
            _ => {
                let top = match group {
                    "provider" => "Top provider",
                    "profile" => "Top profile",
                    _ => "Top model",
                };
                vec![
                    (top, named(largest(rows, 0))),
                    ("Profiles", distinct("profile")),
                ]
            }
        }
    }

    fn active_count(&self) -> String {
        self.live
            .as_ref()
            .and_then(|live| live["active"].as_f64())
            .map_or_else(|| NOT_REPORTED.to_owned(), format_number)
    }

    pub(super) fn activity(&self, width: usize) -> Vec<Vec<Glyph>> {
        let mut lines = vec![glyphs(&[bold("Activity", TEXT)]), tabs(self.metric).0];
        match self.day_rows() {
            Some(rows) if !rows.is_empty() => {
                let items = rows
                    .iter()
                    .map(|row| Bar {
                        label: bar_label(row, "day"),
                        value: metric_value(row, self.metric),
                        lower_bound: self.metric == 0 && token_lower_bound(row, known_tokens(row)),
                    })
                    .collect::<Vec<_>>();
                lines.extend(bars(&items, self.metric, items.len() - 1, width));
            }
            _ => lines.push(glyphs(&[span("daily series not reported", SUBDUED)])),
        }
        lines.push(Vec::new());
        lines
    }

    pub(super) fn draw_dashboard(
        &self,
        canvas: &mut Canvas,
        view: usize,
        report: &Value,
        top: usize,
        bottom: usize,
    ) {
        let width = canvas.width;
        let inner = width.saturating_sub(6).max(1);
        let group = self.group_of(view);
        let rows = report["rows"].as_array().map_or(&[][..], Vec::as_slice);
        let selected = rows
            .iter()
            .position(|row| wire::field(row, "key") == self.selected.as_deref());
        let mut lines = cards(&self.summary_cards(report, group), inner);
        lines.push(Vec::new());
        lines.push(glyphs(&[bold("Activity", TEXT)]));
        let (tab_cells, tab_places) = tabs(self.metric);
        let tab_row = lines.len();
        lines.push(tab_cells);
        let mut series = rows.iter().collect::<Vec<_>>();
        if matches!(group, "day" | "hour" | "month") {
            series.sort_by_key(|row| wire::field(row, "key").map(str::to_owned));
        }
        let chosen = selected
            .and_then(|index| {
                let key = wire::field(&rows[index], "key");
                series.iter().position(|row| wire::field(row, "key") == key)
            })
            .unwrap_or_else(|| {
                if matches!(group, "day" | "hour" | "month") {
                    series.len().saturating_sub(1)
                } else {
                    0
                }
            });
        let items = series
            .iter()
            .map(|row| Bar {
                label: bar_label(row, group),
                value: metric_value(row, self.metric),
                lower_bound: self.metric == 0 && token_lower_bound(row, known_tokens(row)),
            })
            .collect::<Vec<_>>();
        lines.extend(bars(&items, self.metric, chosen, inner));
        lines.push(Vec::new());
        lines.push(glyphs(&[bold("Breakdown", TEXT)]));
        let (head, places) = self.report_head(view, report, inner);
        let head_row = lines.len();
        lines.extend(head);
        let first_row = lines.len();
        if rows.is_empty() {
            lines.extend(empty(
                "No usage in this range",
                "No retained usage matches this range and these filters.",
                TEXT,
            ));
        }
        for (index, row) in rows.iter().enumerate() {
            let chosen = selected == Some(index);
            let mut title = glyphs(&[span(if chosen { "▌ " } else { "  " }, ACTIVE)]);
            title.extend(glyphs(&[styled(
                &truncate(&report_label(row, group), inner.saturating_sub(4).max(1)),
                TEXT,
                chosen,
            )]));
            let tokens = token_total(row, compact_number);
            let cost = table_cost(row);
            let mut parts = vec![crate::sheet_view::noun(
                &format_number(number(&row["logical"])),
                "step",
            )];
            if !tokens.is_empty() {
                parts.push(format!("{tokens} tokens"));
            } else if coverage(row) == Some(Coverage::Unreported) {
                parts.push(cache_only_note(row).unwrap_or_else(|| "no token counts".to_owned()));
            }
            if !cost.is_empty() {
                parts.push(cost);
            }
            match group {
                "prompt" => {
                    let count = |value: &Value| {
                        if value.is_number() {
                            or_missing(token_subtotal(row, value, compact_number))
                        } else {
                            NOT_REPORTED.to_owned()
                        }
                    };
                    let tokens = &row["tokens"];
                    parts = vec![
                        format!("in {}", count(&tokens["input"])),
                        format!("out {}", count(&tokens["output"])),
                        format!("cached {}", or_missing(cache_read(row, compact_number))),
                    ];
                    let write = cache_write(row, compact_number);
                    if !write.is_empty() {
                        parts.push(format!("write {write}"));
                    }
                }
                "task" => {
                    parts = vec![
                        Some(table_cost(row))
                            .filter(|cost| !cost.is_empty())
                            .unwrap_or_else(|| format!("cost {NOT_REPORTED}")),
                        super::task_duration(row),
                        format!(
                            "owner {}",
                            wire::field(&row["owner"], "title")
                                .or_else(|| wire::field(&row["owner"], "sessionID"))
                                .unwrap_or(NOT_REPORTED)
                        ),
                    ];
                }
                "agent" => parts.push(descendant_totals(&row["inclusive"])),
                _ => {}
            }
            lines.push(title);
            lines.push(glyphs(&[span(
                &truncate(&format!("  {}", parts.join(" · ")), inner),
                SUBDUED,
            )]));
        }
        let scope = self.scope_lines(width);
        let (sort_rows, sort_places) = self.sort_items(width);
        let foot = scope.len() + sort_rows.len();
        let area_bottom = bottom.saturating_sub(foot).max(top + 1);
        let viewport = area_bottom.saturating_sub(top);
        let limit = lines.len().saturating_sub(viewport);
        let mut scroll = self.report_scroll.get().min(limit);
        match selected {
            Some(0) => scroll = 0,
            Some(index) => {
                let at = first_row + index * 2;
                if at < scroll {
                    scroll = at;
                } else if at + 2 > scroll + viewport {
                    scroll = (at + 2).saturating_sub(viewport);
                }
            }
            None => {}
        }
        self.report_scroll.set(scroll);
        let screen = |line: usize| {
            line.checked_sub(scroll)
                .filter(|line| *line < viewport)
                .map(|line| top + line)
        };
        for (from, place) in tab_places.iter().enumerate() {
            if let Some(y) = screen(tab_row) {
                self.hit(y, 3 + place.0, 3 + place.1, Click::Metric(from));
            }
        }
        for (row, from, to, key) in places {
            if let Some(y) = screen(head_row + row) {
                self.hit(y, 3 + from, 3 + to, Click::Key(Key::Char(key)));
            }
        }
        for (index, row) in rows.iter().enumerate() {
            for offset in 0..2 {
                let Some(y) = screen(first_row + index * 2 + offset) else {
                    continue;
                };
                if selected == Some(index) {
                    canvas.fill_span(3, width.saturating_sub(3), y, crate::chrome::SELECTED);
                }
                if let Some(key) = wire::field(row, "key") {
                    self.hit(y, 3, width.saturating_sub(3), Click::Row(key.to_owned()));
                }
            }
        }
        for (line, cells) in lines.iter().enumerate() {
            if let Some(y) = screen(line) {
                let mut placed = vec![Glyph::blank(); 3];
                placed.extend(cells.iter().cloned());
                canvas.place(y, &placed);
            }
        }
        let mut y = area_bottom;
        for row in scope.into_iter().chain(sort_rows.clone()) {
            if y >= bottom {
                break;
            }
            let mut placed = vec![Glyph::blank(); 3];
            placed.extend(row);
            canvas.place(y, &placed);
            y += 1;
        }
        let keys = [
            Key::Char('d'),
            Key::Char('t'),
            Key::Char('c'),
            Key::Char('f'),
            Key::Enter,
            Key::Char('['),
            Key::Char(']'),
        ];
        let sort_top = y.saturating_sub(sort_rows.len());
        for ((row, left, size), key) in sort_places.into_iter().zip(keys) {
            self.hit(sort_top + row, 3 + left, 3 + left + size, Click::Key(key));
        }
    }
}

fn descendant_totals(inclusive: &Value) -> String {
    let totals = [
        Some(token_total(inclusive, compact_number))
            .filter(|tokens| !tokens.is_empty())
            .map(|tokens| format!("{tokens} tokens")),
        Some(table_cost(inclusive)).filter(|cost| !cost.is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if totals.is_empty() {
        format!("with descendants {NOT_REPORTED}")
    } else {
        format!("with descendants {}", totals.join(" · "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(rows: &[Vec<Glyph>]) -> String {
        rows.iter()
            .map(|row| {
                row.iter()
                    .map(|glyph| glyph.text.as_str())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_total_counts_cache_reads_over_the_input_that_reported_them() {
        let total = |read: u64, write: u64, input: u64, reported: Option<u64>| {
            let mut total = serde_json::json!({
                "tokens":{"input":input,"output":10,"reasoning":5,"cache":{"read":read,"write":write}}
            });
            if let Some(reported) = reported {
                total["cacheReportedInput"] = reported.into();
            }
            total
        };
        assert_eq!(cache_hit(&total(700, 100, 600, Some(1400))), "50%");
        assert_eq!(
            cache_hit(&total(700, 100, 1600, Some(1400))),
            "50% · incomplete"
        );
        assert_eq!(cache_hit(&total(0, 0, 1000, None)), NOT_REPORTED);
        assert_eq!(cache_hit(&total(700, 100, 600, None)), NOT_REPORTED);
        assert_eq!(cache_hit(&total(0, 0, 1000, Some(1000))), "0%");
    }

    #[test]
    fn cache_accounting_rejects_impossible_hits_and_marks_partial_read_coverage() {
        let mut total = json!({"logical":2,"physical":3,"usageReportedRequests":2,
            "cacheReadReported":false,"cacheWriteReported":true,"cacheReportedInput":100,
            "context":{"total":800},
            "tokens":{"input":30,"output":450,"reasoning":250,"cache":{"read":50,"write":20}}});
        assert_eq!(cache_hit(&total), "50% · incomplete");
        total["cacheReadReported"] = json!(true);
        assert_eq!(cache_hit(&total), "50%");
        total["usageReportedRequests"] = json!(1);
        assert_eq!(cache_hit(&total), "50% · incomplete");
        for denominator in [0, 40, 101] {
            total["cacheReportedInput"] = json!(denominator);
            assert_eq!(cache_hit(&total), NOT_REPORTED, "{total}");
        }
    }

    #[test]
    fn cache_accounting_details_keep_cache_evidence_without_reported_output() {
        let row = json!({"logical":1,"physical":2,"usageReportedRequests":0,
            "cacheReadReported":false,"cacheWriteReported":true,
            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":12,"write":0}}});
        let lines = details_lines(&row, "model");
        assert!(
            lines
                .iter()
                .any(|(line, _)| line == "Cache read ≥12 · write 0"),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|(line, _)| line.starts_with("Input ")));
        assert_eq!(cache_hit(&row), NOT_REPORTED);
        let mut both = row;
        both["tokens"]["cache"]["write"] = json!(8);
        both["cacheWriteReported"] = json!(false);
        let lines = details_lines(&both, "model");
        assert!(
            lines
                .iter()
                .any(|(line, _)| line == "Only cache counts were reported"),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|(line, _)| line == "Cache read ≥12 · write ≥8"),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|(line, _)| line.starts_with("Total tokens") || line.starts_with("Input "))
        );
        assert_eq!(cache_hit(&both), NOT_REPORTED);
        both["tokens"]["cache"] = json!({"read":0,"write":0});
        assert!(
            !details_lines(&both, "model")
                .iter()
                .any(|(line, _)| line.starts_with("Cache read"))
        );
    }

    #[test]
    fn an_agent_row_shows_the_totals_with_descendants_or_says_they_are_missing() {
        let reported = descendant_totals(&serde_json::json!({
            "tokens":{"input":900,"output":100,"reasoning":0,"cache":{"read":0,"write":0}},
            "cost":2.5
        }));
        assert!(
            reported.starts_with("with descendants ")
                && reported.contains("tokens")
                && reported.contains("$2.50"),
            "{reported}"
        );
        assert_eq!(
            descendant_totals(&Value::Null),
            format!("with descendants {NOT_REPORTED}")
        );
    }

    #[test]
    fn a_summary_card_names_what_its_number_counts() {
        let (usage, _) = Usage::open();
        let report = serde_json::json!({"rowCount":2,"rows":[{"key":"openai","label":"openai","cost":1.0,"tokens":{"input":1,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}],"total":{}});
        for (group, title) in [
            ("agent", "Agents"),
            ("provider", "Top provider"),
            ("profile", "Top profile"),
            ("model", "Top model"),
        ] {
            assert_eq!(usage.summary_cards(&report, group)[0].0, title, "{group}");
        }
    }

    #[test]
    fn a_project_row_starts_with_the_folder_name_and_keeps_the_path() {
        for (label, shown) in [
            ("/srv/work/app", "app · /srv/work/app"),
            ("/srv/work/app/", "app · /srv/work/app/"),
            ("Global (no project)", "Global (no project)"),
            ("/", "/"),
        ] {
            let row = serde_json::json!({"key":"prj","label":label});
            assert_eq!(report_label(&row, "project"), shown);
        }
    }

    #[test]
    fn two_cards_sit_side_by_side_and_stack_when_narrow() {
        let items = [
            ("Total spend", "$213.32".to_owned()),
            ("Recorded steps", "4,653".to_owned()),
        ];
        let wide = text(&cards(&items, 80));
        assert_eq!(wide.lines().count(), 4);
        assert!(
            wide.contains("Total spend") && wide.contains("4,653"),
            "{wide}"
        );
        assert_eq!(cards(&items, 30).len(), 8);
    }

    #[test]
    fn a_provider_card_shows_what_is_left_and_when_it_was_checked() {
        let shown = text(&limit_card("OpenAI", Some(73.0), "resets in 2h", 40));
        assert!(
            shown.contains("73% left") && shown.contains("resets in 2h"),
            "{shown}"
        );
        assert!(
            text(&limit_card("Google", None, "reset time not reported", 40))
                .contains("not reported")
        );
        assert_eq!(
            last_success(Some(0.0), 120_000.0),
            "Last successful read 2 minutes ago"
        );
        assert_eq!(
            last_success(None, 120_000.0),
            "Last successful read not reported"
        );
    }

    #[test]
    fn an_unmeasured_bar_reads_not_reported_and_never_zero() {
        let items = [
            Bar {
                label: "Tue".into(),
                lower_bound: false,
                value: Some(936_000.0),
            },
            Bar {
                label: "Wed".into(),
                lower_bound: false,
                value: None,
            },
        ];
        let shown = text(&bars(&items, 0, 1, 40));
        assert!(shown.contains("not reported"), "{shown}");
        assert!(!shown.contains("0 tokens"), "{shown}");
    }
}
