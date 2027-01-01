use super::*;
use crate::settings::Settings;

const BAR_ROWS: usize = 6;
const CHART_ATTEMPTS: u8 = 8;
const CHART_RETRY: Duration = Duration::from_millis(750);
const PROJECT_PAGES: usize = 20;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Jump {
    Session(String),
    Project(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Session(String),
    Owner(String),
    Project(String),
}

#[derive(Clone)]
pub(super) struct Zone {
    pub(super) utc: bool,
    name: Option<String>,
    offset: fn(i64) -> i64,
}

impl Default for Zone {
    fn default() -> Self {
        Self {
            utc: true,
            name: None,
            offset: crate::fork::local_offset,
        }
    }
}

impl Zone {
    fn shift(&self, ms: f64) -> f64 {
        if self.utc {
            0.0
        } else {
            (self.offset)(ms as i64) as f64 * 1_000.0
        }
    }

    pub(super) fn wall(&self, ms: f64) -> f64 {
        ms + self.shift(ms)
    }

    pub(super) fn day(&self, ms: f64) -> i64 {
        (self.wall(ms) / DAY).floor() as i64
    }

    pub(super) fn start(&self, day: i64) -> f64 {
        let naive = day as f64 * DAY;
        let early = naive - self.shift(naive - DAY);
        let late = naive - self.shift(naive + DAY);
        match (self.day(early) == day, self.day(late) == day) {
            (true, true) => early.min(late),
            (true, false) => early,
            (false, true) => late,
            (false, false) => early.max(late),
        }
    }

    pub(super) fn wire(&self, now: f64) -> Option<String> {
        (!self.utc).then(|| {
            self.name
                .clone()
                .unwrap_or_else(|| fixed_offset(self.shift(now)))
        })
    }

    pub(super) fn label(&self, now: f64) -> String {
        match &self.name {
            _ if self.utc => "UTC".into(),
            Some(name) => format!("local time ({name})"),
            None => format!(
                "local time ({}, ignores clock changes)",
                fixed_offset(self.shift(now))
            ),
        }
    }

    pub(super) fn other(&self) -> &'static str {
        if self.utc { "local time" } else { "UTC" }
    }

    pub(super) fn word(&self) -> &'static str {
        if self.utc { "UTC" } else { "local" }
    }
}

fn fixed_offset(shift: f64) -> String {
    let minutes = (shift / 60_000.0) as i64;
    format!(
        "{}{:02}:{:02}",
        if minutes < 0 { '-' } else { '+' },
        minutes.abs() / 60,
        minutes.abs() % 60
    )
}

fn zone_name() -> Option<String> {
    let known = |name: &str| {
        let name = name.trim().trim_start_matches(':');
        let name = name.split_once("zoneinfo/").map_or(name, |(_, zone)| zone);
        (name.contains('/') && !name.starts_with('/')).then(|| name.to_owned())
    };
    match std::env::var("TZ") {
        Ok(value) if !value.is_empty() => known(&value),
        _ => std::fs::read_link("/etc/localtime")
            .ok()
            .and_then(|path| known(path.to_str()?)),
    }
}

struct Data {
    first: i64,
    days: usize,
    report: Value,
}

#[derive(Default)]
struct Chart {
    four_weeks: bool,
    token: u64,
    pending: bool,
    data: Option<Data>,
    failed: bool,
    error: Option<String>,
}

impl Chart {
    fn days(&self) -> usize {
        if self.four_weeks { 28 } else { 7 }
    }
}

pub(super) struct Controls {
    pub(super) on: bool,
    pub(super) zone: Zone,
    save: Option<&'static str>,
    charts: [Chart; 2],
    day: Option<usize>,
    jump: Option<Jump>,
    source: u64,
    pub(super) notice: Option<(String, Color)>,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            on: false,
            zone: Zone::default(),
            save: None,
            charts: [
                Chart::default(),
                Chart {
                    four_weeks: true,
                    ..Chart::default()
                },
            ],
            day: None,
            jump: None,
            source: 0,
            notice: None,
        }
    }
}

pub(super) async fn delay(attempt: u8) {
    if attempt > 0 {
        compio::time::sleep(CHART_RETRY).await;
    }
}

pub(super) async fn resolve(client: &Client, target: &Target) -> io::Result<Value> {
    match target {
        Target::Session(id) | Target::Owner(id) => {
            let result = wire::read(
                client,
                "session.get",
                Scope::Session(id.as_str().into()),
                json!({"params":{"sessionID":id}}),
            )
            .await;
            match result {
                Ok(mut value) => Ok(value["data"].take()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(json!({"gone":true})),
                Err(error) => Err(error),
            }
        }
        Target::Project(id) => {
            let mut cursor: Option<String> = None;
            for _ in 0..PROJECT_PAGES {
                let mut query = json!({"limit":50});
                if let Some(cursor) = &cursor {
                    query["cursor"] = json!(cursor);
                }
                let result = wire::read(
                    client,
                    "project.inventory",
                    Scope::Machine,
                    json!({"query":query}),
                )
                .await?;
                if let Some(entry) = result["data"]["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|entry| wire::field(entry, "projectID") == Some(id.as_str()))
                {
                    return Ok(entry.clone());
                }
                cursor = wire::field(&result["data"]["cursor"], "next").map(str::to_owned);
                if cursor.is_none() {
                    return Ok(json!({"gone":true}));
                }
            }
            Err(io::Error::other(
                "the project inventory is longer than this search reads",
            ))
        }
    }
}

fn parts(row: &Value, surface: usize) -> (f64, f64) {
    if surface == 1 {
        return (number(&row["cost"]), 0.0);
    }
    if coverage(row) == Some(Coverage::Unreported) {
        return (0.0, 0.0);
    }
    let tokens = &row["tokens"];
    (
        number(&tokens["input"])
            + number(&tokens["cache"]["read"])
            + number(&tokens["cache"]["write"]),
        number(&tokens["output"]) + number(&tokens["reasoning"]),
    )
}

fn chart_tokens(row: &Value, low: f64, high: f64, format: fn(f64) -> String) -> (String, String) {
    let partial = matches!(coverage(row), Some(Coverage::Partial { .. }));
    let input = if partial || low > 0.0 && input_lower_bound(row) {
        "≥"
    } else {
        ""
    };
    let output = if partial { "≥" } else { "" };
    (
        format!("{input}{}", format(low)),
        format!("{output}{}", format(high)),
    )
}

fn openable(group: &str) -> bool {
    matches!(group, "session" | "project" | "task" | "prompt")
}

impl Usage {
    pub(crate) fn enable(&mut self, settings: &Settings) {
        self.controls.on = true;
        self.controls.zone.utc = settings.snapshot()["usage"]["timeZone"] != "local";
        self.controls.zone.name = zone_name();
        self.details = true;
    }

    pub(crate) fn take_zone(&mut self) -> Option<&'static str> {
        self.controls.save.take()
    }

    pub(crate) fn take_jump(&mut self) -> Option<Jump> {
        self.controls.jump.take()
    }

    pub(super) fn stamp(&self, ms: f64) -> String {
        utc(self.controls.zone.wall(ms))
    }

    pub(super) fn leave_controls(&mut self) {
        self.controls.day = None;
        self.controls.notice = None;
    }

    pub(super) fn control_key(&mut self, key: &Key) -> Option<Vec<Request>> {
        if !self.controls.on {
            return None;
        }
        self.controls.notice = None;
        let chart = self.view <= 1;
        match key {
            Key::Char('z') => Some(self.toggle_zone()),
            Key::Char('p') if chart => {
                self.controls.charts[self.view].four_weeks ^= true;
                self.controls.day = None;
                Some(self.chart_request(self.view, 0).into_iter().collect())
            }
            Key::Char('[') if chart => {
                self.step_day(false);
                Some(Vec::new())
            }
            Key::Char(']') if chart => {
                self.step_day(true);
                Some(Vec::new())
            }
            Key::Escape if chart && self.controls.day.is_some() => {
                self.controls.day = None;
                Some(Vec::new())
            }
            Key::Char('j') if chart => Some(self.projects_for_chart()),
            Key::Char('j') => Some(self.open_selected(false)),
            Key::Char('u') if self.table_view().is_some() => Some(self.open_selected(true)),
            _ => None,
        }
    }

    fn toggle_zone(&mut self) -> Vec<Request> {
        let zone = &mut self.controls.zone;
        zone.utc = !zone.utc;
        self.controls.save = Some(if zone.utc { "utc" } else { "local" });
        self.controls.day = None;
        let mut requests = Vec::new();
        requests.extend(self.load_report());
        requests.extend(self.reload_incidents());
        requests.extend(self.chart_request(self.view, 0));
        requests
    }

    pub(super) fn chart_request(&mut self, surface: usize, attempt: u8) -> Option<Request> {
        if !self.controls.on || surface > 1 {
            return None;
        }
        if self.features.open {
            self.features.chart_due = true;
            return None;
        }
        let now = if self.now() > 0.0 {
            self.now()
        } else {
            self.as_of?
        };
        let zone = &self.controls.zone;
        let days = self.controls.charts[surface].days();
        let today = zone.day(now);
        let first = today - days as i64 + 1;
        let from = zone.start(first) as i64;
        if from < 0 {
            return None;
        }
        let mut query = json!({
            "group": "day",
            "offset": 0,
            "limit": days,
            "sort": "key",
            "order": "asc",
            "from": from,
            "to": zone.start(today + 1) as i64,
        });
        if let Some(name) = zone.wire(now) {
            query["timeZone"] = json!(name);
        }
        let token = Self::next_serial();
        self.controls.charts[surface].token = token;
        self.controls.charts[surface].pending = true;
        Some(Request::Chart {
            token,
            surface,
            first,
            days,
            attempt,
            query,
        })
    }

    pub(super) fn day_rows(&self) -> Option<&[Value]> {
        self.controls.charts[0].data.as_ref()?.report["rows"]
            .as_array()
            .map(Vec::as_slice)
    }

    pub(super) fn chart_refresh(&mut self) -> Option<Request> {
        let surface = self.view;
        if surface > 1 || self.controls.charts[surface].pending {
            return None;
        }
        self.chart_request(surface, 0)
    }

    pub(super) fn release_charts(&mut self) {
        for chart in &mut self.controls.charts {
            chart.pending = false;
        }
    }

    pub(super) fn settle_chart(
        &mut self,
        token: u64,
        surface: usize,
        first: i64,
        days: usize,
        attempt: u8,
        result: io::Result<Value>,
    ) -> Vec<Request> {
        if self.controls.charts[surface].token != token {
            return Vec::new();
        }
        self.controls.charts[surface].pending = false;
        match result {
            Ok(mut info) if info["status"] == "ready" && info["breakdown"]["rows"].is_array() => {
                let chart = &mut self.controls.charts[surface];
                chart.data = Some(Data {
                    first,
                    days,
                    report: info["breakdown"].take(),
                });
                chart.failed = false;
                chart.error = None;
            }
            Ok(info)
                if attempt < CHART_ATTEMPTS
                    && (info["status"] == "preparing"
                        || info["status"] == "ready" && info["breakdown"].is_null()) =>
            {
                return self
                    .chart_request(surface, attempt + 1)
                    .into_iter()
                    .collect();
            }
            Err(error) if attempt < CHART_ATTEMPTS && error.kind() == io::ErrorKind::WouldBlock => {
                return self
                    .chart_request(surface, attempt + 1)
                    .into_iter()
                    .collect();
            }
            Err(error) => {
                let chart = &mut self.controls.charts[surface];
                chart.failed = true;
                chart.error = Some(error.to_string());
            }
            Ok(info) => {
                let chart = &mut self.controls.charts[surface];
                chart.failed = true;
                chart.error = wire::field(&info, "message").map(str::to_owned);
            }
        }
        Vec::new()
    }

    fn step_day(&mut self, forward: bool) {
        let Some(data) = &self.controls.charts[self.view].data else {
            return;
        };
        let last = data.days - 1;
        self.controls.day = Some(match self.controls.day {
            None => last,
            Some(day) if forward => (day + 1).min(last),
            Some(day) => day.min(last).saturating_sub(1),
        });
        self.scroll.set(0);
    }

    fn projects_for_chart(&mut self) -> Vec<Request> {
        let surface = self.view;
        let days = self.controls.charts[surface].days();
        self.range = Range::Last(days);
        self.period_offset = 0;
        self.page = None;
        self.sorting = Some((
            7,
            if surface == 1 {
                Sort::Cost
            } else {
                Sort::Tokens
            },
            false,
        ));
        self.select_view(7)
    }

    fn say(&mut self, text: impl Into<String>, ink: Color) -> Vec<Request> {
        self.controls.notice = Some((text.into(), ink));
        Vec::new()
    }

    fn open_selected(&mut self, owner: bool) -> Vec<Request> {
        let Some(view) = self.table_view() else {
            return self.say(
                "Only Session, project, task and prompt rows name something to open.",
                WARNING,
            );
        };
        let row = self
            .report_rows()
            .into_iter()
            .find(|row| wire::field(row, "key") == self.selected.as_deref());
        match row {
            Some(row) => self.follow(&row, self.group_of(view), owner),
            None => self.say("Select a row to open.", WARNING),
        }
    }

    pub(super) fn follow(&mut self, row: &Value, group: &str, owner: bool) -> Vec<Request> {
        if !openable(group) {
            return self.say(
                "Only Session, project, task and prompt rows name something to open.",
                WARNING,
            );
        }
        if group == "project" {
            return match wire::field(row, "key") {
                Some("global") | None => self.say(
                    "This usage belongs to no project, so there is nothing to open.",
                    WARNING,
                ),
                Some(id) => self.source(Target::Project(id.to_owned())),
            };
        }
        let session = match group {
            "session" => wire::field(row, "key"),
            "task" => wire::field(&row["dimensions"], "sessionID"),
            _ => wire::field(&row["dimensions"]["anchor"], "sessionID"),
        };
        match session.map(str::to_owned) {
            Some(id) if owner => self.source(Target::Owner(id)),
            Some(id) => self.source(Target::Session(id)),
            None => self.say(
                "This row names no Session, so there is nothing to open.",
                WARNING,
            ),
        }
    }

    fn source(&mut self, target: Target) -> Vec<Request> {
        let token = Self::next_serial();
        self.controls.source = token;
        self.controls.notice = Some((
            match target {
                Target::Project(_) => "Looking for that project…",
                _ => "Looking for that Session…",
            }
            .into(),
            SUBDUED,
        ));
        vec![Request::Source { token, target }]
    }

    pub(super) fn settle_source(
        &mut self,
        token: u64,
        target: Target,
        result: io::Result<Value>,
    ) -> Vec<Request> {
        if self.controls.source != token {
            return Vec::new();
        }
        let noun = match target {
            Target::Project(_) => "project",
            _ => "Session",
        };
        let value = match result {
            Ok(value) => value,
            Err(error) => return self.say(format!("Could not open the {noun}: {error}"), ERROR),
        };
        if value["gone"] == true {
            return self.say(
                format!("That {noun} no longer exists. Its recorded usage is kept."),
                WARNING,
            );
        }
        self.controls.notice = None;
        match target {
            Target::Session(id) => self.controls.jump = Some(Jump::Session(id)),
            Target::Owner(_) => {
                return match wire::field(&value, "parentID") {
                    Some(parent) => self.source(Target::Session(parent.to_owned())),
                    None => self.say("This Session has no owner Session.", WARNING),
                };
            }
            Target::Project(_) => match wire::field(&value, "projectName")
                .filter(|name| !name.is_empty())
                .or_else(|| wire::field(&value, "projectWorktree"))
            {
                Some(worktree) => self.controls.jump = Some(Jump::Project(worktree.to_owned())),
                None => return self.say("That project has no directory to open.", WARNING),
            },
        }
        Vec::new()
    }

    pub(super) fn control_hint(&self) -> Option<String> {
        if !self.controls.on || self.view < 2 {
            return None;
        }
        let zone = &self.controls.zone;
        let mut hint = format!(
            "Days and hours: {} · z {}",
            zone.label(self.now()),
            zone.other()
        );
        if let Some(view) = self.table_view() {
            let group = self.group_of(view);
            if openable(group) {
                hint.push_str(" · j open");
            }
            if group == "task" {
                hint.push_str(" · u owner");
            }
        }
        Some(hint)
    }

    pub(super) fn chart_blocks(&self, surface: usize, measure: usize, blocks: &mut Vec<Block>) {
        if !self.controls.on {
            return;
        }
        let chart = &self.controls.charts[surface];
        let metric = if surface == 1 { 1 } else { self.metric };
        let noun = ["TOKENS", "SPEND", "REQUESTS"][metric];
        if surface == 0 {
            blocks.push(Block::text(&[bold("Activity", TEXT)]));
            let (tabs, _) = super::dashboard::tabs(metric);
            blocks.push(Block::Tagged(Tag::Metrics, tabs));
        }
        if chart.failed {
            blocks.push(Block::text(&[span(
                &format!("▌ {noun} chart could not be loaded · r retry"),
                ERROR,
            )]));
            if let Some(error) = &chart.error {
                blocks.push(Block::Indented(2, glyphs(&[span(error, ERROR)])));
            }
        }
        let Some(data) = &chart.data else {
            return;
        };
        let zone = &self.controls.zone;
        let period = if data.days == 7 {
            "LAST 7 DAYS"
        } else {
            "LAST 4 WEEKS"
        };
        blocks.push(Block::Text(ruled(
            glyphs(&[span(&format!("{noun} · {period}"), LABEL)]),
            measure,
        )));
        let mut keys = hints(&[
            ("p", if data.days == 7 { "4 weeks" } else { "7 days" }),
            ("[ ]", "inspect"),
            ("z", zone.other()),
            ("j", "projects"),
        ]);
        keys.extend(glyphs(&[span(
            &format!("   days: {}", zone.label(self.now())),
            SUBDUED,
        )]));
        blocks.push(Block::Text(keys));
        let by_day = data.report["rows"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| Some((wire::field(row, "key")?.get(..10)?, row)))
            .collect::<std::collections::BTreeMap<_, _>>();
        let days = (0..data.days)
            .map(|index| {
                let time = (data.first + index as i64) as f64 * DAY;
                let date = iso(time)[..10].to_owned();
                let row = by_day.get(date.as_str()).copied();
                (time, date, row)
            })
            .collect::<Vec<_>>();
        let values = days
            .iter()
            .map(|(_, _, row)| {
                row.map_or((0.0, 0.0), |row| match metric {
                    2 => (number(&row["logical"]), 0.0),
                    _ => parts(row, metric),
                })
            })
            .collect::<Vec<_>>();
        let peak = values
            .iter()
            .map(|(low, high)| low + high)
            .fold(0.0, f64::max);
        let slot = (measure / data.days).clamp(1, 8);
        let width = slot.saturating_sub(1).max(1);
        for level in (1..=BAR_ROWS).rev() {
            let mut cells = Vec::new();
            for (low, high) in &values {
                let total = low + high;
                let mut height = if total > 0.0 {
                    ((total / peak * BAR_ROWS as f64).ceil() as usize).max(1)
                } else {
                    0
                };
                if *low > 0.0 && *high > 0.0 {
                    height = height.max(2);
                }
                let mut top = if *high > 0.0 {
                    ((high / total * height as f64).round() as usize).max(1)
                } else {
                    0
                };
                if *low > 0.0 {
                    top = top.min(height - 1);
                }
                let (symbol, ink) = if level <= height - top {
                    ("█", SUCCESS)
                } else if level <= height {
                    ("▓", INFO)
                } else if level == 1 {
                    ("·", SEPARATOR)
                } else {
                    (" ", SUBDUED)
                };
                cells.extend((0..width).map(|_| Glyph::new(symbol, ink, false)));
                cells.extend((width..slot).map(|_| Glyph::blank()));
            }
            blocks.push(Block::Text(cells));
        }
        let chosen = self
            .controls
            .day
            .filter(|day| surface == self.view && *day < data.days);
        let mut axis = Vec::new();
        for (index, (time, date, _)) in days.iter().enumerate() {
            let label = if chosen == Some(index) {
                "▔".repeat(width)
            } else if data.days == 7 {
                truncate(WEEKDAYS[weekday(*time)], width)
            } else if index % 7 == 0 {
                date[8..].to_owned()
            } else {
                String::new()
            };
            let ink = if chosen == Some(index) { INFO } else { LABEL };
            axis.push(span(&pad_end(&label, slot), ink));
        }
        blocks.push(Block::Text(glyphs(&axis)));
        let total = &data.report["total"];
        let cache = &total["tokens"]["cache"];
        let input = if number(&cache["read"]) + number(&cache["write"]) > 0.0 {
            "input with cache"
        } else {
            "input"
        };
        if let Some(index) = chosen {
            let (time, date, row) = &days[index];
            let day = format!("{} {date}", WEEKDAYS[weekday(*time)]);
            let detail = match row {
                None => "nothing recorded".to_owned(),
                Some(row) if metric == 2 => {
                    format!("{} requests", format_number(number(&row["logical"])))
                }
                Some(row) if metric == 1 => {
                    let cost = table_cost(row);
                    if cost.is_empty() {
                        wording::NO_RECORDED_COST.to_owned()
                    } else {
                        cost
                    }
                }
                Some(row) if coverage(row) == Some(Coverage::Unreported) => {
                    cache_only_note(row).unwrap_or_else(|| "no token counts".to_owned())
                }
                Some(row) => {
                    let (low, high) = parts(row, metric);
                    let (low, high) = chart_tokens(row, low, high, format_number);
                    format!(
                        "{input} {low} · output {high} · total {}",
                        token_total(row, format_number)
                    )
                }
            };
            blocks.push(Block::text(&[span(&format!("{day} · {detail}"), TEXT)]));
            blocks.push(Block::text(&[span("esc restores totals", SUBDUED)]));
        } else if metric == 2 {
            blocks.push(Block::text(&[
                span("█ ", SUCCESS),
                span(
                    &format!(
                        "requests · total {}",
                        format_number(number(&total["logical"]))
                    ),
                    TEXT,
                ),
            ]));
        } else if metric == 1 {
            let cost = table_cost(total);
            let cost = if cost.is_empty() {
                wording::NO_RECORDED_COST.to_owned()
            } else {
                cost
            };
            blocks.push(Block::text(&[
                span("█ ", SUCCESS),
                span(&format!("spend · total {cost}"), TEXT),
            ]));
        } else if coverage(total) == Some(Coverage::Unreported) {
            blocks.push(Block::text(&[span(
                &cache_only_note(total).unwrap_or_else(|| "No token counts".to_owned()),
                SUBDUED,
            )]));
        } else {
            let (low, high) = values
                .iter()
                .fold((0.0, 0.0), |sum, value| (sum.0 + value.0, sum.1 + value.1));
            let (low, high) = chart_tokens(total, low, high, compact_number);
            blocks.push(Block::text(&[
                span("█ ", SUCCESS),
                span(&format!("{input} {low}   "), TEXT),
                span("▓ ", INFO),
                span(
                    &format!(
                        "output {high}   total {}",
                        token_total(total, compact_number)
                    ),
                    TEXT,
                ),
            ]));
        }
        blocks.push(Block::Blank);
    }

    pub(super) fn retry_lines(&self, state: &Incidents, row: &Value) -> Vec<(&'static str, Color)> {
        let mut lines = Vec::new();
        if state.report.failed
            || matches!(state.recent, Load::Failed)
            || matches!(state.guidance, Load::Failed)
        {
            lines.push(("t retries the failed read. Reading changes nothing.", TEXT));
        }
        if state.clear_failed {
            lines.push((
                "Clearing guidance is not retried for you: it may already have happened.",
                WARNING,
            ));
        }
        if number(&row["fallbacks"]) > 0.0 {
            lines.push((
                "Fallbacks are not retried: YCoding already continued on another model, and a resend would repeat the model call and its tool calls.",
                SUBDUED,
            ));
        }
        if number(&row["rejected"]) > 0.0 {
            lines.push((
                "Rejected operations are not eligible: the guardrail refused them, and a tool call is never replayed.",
                SUBDUED,
            ));
        }
        if number(&row["escalated"]) > 0.0 {
            lines.push((
                "Escalations are not retried: the record names no Session, so whether the operation ran is unknown.",
                SUBDUED,
            ));
        }
        lines
    }

    pub(super) fn retry_incident(&mut self) -> Vec<Request> {
        if !self.controls.on {
            return Vec::new();
        }
        let Some(state) = &self.incidents else {
            return Vec::new();
        };
        if state.report.failed {
            return self.load_incidents(true);
        }
        if matches!(state.recent, Load::Failed) || matches!(state.guidance, Load::Failed) {
            return self.load_detail();
        }
        let text = if state.clear_failed {
            "Clearing guidance is not retried for you: it may already have happened. ctrl+r reads it again."
        } else {
            "Nothing here is eligible to retry. See RETRY in the detail."
        };
        self.say(text, WARNING)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::encode;

    const NOW: f64 = 1_797_940_800_000.0;
    const SPRING: i64 = 1_774_746_000_000;
    const AUTUMN: i64 = 1_792_890_000_000;
    const SIZES: [(usize, usize); 2] = [(80, 24), (140, 42)];

    fn london(ms: i64) -> i64 {
        if (SPRING..AUTUMN).contains(&ms) {
            3_600
        } else {
            0
        }
    }

    fn app() -> (Usage, Vec<Request>) {
        let (mut usage, requests) = Usage::open();
        usage.enable(&Settings::default());
        (usage, requests)
    }

    fn screen(usage: &Usage, size: (usize, usize)) -> String {
        encode(
            &usage.frame(size, NOW, &Keymap::default()),
            (0, 0, size.0, size.1),
        )
    }

    fn press(usage: &mut Usage, key: Key) -> Vec<Request> {
        usage
            .key(key, &Keymap::default())
            .expect("usage stays open")
    }

    fn ready_dashboard(usage: &mut Usage, request: Request) -> Vec<Request> {
        usage.apply(Response {
            request,
            result: Ok(json!({"status":"ready"})),
        })
    }

    fn day(date: &str, input: u64, output: u64, cost: f64) -> Value {
        json!({"key":date,"label":date,"cost":cost,"cacheReadReported":true,
            "tokens":{"input":input,"output":output,"reasoning":0,"cache":{"read":0,"write":0}}})
    }

    fn chart(usage: &mut Usage, request: Request, rows: Vec<Value>) -> Value {
        let Request::Chart { query, .. } = &request else {
            panic!("expected a chart request");
        };
        let query = query.clone();
        let total = json!({"cost":3.5,"cacheReadReported":true,
            "tokens":{"input":3000,"output":500,"reasoning":0,"cache":{"read":0,"write":0}}});
        usage.apply(Response {
            request,
            result: Ok(json!({"status":"ready","breakdown":{"rows":rows,"total":total}})),
        });
        query
    }

    fn table(usage: &mut Usage, view: usize, row: Value) {
        screen(usage, (140, 42));
        let request = usage.select_view(view).remove(0);
        usage.apply(Response {
            request,
            result: Ok(
                json!({"status":"ready","breakdown":{"rows":[row],"rowCount":1,"total":{}}}),
            ),
        });
    }

    #[test]
    fn a_chart_whose_input_includes_cached_tokens_says_so() {
        let (mut usage, mut requests) = app();
        screen(&usage, (140, 60));
        let request = ready_dashboard(&mut usage, requests.pop().unwrap())
            .pop()
            .unwrap();
        usage.apply(Response {
            request,
            result: Ok(json!({"status":"ready","breakdown":{
                "rows":[day("2026-12-22", 2000, 400, 3.0)],
                "total":{"cost":3.0,"cacheReadReported":true,
                    "tokens":{"input":2000,"output":400,"reasoning":0,"cache":{"read":900,"write":0}}}}})),
        });
        let shown = screen(&usage, (140, 60));
        assert!(shown.contains("input with cache 2,000"), "{shown}");
    }

    #[test]
    fn a_new_grouping_never_shows_the_rows_of_the_previous_one() {
        let (mut usage, _) = app();
        let monthly = VIEWS.iter().position(|view| *view == "monthly").unwrap();
        table(
            &mut usage,
            monthly,
            json!({"key":"2026-12","label":"2026-12","logical":1,"cost":1.0,
                "tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}}),
        );
        assert!(screen(&usage, (140, 60)).contains("2026-12"));
        let keymap = crate::keymap::Keymap::default();
        usage.key(Key::Char('b'), &keymap);
        usage.frame((140, 60), 0.0, &keymap);
        press(&mut usage, Key::Down);
        let requests = press(&mut usage, Key::Enter);
        assert!(
            matches!(requests.as_slice(), [Request::Report { query, .. }] if query["group"] != "month")
        );
        let shown = screen(&usage, (140, 60));
        assert!(!shown.contains("2026-12"), "{shown}");
    }

    #[test]
    fn overview_opens_on_seven_days_of_stacked_input_and_output_and_p_shows_four_weeks() {
        for size in SIZES {
            let (mut usage, mut requests) = app();
            screen(&usage, size);
            let request = ready_dashboard(&mut usage, requests.pop().unwrap())
                .pop()
                .unwrap();
            let query = chart(
                &mut usage,
                request,
                vec![
                    day("2026-12-22", 2000, 400, 3.0),
                    day("2026-12-16", 1000, 100, 0.5),
                ],
            );
            assert_eq!(query["from"], 1_797_379_200_000_i64);
            assert_eq!(query["to"], 1_797_984_000_000_i64);
            assert!(query.get("timeZone").is_none());
            let shown = screen(&usage, (size.0, 60));
            for text in [
                "TOKENS · LAST 7 DAYS",
                "p 4 weeks",
                "█",
                "▓",
                "input 3,000",
                "output 500",
            ] {
                assert!(shown.contains(text), "{size:?} {text}\n{shown}");
            }
            let request = press(&mut usage, Key::Char('p')).pop().unwrap();
            let query = chart(&mut usage, request, vec![day("2026-12-22", 2000, 400, 3.0)]);
            assert_eq!(query["from"], 1_795_564_800_000_i64);
            assert_eq!(query["limit"], 28);
            let shown = screen(&usage, (size.0, 60));
            assert!(shown.contains("TOKENS · LAST 4 WEEKS"), "{shown}");
            assert!(shown.contains("p 7 days"), "{shown}");
        }
    }

    #[test]
    fn inspecting_a_bar_shows_that_day_and_escape_restores_totals() {
        for size in SIZES {
            let (mut usage, mut requests) = app();
            screen(&usage, size);
            let request = ready_dashboard(&mut usage, requests.pop().unwrap())
                .pop()
                .unwrap();
            chart(&mut usage, request, vec![day("2026-12-22", 2000, 400, 3.0)]);
            press(&mut usage, Key::Char('['));
            let shown = screen(&usage, (size.0, 60));
            assert!(
                shown.contains("Tue 2026-12-22 · input 2,000 · output 400 · total 2,400"),
                "{shown}"
            );
            press(&mut usage, Key::Char('['));
            let shown = screen(&usage, (size.0, 60));
            assert!(
                shown.contains("Mon 2026-12-21 · nothing recorded"),
                "{shown}"
            );
            press(&mut usage, Key::Escape);
            let shown = screen(&usage, (size.0, 60));
            assert!(!shown.contains("esc restores totals"), "{shown}");
            assert!(usage.key(Key::Escape, &Keymap::default()).is_none());
        }
    }

    fn one_quota_chart(mut requests: Vec<Request>) -> Request {
        assert!(matches!(
            requests.as_slice(),
            [Request::Chart {
                surface: 1,
                attempt: 0,
                ..
            }]
        ));
        requests.pop().unwrap()
    }

    #[test]
    fn cold_quota_waits_for_a_clock_then_requests_one_current_spend_window() {
        for draw_first in [false, true] {
            let (mut usage, mut requests) = app();
            assert!(matches!(
                requests.as_slice(),
                [Request::Dashboard { refresh: false, .. }]
            ));
            let early = usage.open_destination("quota");
            assert!(
                early.is_empty(),
                "chart before any clock: {:?}",
                early.iter().map(Request::payload).collect::<Vec<_>>()
            );
            assert!(usage.on_quota());
            assert!(usage.open_destination("quota").is_empty());
            if draw_first {
                let shown = screen(&usage, (168, 48));
                assert!(!shown.contains("chart could not be loaded"));
            }
            let as_of = if draw_first {
                1_797_854_400_000_i64
            } else {
                1_797_940_800_000_i64
            };
            let request = one_quota_chart(usage.apply(Response {
                request: requests.pop().unwrap(),
                result: Ok(json!({"status":"ready","asOf":as_of})),
            }));
            assert_eq!(
                request.payload(),
                json!({"breakdown":{
                    "group":"day","offset":0,"limit":28,"sort":"key","order":"asc",
                    "from":1_795_564_800_000_i64,"to":1_797_984_000_000_i64
                }})
            );
            let mut follow = usage.event("session.usage.updated");
            assert!(matches!(
                follow.as_slice(),
                [Request::Dashboard { refresh: false, .. }]
            ));
            assert!(
                usage
                    .apply(Response {
                        request: follow.pop().unwrap(),
                        result: Ok(json!({"status":"ready","asOf":1_797_940_800_000_i64})),
                    })
                    .is_empty()
            );
            assert!(!screen(&usage, (80, 24)).contains("chart could not be loaded"));
            chart(&mut usage, request, vec![day("2026-12-22", 10, 1, 3.5)]);
            for size in SIZES {
                let shown = screen(&usage, size);
                assert!(shown.contains("SPEND · LAST 4 WEEKS"));
                assert!(!shown.contains("chart could not be loaded"));
            }
        }
    }

    #[test]
    fn cold_quota_coalesces_period_and_zone_edits_before_the_first_clock() {
        let (mut usage, mut requests) = app();
        usage.controls.zone.offset = london;
        usage.controls.zone.name = Some("Europe/London".into());
        assert!(usage.open_destination("quota").is_empty());
        for key in ['p', 'p', 'p', 'z'] {
            assert!(
                press(&mut usage, Key::Char(key)).is_empty(),
                "premature read on {key}"
            );
        }
        assert_eq!(usage.take_zone(), Some("local"));
        let request = one_quota_chart(usage.apply(Response {
            request: requests.pop().unwrap(),
            result: Ok(json!({"status":"ready","asOf":1_774_872_000_000_i64})),
        }));
        assert_eq!(
            request.payload(),
            json!({"breakdown":{
                "group":"day","offset":0,"limit":7,"sort":"key","order":"asc",
                "timeZone":"Europe/London","from":1_774_310_400_000_i64,"to":1_774_911_600_000_i64
            }})
        );
        chart(&mut usage, request, vec![day("2026-03-30", 10, 1, 3.5)]);
        let shown = encode(
            &usage.frame((140, 42), 1_774_872_000_000.0, &Keymap::default()),
            (0, 0, 140, 42),
        );
        assert!(shown.contains("SPEND · LAST 7 DAYS"));
        assert!(!shown.contains("chart could not be loaded"));
        let utc = one_quota_chart(press(&mut usage, Key::Char('z')));
        let payload = utc.payload();
        let query = &payload["breakdown"];
        assert!(query.get("timeZone").is_none());
        assert_eq!(query["from"], 1_774_310_400_000_i64);
        assert_eq!(query["to"], 1_774_915_200_000_i64);
    }

    #[test]
    fn cold_quota_first_and_repeated_chart_errors_stay_visible_until_recovery() {
        let (mut usage, _) = app();
        screen(&usage, (168, 48));
        let mut request = one_quota_chart(usage.open_destination("quota"));
        let payload = request.payload();
        for result in [
            Err(io::Error::other("connection lost")),
            Ok(json!({"status":"error","message":"report failed"})),
        ] {
            assert!(usage.apply(Response { request, result }).is_empty());
            for size in SIZES {
                let shown = screen(&usage, size);
                assert_eq!(
                    shown
                        .matches("SPEND chart could not be loaded · r retry")
                        .count(),
                    1
                );
                assert!(!shown.contains("SPEND · LAST"));
            }
            let mut retry = press(&mut usage, Key::Char('r'));
            assert!(matches!(
                retry.as_slice(),
                [Request::Dashboard { refresh: true, .. }]
            ));
            request = one_quota_chart(ready_dashboard(&mut usage, retry.pop().unwrap()));
            assert_eq!(request.payload(), payload);
        }
        chart(&mut usage, request, vec![day("2026-12-22", 10, 1, 3.5)]);
        let shown = screen(&usage, (168, 48));
        assert!(shown.contains("SPEND · LAST 4 WEEKS") && shown.contains("$3.50"));
        assert!(!shown.contains("chart could not be loaded"));
    }

    #[test]
    fn staged_chart_waits_for_its_own_report_after_the_summary_is_ready() {
        for (surface, days, title) in [
            (1, 28, "SPEND · LAST 4 WEEKS"),
            (0, 7, "TOKENS · LAST 7 DAYS"),
        ] {
            let (mut usage, mut requests) = app();
            if surface == 1 {
                assert!(usage.open_destination("quota").is_empty());
            }
            screen(&usage, (168, 48));
            let mut charts = ready_dashboard(&mut usage, requests.pop().unwrap());
            assert_eq!(charts.len(), 1);
            let mut request = charts.pop().unwrap();
            let payload = request.payload();
            assert_eq!(payload["breakdown"]["limit"], days);
            for (attempt, result) in [
                (
                    1,
                    json!({"status":"ready", "revision":"r1", "asOf":NOW, "quota":{"status":"ready","providers":[]}}),
                ),
                (2, json!({"status":"preparing"})),
                (3, json!({"status":"ready", "revision":"r2", "asOf":NOW})),
            ] {
                let mut next = usage.apply(Response {
                    request,
                    result: Ok(result),
                });
                assert!(usage.controls.charts[surface].data.is_none());
                for size in [(80, 24), (168, 48), (140, 60)] {
                    let shown = screen(&usage, size);
                    assert!(
                        !shown.contains("chart could not be loaded"),
                        "{title} at {attempt}: {size:?}"
                    );
                    assert!(!shown.contains(title), "unpublished chart: {title}");
                }
                assert!(
                    matches!(next.as_slice(), [Request::Chart { surface: active, attempt: retry, .. }] if *active == surface && *retry == attempt)
                );
                request = next.pop().unwrap();
                assert_eq!(request.payload(), payload);
                let mut update = usage.event("session.usage.updated");
                assert!(matches!(
                    update.as_slice(),
                    [Request::Dashboard { refresh: false, .. }]
                ));
                assert!(ready_dashboard(&mut usage, update.pop().unwrap()).is_empty());
            }
            chart(&mut usage, request, vec![day("2026-12-22", 3000, 500, 3.5)]);
            let shown = screen(&usage, (140, 60));
            assert!(shown.contains(title) && !shown.contains("chart could not be loaded"));
            assert!(shown.contains(if surface == 1 { "$3.50" } else { "input 3,000" }));
        }
    }

    #[test]
    fn staged_chart_keeps_last_good_spend_until_the_new_window_is_ready() {
        let (mut usage, mut requests) = app();
        assert!(usage.open_destination("quota").is_empty());
        screen(&usage, (168, 48));
        let first = one_quota_chart(ready_dashboard(&mut usage, requests.pop().unwrap()));
        chart(&mut usage, first, vec![day("2026-12-22", 3000, 500, 3.5)]);
        let mut update = usage.event("session.usage.updated");
        let refresh = one_quota_chart(ready_dashboard(&mut usage, update.pop().unwrap()));
        let mut next = ready_dashboard(&mut usage, refresh);
        let shown = screen(&usage, (168, 48));
        assert!(shown.contains("SPEND · LAST 4 WEEKS") && shown.contains("$3.50"));
        assert!(!shown.contains("chart could not be loaded"));
        assert!(matches!(
            next.as_slice(),
            [Request::Chart {
                surface: 1,
                attempt: 1,
                ..
            }]
        ));
        let week = one_quota_chart(press(&mut usage, Key::Char('p')));
        let shown = screen(&usage, (168, 48));
        assert!(!shown.contains("SPEND · LAST 7 DAYS"));
        assert!(
            usage
                .apply(Response {
                    request: week,
                    result: Ok(json!({"status":"ready","breakdown":{"rows":[],"total":{}}})),
                })
                .is_empty()
        );
        let settled = screen(&usage, (168, 48));
        assert!(
            settled.contains("SPEND · LAST 7 DAYS")
                && settled.contains("spend · total No recorded cost")
        );
        assert!(!settled.contains("$3.50") && !settled.contains("$0.00"));
        assert!(
            usage
                .apply(Response {
                    request: next.pop().unwrap(),
                    result: Err(io::Error::other("stale timeout")),
                })
                .is_empty()
        );
        assert_eq!(screen(&usage, (168, 48)), settled);
    }

    #[test]
    fn staged_chart_exhausts_one_bounded_wait_then_accepts_an_explicit_retry() {
        let (mut usage, mut requests) = app();
        assert!(usage.open_destination("quota").is_empty());
        screen(&usage, (168, 48));
        let mut request = one_quota_chart(ready_dashboard(&mut usage, requests.pop().unwrap()));
        let payload = request.payload();
        for expected in 1..=CHART_ATTEMPTS {
            let mut next = ready_dashboard(&mut usage, request);
            assert!(
                matches!(next.as_slice(), [Request::Chart { surface: 1, attempt, .. }] if *attempt == expected),
                "settle {expected}"
            );
            request = next.pop().unwrap();
            assert_eq!(request.payload(), payload);
            assert!(!screen(&usage, (80, 24)).contains("chart could not be loaded"));
        }
        assert!(ready_dashboard(&mut usage, request).is_empty());
        let shown = screen(&usage, (168, 48));
        assert_eq!(
            shown
                .matches("SPEND chart could not be loaded · r retry")
                .count(),
            1
        );
        assert!(!shown.contains("SPEND · LAST"));
        let mut retry = press(&mut usage, Key::Char('r'));
        assert!(matches!(
            retry.as_slice(),
            [Request::Dashboard { refresh: true, .. }]
        ));
        let request = one_quota_chart(ready_dashboard(&mut usage, retry.pop().unwrap()));
        assert_eq!(request.payload(), payload);
        chart(&mut usage, request, vec![day("2026-12-22", 20, 4, 3.5)]);
        let shown = screen(&usage, (168, 48));
        assert!(shown.contains("$3.50") && !shown.contains("chart could not be loaded"));
    }

    #[test]
    fn staged_chart_rejects_malformed_sections_and_ignores_superseded_settlement() {
        for invalid in [
            json!({"status":"ready", "breakdown":{}}),
            json!({"status":"ready", "breakdown":{"rows":"missing"}}),
            json!({"status":"error", "message":"report unavailable"}),
        ] {
            let (mut usage, mut requests) = app();
            assert!(usage.open_destination("quota").is_empty());
            screen(&usage, (168, 48));
            let old = one_quota_chart(ready_dashboard(&mut usage, requests.pop().unwrap()));
            let week = one_quota_chart(press(&mut usage, Key::Char('p')));
            assert!(ready_dashboard(&mut usage, old).is_empty());
            assert!(!screen(&usage, (80, 24)).contains("chart could not be loaded"));
            assert_eq!(week.payload()["breakdown"]["limit"], 7);
            assert!(
                usage
                    .apply(Response {
                        request: week,
                        result: Ok(invalid),
                    })
                    .is_empty()
            );
            let shown = screen(&usage, (80, 24));
            assert_eq!(
                shown
                    .matches("SPEND chart could not be loaded · r retry")
                    .count(),
                1
            );
            assert!(!shown.contains("SPEND · LAST"));
        }
    }

    #[test]
    fn quota_view_opens_on_four_weeks_of_spend_with_details_open() {
        for size in SIZES {
            let (mut usage, _) = app();
            screen(&usage, size);
            let request = press(&mut usage, Key::Right).pop().unwrap();
            chart(&mut usage, request, vec![day("2026-12-22", 10, 1, 3.5)]);
            let mut seen = screen(&usage, size);
            assert!(seen.contains("SPEND · LAST 4 WEEKS"), "{seen}");
            for _ in 0..10 {
                press(&mut usage, Key::PageDown);
                seen.push_str(&screen(&usage, size));
            }
            for text in ["$3.50", "Quota checks"] {
                assert!(seen.contains(text), "{size:?} {text}:\n{seen}");
            }
            assert!(usage.details);
            let requests = press(&mut usage, Key::Char('j'));
            assert!(matches!(
                requests.as_slice(),
                [Request::Report { query, .. }]
                    if query["group"] == "project" && query["sort"] == "cost"
            ));
        }
    }

    #[test]
    fn j_opens_the_selected_session_and_says_when_it_is_gone() {
        for size in SIZES {
            let (mut usage, _) = app();
            table(&mut usage, 6, json!({"key":"ses_a","label":"Release"}));
            let request = press(&mut usage, Key::Char('j')).pop().unwrap();
            assert!(matches!(
                &request,
                Request::Source { target: Target::Session(id), .. } if id == "ses_a"
            ));
            usage.apply(Response {
                request,
                result: Ok(json!({"id":"ses_a"})),
            });
            assert_eq!(usage.take_jump(), Some(Jump::Session("ses_a".into())));
            press(&mut usage, Key::Enter);
            let request = press(&mut usage, Key::Char('j')).pop().unwrap();
            usage.apply(Response {
                request,
                result: Ok(json!({"gone":true})),
            });
            assert_eq!(usage.take_jump(), None);
            let shown = screen(&usage, size);
            assert!(shown.contains("That Session no longer exists."), "{shown}");
        }
    }

    #[test]
    fn cache_accounting_usage_bounds_include_partial_writes_without_qualifying_reported_reads() {
        for (write, expected) in [(Some(false), "≥106"), (Some(true), "106"), (None, "106")] {
            let row = json!({"key":"2026-12-22","label":"Sample","logical":2,"physical":3,
                "usageReportedRequests":2,"cacheReadReported":true,"cacheWriteReported":write,
                "tokens":{"input":60,"output":11,"reasoning":2,"cache":{"read":25,"write":8}}});
            let (mut usage, _) = app();
            table(&mut usage, 7, row.clone());
            let shown = screen(&usage, (140, 60));
            assert!(
                shown.matches(&format!("{expected} tokens")).count() >= 2,
                "{shown}"
            );
            if write != Some(false) {
                assert!(!shown.contains("≥106"), "{shown}");
            }
            let lines = details_lines(&row, "project");
            let details = lines
                .iter()
                .map(|(line, _)| line.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                details.contains(&format!("Total tokens {expected}")),
                "{details}"
            );
            assert!(details.contains("Cache read 25 · write"), "{details}");
            if write != Some(true) {
                assert!(details.contains("write ≥8"), "{details}");
            }
        }
    }

    #[test]
    fn cache_accounting_without_usage_reports_only_the_two_partial_cache_counts() {
        let row = json!({"key":"p","label":"Workspace","logical":1,"physical":2,
            "usageReportedRequests":0,"cacheReadReported":false,"cacheWriteReported":false,
            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":12,"write":8}}});
        let (mut usage, _) = app();
        table(&mut usage, 7, row);
        let shown = screen(&usage, (140, 60));
        assert!(shown.contains("Cache read ≥12 · write ≥8"), "{shown}");
        assert!(
            !shown.contains("20 tokens") && !shown.contains("no token counts"),
            "{shown}"
        );
    }

    #[test]
    fn cache_accounting_prompt_rows_separate_missing_partial_and_measured_zero() {
        for (reported, read, coverage, expected) in [
            (None, 0, 2, "in 140 · out 34 · cached not reported"),
            (Some(false), 23, 2, "in 140 · out 34 · cached ≥23"),
            (Some(true), 0, 2, "in 140 · out 34 · cached 0"),
            (Some(true), 23, 1, "in ≥140 · out ≥34 · cached 23"),
            (
                Some(true),
                23,
                0,
                "in not reported · out not reported · cached 23",
            ),
        ] {
            let (mut usage, _) = app();
            table(
                &mut usage,
                10,
                json!({"key":"turn","label":"msg_1","logical":2,"physical":3,
                    "usageReportedRequests":coverage,"cacheReadReported":reported,
                    "tokens":{"input":140,"output":34,"reasoning":0,"cache":{"read":read,"write":0}}}),
            );
            let shown = screen(&usage, (140, 60));
            assert!(shown.contains(expected), "missing {expected}: {shown}");
        }
    }

    #[test]
    fn performance_follows_the_chosen_window_and_task_and_prompt_rows_show_their_facts() {
        let (mut usage, _) = app();
        screen(&usage, (140, 42));
        let stats = VIEWS.iter().position(|name| *name == "stats").unwrap();
        let Request::Stats { query: all, .. } = usage.select_view(stats).remove(0) else {
            panic!("stats read");
        };
        press(&mut usage, Key::Char('f'));
        press(&mut usage, Key::Down);
        let requests = press(&mut usage, Key::Enter);
        let [Request::Stats { query: today, .. }] = requests.as_slice() else {
            panic!("a new window reads stats again");
        };
        assert!(today["from"].as_i64() > all["from"].as_i64());

        usage.table = false;
        let reads = usage.select_view(10);
        assert!(!reads.is_empty());
        assert!(
            reads
                .iter()
                .all(|read| matches!(read, Request::Report { .. } | Request::Chart { .. }))
        );
        usage.select_view(0);
        table(
            &mut usage,
            10,
            json!({"key":"turn","label":"msg_1","logical":1,"cacheReadReported":true,"tokens":{"input":1200,"output":34,"reasoning":0,"cache":{"read":900,"write":0}}}),
        );
        let shown = screen(&usage, (140, 60));
        for text in ["in 1,200", "out 34", "cached 900"] {
            assert!(shown.contains(text), "{text}:\n{shown}");
        }

        table(
            &mut usage,
            11,
            json!({"key":"task","label":"Audit","dimensions":{"sessionID":"ses_child"},"owner":{"sessionID":"ses_owner","title":"Release"},"duration":{"milliseconds":61000}}),
        );
        let shown = screen(&usage, (140, 60));
        assert!(shown.contains("owner Release"), "{shown}");
        let request = press(&mut usage, Key::Enter).pop().unwrap();
        assert!(matches!(
            &request,
            Request::Source { target: Target::Session(id), .. } if id == "ses_child"
        ));
    }

    #[test]
    fn a_task_row_opens_the_task_or_its_owner_and_a_project_row_opens_its_directories() {
        let (mut usage, _) = app();
        table(
            &mut usage,
            11,
            json!({"key":"task","label":"Audit","dimensions":{"sessionID":"ses_child"}}),
        );
        let request = press(&mut usage, Key::Char('u')).pop().unwrap();
        let request = usage
            .apply(Response {
                request,
                result: Ok(json!({"id":"ses_child","parentID":"ses_owner"})),
            })
            .pop()
            .unwrap();
        usage.apply(Response {
            request,
            result: Ok(json!({"id":"ses_owner"})),
        });
        assert_eq!(usage.take_jump(), Some(Jump::Session("ses_owner".into())));
        table(&mut usage, 7, json!({"key":"proj_app","label":"app"}));
        let request = press(&mut usage, Key::Char('j')).pop().unwrap();
        usage.apply(Response {
            request,
            result: Ok(json!({"projectID":"proj_app","projectWorktree":"/srv/app"})),
        });
        assert_eq!(usage.take_jump(), Some(Jump::Project("/srv/app".into())));
    }

    #[test]
    fn z_moves_day_boundaries_to_local_time_across_a_clock_change_and_reports_the_choice() {
        let (mut usage, _) = app();
        usage.controls.zone.offset = london;
        usage.controls.zone.name = Some("Europe/London".into());
        let now = 1_774_872_000_000.0;
        usage.frame((140, 42), now, &Keymap::default());
        let request = press(&mut usage, Key::Char('z')).pop().unwrap();
        assert_eq!(usage.take_zone(), Some("local"));
        let Request::Chart { query, .. } = request else {
            panic!("expected a chart request");
        };
        assert_eq!(query["timeZone"], "Europe/London");
        assert_eq!(query["from"], 1_774_310_400_000_i64);
        assert_eq!(query["to"], 1_774_911_600_000_i64);
        let request = press(&mut usage, Key::Char('z')).pop().unwrap();
        assert_eq!(usage.take_zone(), Some("utc"));
        let Request::Chart { query, .. } = request else {
            panic!("expected a chart request");
        };
        assert!(query.get("timeZone").is_none());
        assert_eq!(query["to"], 1_774_915_200_000_i64);
    }

    #[test]
    fn a_saved_local_choice_is_used_when_usage_reopens() {
        let (mut usage, _) = Usage::open();
        usage.enable(&Settings::with(json!({"usage":{"timeZone":"local"}})));
        assert!(!usage.controls.zone.utc);
        let request = {
            usage.frame((80, 24), NOW, &Keymap::default());
            usage.select_view(4).pop().unwrap()
        };
        let Request::Report { query, .. } = request else {
            panic!("expected a report request");
        };
        assert!(query["timeZone"].is_string());
        assert!(screen(&usage, (80, 24)).contains("z UTC"));
    }

    #[test]
    fn t_retries_only_a_failed_read_and_says_why_an_incident_is_not_retried() {
        for size in SIZES {
            let (mut usage, _) = app();
            screen(&usage, size);
            let request = usage.select_view(12).remove(0);
            let row = json!({"providerID":"openai","modelID":"m","fallbacks":1,"escalated":1,"rejected":1,"last":NOW});
            let mut details = usage.apply(Response {
                request,
                result: Ok(json!({"rows":[row],"groups":1})),
            });
            let guidance = details.pop().unwrap();
            let recent = details.pop().unwrap();
            usage.apply(Response {
                request: recent,
                result: Ok(json!({"items":[]})),
            });
            usage.apply(Response {
                request: guidance,
                result: Ok(json!({"enabled":true})),
            });
            assert!(press(&mut usage, Key::Char('t')).is_empty());
            let lines = usage
                .incidents
                .as_ref()
                .map(|state| usage.retry_lines(state, state.selected_row().unwrap()))
                .unwrap();
            assert_eq!(lines.len(), 3);
            let shown = screen(&usage, size);
            assert!(
                shown.contains("Nothing here is eligible to retry."),
                "{shown}"
            );
            if size.1 == 42 {
                assert!(shown.contains("a tool call is never replayed"), "{shown}");
            }
            let mut requests = usage.load_detail();
            let guidance = requests.pop().unwrap();
            usage.apply(Response {
                request: guidance,
                result: Err(io::Error::other("HTTP 500")),
            });
            let retried = press(&mut usage, Key::Char('t'));
            assert!(matches!(
                retried.as_slice(),
                [
                    Request::Recent { .. },
                    Request::Guidance { clear: false, .. }
                ]
            ));
        }
    }

    #[test]
    fn cold_quota_chart_error_preserves_type_and_message() {
        let (mut usage, _) = app();
        screen(&usage, (168, 48));
        let request = one_quota_chart(usage.open_destination("quota"));
        let payload = crate::wire::encode(json!({
            "_tag": "InvalidRequestError",
            "message": "Usage chart is not prepared yet"
        }));
        let error = crate::wire::read_error(
            "usage.dashboard",
            ycoding_client::Error::Server {
                type_name: "ycoding.v5.InvalidRequestError".into(),
                payload,
            },
        );
        assert!(
            usage
                .apply(Response {
                    request,
                    result: Err(error),
                })
                .is_empty()
        );
        for size in SIZES {
            let shown = screen(&usage, size);
            let compact = shown.replace('\n', " ");
            assert_eq!(
                shown
                    .matches("SPEND chart could not be loaded · r retry")
                    .count(),
                1,
                "{size:?}:\n{shown}"
            );
            assert!(
                compact.contains("ycoding.v5.InvalidRequestError")
                    && compact.contains("Usage chart is not prepared yet"),
                "{size:?}:\n{shown}"
            );
            for wrong in ["SPEND · LAST", "No recorded cost"] {
                assert!(!shown.contains(wrong), "{wrong} at {size:?}:\n{shown}");
            }
        }
    }

    #[test]
    fn cold_quota_chart_kind_unavailable_retries_bounded_then_shows_error() {
        let (mut usage, _) = app();
        screen(&usage, (168, 48));
        let mut request = one_quota_chart(usage.open_destination("quota"));
        let make_err = || {
            let payload = crate::wire::encode(json!({
                "_tag": "InvalidRequestError",
                "message": "Usage has not been published yet",
                "kind": "unavailable"
            }));
            crate::wire::read_error(
                "usage.dashboard",
                ycoding_client::Error::Server {
                    type_name: "ycoding.v5.InvalidRequestError".into(),
                    payload,
                },
            )
        };
        for expected in 1..=CHART_ATTEMPTS {
            let mut next = usage.apply(Response {
                request,
                result: Err(make_err()),
            });
            assert!(
                matches!(
                    next.as_slice(),
                    [Request::Chart { surface: 1, attempt, .. }] if *attempt == expected
                ),
                "expected retry attempt {expected}, got {} follow-up request(s)",
                next.len()
            );
            let shown = screen(&usage, (168, 48));
            assert!(!shown.contains("SPEND chart could not be loaded"));
            request = next.pop().unwrap();
        }
        assert!(
            usage
                .apply(Response {
                    request,
                    result: Err(make_err()),
                })
                .is_empty()
        );
        let shown = screen(&usage, (168, 48));
        assert!(
            shown.contains("SPEND chart could not be loaded · r retry")
                && shown.contains("Usage has not been published yet"),
            "{shown}"
        );
    }
}
