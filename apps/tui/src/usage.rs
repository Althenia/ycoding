use crate::chrome::{
    ACTIVE, BACKGROUND, BORDER, ERROR, INFO, LABEL, SEPARATOR, SUBDUED, SUCCESS, TEXT, WARNING,
};
use crate::style::{Attribute, Color, ContentStyle};
use crate::{
    dialog::{PANEL, Panel, SELECTED, Select, SelectOption},
    keymap::{DIALOG_PROMPT_SUBMIT, Keymap, SelectAction},
    terminal::{Editor, Frame, Ink, Key, Line, cell_width},
    wire,
};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    io,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;
use ycoding_client::usage::{Coverage, cache_hit, coverage};
use ycoding_client::wording::{self, PriceCoverage};
use ycoding_client::{Client, Location, Scope};

mod controls;
mod dashboard;
mod features;
pub(crate) use controls::Jump;

/// The leading rows the Usage page hides under the top bar: the blank row and the title row.
pub(crate) const PAGE_SKIP: usize = 2;

const NAV_CELL: usize = 12;
const DAY: f64 = 86_400_000.0;
const FILTERS: [(&str, char, &str); 4] = [
    ("providerID", 'p', "Provider"),
    ("profile", 'l', "Recorded profile"),
    ("modelID", 'm', "Model ID"),
    ("selectedEffort", 'e', "Selected effort"),
];

const GROUPS: [(&str, &str); 11] = [
    ("model", "Model (recorded selection)"),
    ("provider", "Provider"),
    ("provider-profile-model", "Provider / profile / model"),
    ("provider-model", "Provider / model"),
    ("model-id", "Model ID"),
    ("profile", "Provider / profile"),
    ("session", "Sessions"),
    ("project", "Projects"),
    ("agent", "Agents"),
    ("prompt", "Prompts"),
    ("task", "Tasks (inclusive)"),
];
const RANGES: [&str; 6] = [
    "All retained history",
    "Today",
    "Last 7 days",
    "Last 4 weeks",
    "Last 30 days",
    "Custom UTC range",
];
const RANGE_ERROR: &str = "Enter valid From..To UTC dates (YYYY-MM-DD..YYYY-MM-DD).";
const PAGE_SIZE: usize = 100;
const PAGE_ROWS: usize = 400;
const REPORT_SPACING: Duration = Duration::from_secs(2);
const STATS_PAGE_SIZE: usize = 200;
const RECENT_LIMIT: usize = 20;
const VIEWS: [&str; 13] = [
    "overview",
    "usage",
    "models",
    "daily",
    "hourly",
    "monthly",
    "sessions",
    "projects",
    "stats",
    "agents",
    "prompts",
    "tasks",
    "incidents",
];
const LEGEND: &str = "Configured request-date analytics retention · STEPS model calls · OUTPUT excludes reported reasoning · REASON reported reasoning · CACHE prompt-cache tokens · ≥ lower bound where not every cache read was reported";
const PARTIAL: &str = " partial";
pub(crate) const EVENTS: [&str; 6] = [
    "server.connected",
    "session.usage.updated",
    "session.execution.started",
    "session.execution.succeeded",
    "session.execution.failed",
    "session.execution.interrupted",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Sort {
    Key,
    Steps,
    Input,
    Output,
    Reasoning,
    CacheRead,
    CacheWrite,
    Tokens,
    Cost,
}

impl Sort {
    fn from_key(key: char) -> Option<Self> {
        Some(match key {
            'd' => Self::Key,
            's' => Self::Steps,
            'i' => Self::Input,
            'o' => Self::Output,
            'g' => Self::Reasoning,
            'a' => Self::CacheRead,
            'w' => Self::CacheWrite,
            't' => Self::Tokens,
            'c' => Self::Cost,
            _ => return None,
        })
    }

    fn bind(self) -> char {
        match self {
            Self::Key => 'd',
            Self::Steps => 's',
            Self::Input => 'i',
            Self::Output => 'o',
            Self::Reasoning => 'g',
            Self::CacheRead => 'a',
            Self::CacheWrite => 'w',
            Self::Tokens => 't',
            Self::Cost => 'c',
        }
    }

    fn wire(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Steps => "steps",
            Self::Input => "input",
            Self::Output => "output",
            Self::Reasoning => "reasoning",
            Self::CacheRead => "cacheRead",
            Self::CacheWrite => "cacheWrite",
            Self::Tokens => "tokens",
            Self::Cost => "cost",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Key => "date/name",
            Self::Tokens => "total tokens",
            Self::CacheRead => "cache read",
            Self::CacheWrite => "cache write",
            other => other.wire(),
        }
    }

    fn toggle(current: (Self, bool), next: Self) -> (Self, bool) {
        if current.0 == next {
            (next, !current.1)
        } else {
            (next, next == Self::Key)
        }
    }
}

pub(crate) enum Request {
    Dashboard {
        token: u64,
        refresh: bool,
    },
    Report {
        token: u64,
        query: Value,
        wait: Wait,
    },
    Stats {
        token: u64,
        query: Value,
        offset: Option<u64>,
        wait: Wait,
    },
    Incidents {
        token: u64,
        query: Value,
    },
    Recent {
        token: u64,
        query: Value,
    },
    Guidance {
        token: u64,
        query: Value,
        clear: bool,
    },
    Chart {
        token: u64,
        surface: usize,
        first: i64,
        days: usize,
        attempt: u8,
        query: Value,
    },
    Source {
        token: u64,
        target: controls::Target,
    },
}

impl Request {
    fn payload(&self) -> Value {
        match self {
            Self::Dashboard { refresh: true, .. } => json!({"refresh": true}),
            Self::Dashboard { .. } => json!({}),
            Self::Report { query, .. } => json!({"breakdown": query}),
            Self::Stats {
                query,
                offset: None,
                ..
            } => {
                let mut monthly = query.clone();
                for (key, value) in [
                    ("group", json!("model")),
                    ("offset", json!(0)),
                    ("limit", json!(1)),
                    ("sort", json!("tokens")),
                    ("order", json!("desc")),
                ] {
                    monthly[key] = value;
                }
                let mut sessions = query.clone();
                for (key, value) in [
                    ("group", json!("session")),
                    ("offset", json!(0)),
                    ("limit", json!(1)),
                ] {
                    sessions[key] = value;
                }
                json!({"daily": query, "monthly": monthly, "breakdown": sessions})
            }
            Self::Stats {
                query,
                offset: Some(offset),
                ..
            } => {
                let mut page = query.clone();
                page["offset"] = json!(offset);
                json!({"daily": page})
            }
            Self::Incidents { query, .. }
            | Self::Recent { query, .. }
            | Self::Guidance { query, .. } => query.clone(),
            Self::Chart { query, .. } => json!({"breakdown": query}),
            Self::Source { .. } => json!({}),
        }
    }
}

pub(crate) struct Wait {
    time: Duration,
    ticket: Weak<()>,
}

async fn due(request: &Request) -> bool {
    let (Request::Report { wait, .. } | Request::Stats { wait, .. }) = request else {
        return true;
    };
    if !wait.time.is_zero() {
        compio::time::sleep(wait.time).await;
    }
    wait.ticket.strong_count() > 0
}

pub(crate) struct Response {
    request: Request,
    result: io::Result<Value>,
}

fn operation_scope(request: &Request, location: &Location) -> (&'static str, Scope) {
    match request {
        Request::Incidents { .. } => ("incident.report", Scope::Machine),
        Request::Recent { .. } => ("incident.recent", Scope::Machine),
        Request::Guidance { clear, .. } => {
            let operation = if *clear {
                "incident.guidance.clear"
            } else {
                "incident.guidance.get"
            };
            let directory_scope = Location {
                directory: location.directory.clone(),
                workspace_id: None,
            };
            (operation, Scope::Location(directory_scope))
        }
        _ => ("usage.dashboard", Scope::Machine),
    }
}

pub(crate) async fn read(client: &Client, location: &Location, request: Request) -> Response {
    if let Request::Source { target, .. } = &request {
        let result = controls::resolve(client, target).await;
        return Response { request, result };
    }
    if let Request::Chart { attempt, .. } = &request {
        controls::delay(*attempt).await;
    }
    if !due(&request).await {
        return Response {
            request,
            result: Err(io::ErrorKind::Interrupted.into()),
        };
    }
    let (operation, scope) = operation_scope(&request, location);
    let body = if operation == "usage.dashboard" {
        json!({ "payload": request.payload() })
    } else {
        let mut query = request.payload();
        if matches!(&request, Request::Guidance { .. })
            && let Some(workspace) = &location.workspace_id
        {
            query["location"] = json!({"directory": location.directory, "workspace": workspace});
        }
        json!({ "query": query })
    };
    let result = wire::read(client, operation, scope, body)
        .await
        .map(|mut value| value["data"].take());
    Response { request, result }
}

enum Dialog {
    Group(Select),
    Range(usize),
    Filter(usize, Editor),
    Custom(Editor),
    Receipt(features::Receipt),
    Details {
        row: Value,
        group: &'static str,
        scroll: usize,
    },
}

#[derive(Clone)]
enum Click {
    Back,
    Refresh,
    View(usize),
    Key(Key),
    Row(String),
    Incident(String),
    Feature(ycoding_schema::LosslessString),
    Metric(usize),
}

#[derive(Clone, Copy)]
enum Tag {
    Header(usize),
    Details,
    Metrics,
}

enum Load {
    Loading,
    Ready(Value),
    Failed,
}

struct Incidents {
    group: &'static str,
    range: Range,
    offset: usize,
    range_error: Option<String>,
    report: Report,
    token: u64,
    selected: Option<String>,
    detail_token: u64,
    recent: Load,
    guidance: Load,
    confirming: bool,
    clearing: bool,
    clear_failed: bool,
    clear_token: u64,
    clear_key: Option<String>,
    table_scroll: Cell<usize>,
}

impl Incidents {
    fn new() -> Self {
        Self {
            group: "model",
            range: Range::All,
            offset: 0,
            range_error: None,
            report: Report::default(),
            token: 0,
            selected: None,
            detail_token: 0,
            recent: Load::Loading,
            guidance: Load::Loading,
            confirming: false,
            clearing: false,
            clear_failed: false,
            clear_token: 0,
            clear_key: None,
            table_scroll: Cell::new(0),
        }
    }

    fn rows(&self) -> &[Value] {
        self.report
            .report
            .as_ref()
            .and_then(|report| report["rows"].as_array())
            .map_or(&[], |rows| rows)
    }

    fn selected_row(&self) -> Option<&Value> {
        self.rows()
            .iter()
            .find(|row| Some(incident_key(row)) == self.selected)
    }

    fn next_offset(&self) -> Option<usize> {
        let report = self.report.report.as_ref()?;
        (((self.offset + PAGE_SIZE) as f64) < number(&report["groups"]))
            .then_some(self.offset + PAGE_SIZE)
    }
}

struct Paging {
    head: Value,
    rows: Vec<Value>,
    revision: Value,
    favorite: Option<String>,
    sessions: f64,
}

#[derive(Default)]
enum Range {
    #[default]
    All,
    Last(usize),
    Custom {
        from: f64,
        to: f64,
        label: String,
    },
}

impl Range {
    fn index(&self) -> usize {
        match self {
            Self::All => 0,
            Self::Last(1) => 1,
            Self::Last(7) => 2,
            Self::Last(28) => 3,
            Self::Last(_) => 4,
            Self::Custom { .. } => 5,
        }
    }

    fn label(&self) -> String {
        match self {
            Self::All => RANGES[0].into(),
            Self::Last(1) => RANGES[1].into(),
            Self::Last(28) => RANGES[3].into(),
            Self::Last(days) => format!("Last {days} days"),
            Self::Custom { label, .. } => label.clone(),
        }
    }

    fn bounds_shifted(
        &self,
        now: f64,
        period_offset: usize,
        zone: &controls::Zone,
    ) -> Option<(f64, f64)> {
        let shift = period_offset as i64;
        match self {
            Self::All => None,
            Self::Last(days) => {
                let days = *days as i64;
                let end = zone.day(now) + 1 - shift * days;
                Some((zone.start(end - days), zone.start(end)))
            }
            Self::Custom { from, to, .. } => {
                let first = (from / DAY).floor() as i64;
                let length = (((to - from) / DAY) as i64).max(1);
                let start = first - shift * length;
                Some((zone.start(start), zone.start(start + length)))
            }
        }
    }

    fn parse(value: &str) -> Option<Self> {
        let parts = value.split("..").map(str::trim).collect::<Vec<_>>();
        let [from, to] = parts[..] else {
            return None;
        };
        let (start, end) = (utc_date(from)?, utc_date(to)?);
        (start < end).then(|| Self::Custom {
            from: start,
            to: end,
            label: format!("{from} → {to}"),
        })
    }
}

fn utc_date(label: &str) -> Option<f64> {
    let bytes = label.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !label
            .bytes()
            .enumerate()
            .all(|(index, byte)| index == 4 || index == 7 || byte.is_ascii_digit())
    {
        return None;
    }
    let year = label[..4].parse::<i64>().ok()?;
    let month = label[5..7].parse::<i64>().ok()?;
    let day = label[8..].parse::<i64>().ok()?;
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let yoe = shifted - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let time = (era * 146_097 + doe - 719_468) as f64 * DAY;
    (iso(time)[..10] == *label).then_some(time)
}

#[derive(Default)]
struct Report {
    key: String,
    report: Option<Value>,
    stats: Option<(Option<String>, f64)>,
    loading: bool,
    failed: bool,
    stale: bool,
    preparing: bool,
    reading: bool,
    behind: bool,
    ticket: Arc<()>,
}

enum QuotaState {
    Preparing,
    Ready,
    Failed(Option<String>),
}

pub(crate) struct Usage {
    session_facts: RefCell<Vec<String>>,
    asked: std::collections::BTreeMap<(String, String), String>,
    view: usize,
    summary: Option<Value>,
    live: Option<Value>,
    live_as_of: f64,
    snapshots: Vec<Value>,
    forecast: Option<Value>,
    refreshing: bool,
    summary_loading: bool,
    preparing: bool,
    rebuilding: Option<String>,
    backfilling: bool,
    as_of: Option<f64>,
    quota: QuotaState,
    quota_revision: Option<String>,
    failed: bool,
    dashboard_error: Option<String>,
    live_failed: bool,
    loading: bool,
    queued: bool,
    dashboard_token: u64,
    features: features::Comparison,
    overview_sort: (Sort, bool),
    details: bool,
    scroll: Cell<usize>,
    sorting: Option<(usize, Sort, bool)>,
    page: Option<(usize, usize)>,
    grouping: Option<(usize, &'static str)>,
    filters: [Option<String>; 4],
    range: Range,
    period_offset: usize,
    range_error: Option<String>,
    dialog: Option<Dialog>,
    dialog_leader: Option<Instant>,
    selected: Option<String>,
    report: Report,
    report_token: u64,
    report_sent: Option<Instant>,
    report_scroll: Cell<usize>,
    page_step: Cell<usize>,
    confirm_shown: Cell<bool>,
    paging: Option<Paging>,
    incidents: Option<Incidents>,
    hits: RefCell<Vec<(usize, usize, usize, Click)>>,
    size: Cell<(usize, usize)>,
    now: Cell<f64>,
    controls: controls::Controls,
    metric: usize,
    table: bool,
    pub(crate) quota_interval: Option<String>,
}

fn default_sort(view: usize) -> (Sort, bool) {
    match VIEWS[view] {
        "daily" | "hourly" | "monthly" | "stats" => (Sort::Key, true),
        _ => (Sort::Tokens, false),
    }
}

fn group(view: usize) -> &'static str {
    match VIEWS[view] {
        "models" => "model",
        "daily" | "stats" => "day",
        "hourly" => "hour",
        "monthly" => "month",
        "sessions" => "session",
        "projects" => "project",
        "prompts" => "prompt",
        "tasks" => "task",
        _ => "agent",
    }
}

fn view_label(view: usize) -> String {
    let name = match VIEWS[view] {
        "usage" => "quota",
        name => name,
    };
    name[..1].to_uppercase() + &name[1..]
}

impl Usage {
    pub(crate) fn open() -> (Self, Vec<Request>) {
        let mut usage = Self {
            session_facts: RefCell::default(),
            asked: Default::default(),
            view: 0,
            summary: None,
            live: None,
            live_as_of: -1.0,
            snapshots: Vec::new(),
            forecast: None,
            refreshing: true,
            summary_loading: true,
            preparing: false,
            rebuilding: None,
            backfilling: false,
            as_of: None,
            quota: QuotaState::Preparing,
            quota_revision: None,
            failed: false,
            dashboard_error: None,
            live_failed: false,
            loading: false,
            queued: false,
            dashboard_token: 0,
            features: features::Comparison::default(),
            overview_sort: (Sort::Cost, false),
            details: false,
            scroll: Cell::new(0),
            sorting: None,
            page: None,
            grouping: None,
            filters: Default::default(),
            range: Range::All,
            period_offset: 0,
            range_error: None,
            dialog: None,
            dialog_leader: None,
            selected: None,
            report: Report::default(),
            report_token: 0,
            report_sent: None,
            report_scroll: Cell::new(0),
            page_step: Cell::new(0),
            confirm_shown: Cell::new(false),
            paging: None,
            incidents: None,
            hits: RefCell::new(Vec::new()),
            size: Cell::new((0, 0)),
            now: Cell::new(0.0),
            metric: 0,
            table: false,
            quota_interval: None,
            controls: Default::default(),
        };
        let request = usage.refresh(false, false);
        (usage, request.into_iter().collect())
    }

    /// The overview and daily reads behind the side panel's Usage page.
    pub(crate) fn for_side_panel() -> (Self, Vec<Request>) {
        let (mut usage, mut requests) = Self::open();
        if let Some(daily) = VIEWS.iter().position(|view| *view == "daily") {
            requests.extend(usage.select_view(daily));
        }
        (usage, requests)
    }

    /// The newest seven recorded days with their input and output tokens.
    pub(crate) fn recent_days(&self) -> Vec<(String, f64)> {
        let mut days = self
            .report
            .report
            .as_ref()
            .and_then(|report| report["rows"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let label = wire::field(row, "label")?.to_owned();
                let tokens = &row["tokens"];
                Some((label, number(&tokens["input"]) + number(&tokens["output"])))
            })
            .collect::<Vec<_>>();
        days.sort_by(|a, b| b.0.cmp(&a.0));
        days.truncate(7);
        days.reverse();
        days
    }

    /// Each reported provider with the share left in its tightest window.
    pub(crate) fn quota_left(&self) -> Vec<(String, Option<f64>)> {
        visible_snapshots(&self.snapshots)
            .into_iter()
            .map(|snapshot| {
                let name = wire::field(snapshot, "label")
                    .unwrap_or_default()
                    .to_owned();
                let used = snapshot["windows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(quota_ratio)
                    .filter(|ratio| ratio.is_finite())
                    .max_by(f64::total_cmp);
                (name, used.map(|used| (100.0 - used).clamp(0.0, 100.0)))
            })
            .collect()
    }

    fn refresh(&mut self, force: bool, quiet: bool) -> Option<Request> {
        if quiet && self.loading {
            self.queued = true;
            return None;
        }
        self.loading = true;
        self.dashboard_token = Self::next_serial();
        if !quiet {
            self.refreshing = true;
            self.summary_loading = true;
        }
        Some(Request::Dashboard {
            token: self.dashboard_token * 2 + u64::from(quiet),
            refresh: force,
        })
    }

    pub(crate) fn event(&mut self, kind: &str) -> Vec<Request> {
        if !EVENTS.contains(&kind) {
            return Vec::new();
        }
        let mut requests = Vec::from_iter(self.refresh(false, true));
        requests.extend(self.follow_report());
        requests
    }

    fn follow_report(&mut self) -> Option<Request> {
        if !self.reports_mounted() {
            return None;
        }
        if self.report.reading {
            self.report.behind |= self.report_sent.is_some_and(|sent| sent <= Instant::now());
            return None;
        }
        let selected = self.selected.clone();
        let request = self.read_report(self.spacing_left());
        self.selected = selected;
        request
    }

    fn spacing_left(&self) -> Duration {
        self.report_sent.map_or(Duration::ZERO, |sent| {
            (sent + REPORT_SPACING).saturating_duration_since(Instant::now())
        })
    }

    fn schedule_report(&mut self, time: Duration) -> Wait {
        self.report_sent = Some(Instant::now() + time);
        self.report.reading = true;
        self.report.behind = false;
        Wait {
            time,
            ticket: Arc::downgrade(&self.report.ticket),
        }
    }

    fn report_settled(&mut self) -> Option<Request> {
        self.report.reading = false;
        if std::mem::take(&mut self.report.behind) {
            return self.follow_report();
        }
        None
    }

    pub(crate) fn owns(&self, response: &Response) -> bool {
        match &response.request {
            Request::Dashboard { token, .. } => token / 2 == self.dashboard_token,
            Request::Report { token, .. } | Request::Stats { token, .. } => {
                *token == self.report_token
            }
            _ => false,
        }
    }

    pub(crate) fn abandon_reads(&mut self) {
        self.loading = false;
        self.queued = false;
        self.report.reading = false;
        self.report.behind = false;
        self.report.ticket = Arc::default();
    }

    pub(crate) fn reconnect(&mut self) -> Vec<Request> {
        self.queued = false;
        self.release_charts();
        let mut requests = Vec::new();
        requests.extend(self.refresh(false, false));
        requests.extend(self.load_report());
        requests.extend(self.reload_incidents());
        requests
    }

    fn reports_mounted(&self) -> bool {
        self.view >= 2 && VIEWS[self.view] != "incidents"
    }

    fn report_view(&self) -> Option<usize> {
        (self.view >= 2).then_some(self.view)
    }

    fn table_view(&self) -> Option<usize> {
        self.report_view()
            .filter(|view| !matches!(VIEWS[*view], "incidents" | "stats"))
    }

    fn sort_of(&self, view: usize) -> (Sort, bool) {
        match self.sorting {
            Some((owner, sort, ascending)) if owner == view => (sort, ascending),
            _ => default_sort(view),
        }
    }

    fn offset_of(&self, view: usize) -> usize {
        match self.page {
            Some((owner, offset)) if owner == view => offset,
            _ => 0,
        }
    }

    fn group_of(&self, view: usize) -> &'static str {
        match self.grouping {
            Some((owner, group)) if owner == view => group,
            _ => group(view),
        }
    }

    fn report_query(&self, view: usize) -> Value {
        let stats = VIEWS[view] == "stats";
        let (sort, ascending) = if stats {
            (Sort::Key, true)
        } else {
            self.sort_of(view)
        };
        let mut query = json!({
            "group": self.group_of(view),
            "offset": if stats { 0 } else { self.offset_of(view) },
            "limit": if stats { STATS_PAGE_SIZE } else { PAGE_SIZE },
            "sort": sort.wire(),
            "order": if ascending { "asc" } else { "desc" },
        });
        for ((key, _, _), value) in FILTERS.iter().zip(&self.filters) {
            if let Some(value) = value {
                query[*key] = json!(value);
            }
        }
        let zone = &self.controls.zone;
        let window = self
            .range
            .bounds_shifted(self.now(), self.period_offset, zone);
        let bounds = if stats {
            let (from, today) = stats_start(zone.wall(self.now()));
            Some(window.map_or_else(
                || {
                    (
                        zone.start((from / DAY) as i64),
                        zone.start((today / DAY) as i64 + 1),
                    )
                },
                |(from, to)| (from.max(to - 52.0 * 7.0 * DAY), to),
            ))
        } else {
            window
        };
        if let Some(name) = zone.wire(self.now()) {
            query["timeZone"] = json!(name);
        }
        if let Some((from, to)) = bounds {
            query["from"] = json!(from as i64);
            query["to"] = json!(to as i64);
        }
        query
    }

    fn load_report(&mut self) -> Option<Request> {
        self.read_report(Duration::ZERO)
    }

    fn read_report(&mut self, time: Duration) -> Option<Request> {
        let view = self.report_view().filter(|_| self.reports_mounted())?;
        let query = self.report_query(view);
        let key = json!([VIEWS[view], query]).to_string();
        self.report_token = Self::next_serial();
        if self.report.key == key && self.report.report.is_some() {
            self.report.loading = true;
            self.report.failed = false;
            self.report.stale = true;
            self.report.preparing = false;
        } else {
            let prefix = format!("[\"{}\",", VIEWS[view]);
            let grouping = format!("\"group\":\"{}\"", self.group_of(view));
            let held = self.report.report.take().filter(|_| {
                self.report.key.starts_with(&prefix) && self.report.key.contains(&grouping)
            });
            self.report = Report {
                key,
                loading: true,
                stale: held.is_some(),
                report: held,
                ..Report::default()
            };
            self.selected = None;
        }
        self.paging = None;
        self.report.ticket = Arc::default();
        let wait = self.schedule_report(time);
        let token = self.report_token;
        Some(if VIEWS[view] == "stats" {
            Request::Stats {
                token,
                query,
                offset: None,
                wait,
            }
        } else {
            Request::Report { token, query, wait }
        })
    }

    pub(crate) fn apply(&mut self, response: Response) -> Vec<Request> {
        match response.request {
            Request::Dashboard { token, .. } => {
                if token / 2 != self.dashboard_token {
                    return Vec::new();
                }
                self.settle_dashboard(token % 2 == 1, response.result);
                self.loading = false;
                let mut follow = self.chart_refresh().into_iter().collect::<Vec<_>>();
                if std::mem::take(&mut self.queued) {
                    follow.extend(self.refresh(false, true));
                }
                follow
            }
            Request::Chart {
                token,
                surface,
                first,
                days,
                attempt,
                ..
            } => self.settle_chart(token, surface, first, days, attempt, response.result),
            Request::Source { token, target } => self.settle_source(token, target, response.result),
            Request::Report { token, query, .. } => {
                if token != self.report_token {
                    return Vec::new();
                }
                if self.settle_report(response.result) {
                    let wait = self.schedule_report(self.spacing_left());
                    return vec![Request::Report { token, query, wait }];
                }
                self.report_settled().into_iter().collect()
            }
            Request::Stats {
                token,
                query,
                offset,
                ..
            } => {
                if token != self.report_token {
                    return Vec::new();
                }
                if let Some(next) = self.settle_stats(query.clone(), offset, response.result) {
                    return vec![next];
                }
                if self.report.preparing {
                    let wait = self.schedule_report(self.spacing_left());
                    return vec![Request::Stats {
                        token,
                        query,
                        offset: None,
                        wait,
                    }];
                }
                self.report_settled().into_iter().collect()
            }
            Request::Incidents { token, .. } => self.settle_incidents(token, response.result),
            Request::Recent { token, .. } => {
                if let Some(state) = &mut self.incidents
                    && state.detail_token == token
                {
                    state.recent = match response.result {
                        Ok(mut value) => {
                            let mut items = value["items"].take();
                            if let Some(rows) = items.as_array_mut() {
                                rows.truncate(RECENT_LIMIT);
                            }
                            Load::Ready(items)
                        }
                        Err(_) => Load::Failed,
                    };
                }
                Vec::new()
            }
            Request::Guidance {
                token,
                clear: false,
                ..
            } => {
                if let Some(state) = &mut self.incidents
                    && state.detail_token == token
                {
                    state.guidance = match response.result {
                        Ok(value) => Load::Ready(value),
                        Err(_) => Load::Failed,
                    };
                }
                Vec::new()
            }
            Request::Guidance { token, .. } => {
                if let Some(state) = &mut self.incidents
                    && state.clear_token == token
                {
                    match response.result {
                        Ok(value) if state.selected == state.clear_key => {
                            state.clearing = false;
                            state.guidance = Load::Ready(value);
                        }
                        Ok(_) => {}
                        Err(_) => {
                            state.clearing = false;
                            state.clear_failed = true;
                        }
                    }
                }
                Vec::new()
            }
        }
    }

    fn settle_stats(
        &mut self,
        query: Value,
        offset: Option<u64>,
        result: io::Result<Value>,
    ) -> Option<Request> {
        let mut info = match result {
            Ok(info) if info["status"] == "preparing" => {
                self.report_preparing();
                return None;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.report_preparing();
                return None;
            }
            Ok(info) if info["status"] == "ready" && info["daily"].is_object() => info,
            _ => {
                self.report_failed();
                return None;
            }
        };
        let mut daily = info["daily"].take();
        let Value::Array(rows) = daily["rows"].take() else {
            self.report_failed();
            return None;
        };
        let next = daily["nextOffset"].as_u64();
        let loaded = offset.unwrap_or_default() as usize;
        if rows.len() > STATS_PAGE_SIZE
            || loaded.saturating_add(rows.len()) > 52 * 7
            || next.is_some_and(|at| {
                rows.is_empty() || at != (loaded + rows.len()) as u64 || at >= 52 * 7
            })
        {
            self.report_failed();
            return None;
        }
        if offset.is_none() {
            if !info["monthly"].is_object() || !info["breakdown"].is_object() {
                self.report_failed();
                return None;
            }
            self.paging = Some(Paging {
                head: daily,
                rows,
                revision: info["revision"].clone(),
                favorite: info["monthly"]["rows"][0]["label"]
                    .as_str()
                    .map(str::to_owned),
                sessions: number(&info["breakdown"]["rowCount"]),
            });
        } else {
            let Some(paging) = &mut self.paging else {
                return None;
            };
            if info["revision"] != paging.revision || paging.rows.len() != loaded {
                self.report_preparing();
                return None;
            }
            paging.rows.extend(rows);
        }
        if let Some(offset) = next {
            let wait = Wait {
                time: Duration::ZERO,
                ticket: Arc::downgrade(&self.report.ticket),
            };
            return Some(Request::Stats {
                token: self.report_token,
                query,
                offset: Some(offset),
                wait,
            });
        }
        let paging = self.paging.take()?;
        let mut report = paging.head;
        report["rows"] = Value::Array(paging.rows);
        if let Some(object) = report.as_object_mut() {
            object.remove("nextOffset");
        }
        self.publish_report(report);
        self.report.stats = Some((paging.favorite, paging.sessions));
        None
    }

    fn preparing_text(&self) -> String {
        self.rebuilding
            .clone()
            .unwrap_or_else(|| "Preparing usage...".into())
    }

    fn report_preparing(&mut self) {
        self.paging = None;
        self.report.loading = false;
        self.report.failed = false;
        self.report.stale = self.report.report.is_some();
        self.report.preparing = true;
    }

    fn report_failed(&mut self) {
        self.paging = None;
        self.report.loading = false;
        self.report.failed = true;
        self.report.stale = self.report.report.is_some();
        self.report.preparing = false;
    }

    fn settle_quota(&mut self, info: &mut Value) {
        let accounting = info["status"] == "ready";
        let preparing = info["status"] == "preparing";
        let revision = wire::field(info, "revision").map(str::to_owned);
        let quota = &mut info["quota"];
        self.quota = match wire::field(quota, "status") {
            Some("ready") => {
                let Value::Array(providers) = quota["providers"].take() else {
                    self.quota = QuotaState::Failed(None);
                    return;
                };
                self.snapshots = providers;
                self.forecast = Some(quota["forecast"].take());
                self.quota_revision = revision.clone();
                QuotaState::Ready
            }
            Some("error") => QuotaState::Failed(wire::field(quota, "message").map(str::to_owned)),
            Some("preparing") => QuotaState::Preparing,
            None if preparing => QuotaState::Preparing,
            _ => QuotaState::Failed(None),
        };
        if ((!accounting && matches!(self.quota, QuotaState::Ready))
            || (accounting && self.quota_revision != revision))
            && let Some(forecast) = self.forecast.as_mut().and_then(Value::as_object_mut)
        {
            forecast.remove("localRates");
        }
    }

    fn settle_dashboard(&mut self, quiet: bool, mut result: io::Result<Value>) {
        self.features.publish(&mut result);
        let mut info = match result {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.quota = QuotaState::Preparing;
                self.refreshing = false;
                if quiet && self.summary.is_some() {
                    return;
                }
                self.summary_loading = false;
                self.preparing = true;
                self.failed = false;
                self.dashboard_error = None;
                return;
            }
            Err(error) => {
                let message = error.to_string();
                self.quota = QuotaState::Failed(Some(message.clone()));
                if quiet {
                    self.live_failed = true;
                } else {
                    self.preparing = false;
                    self.summary_loading = false;
                    self.refreshing = false;
                    self.failed = true;
                    self.dashboard_error = Some(message);
                }
                return;
            }
        };
        self.rebuilding = info["notice"].as_str().map(str::to_owned);
        self.settle_quota(&mut info);
        self.refreshing = false;
        if info["status"] == "preparing" {
            if quiet && self.summary.is_some() {
                return;
            }
            self.summary_loading = false;
            self.preparing = true;
            self.failed = false;
            self.dashboard_error = None;
            return;
        }
        self.preparing = false;
        self.summary_loading = false;
        self.live_failed = false;
        if info["status"] != "ready" {
            self.failed = true;
            self.dashboard_error = None;
            return;
        }
        self.failed = false;
        self.dashboard_error = None;
        if info["summary"].is_object() {
            self.summary = Some(info["summary"].take());
        }
        self.backfilling = info["backfilling"] == true;
        self.as_of = info["asOf"].as_f64();
        let as_of = info["live"]["asOf"].as_f64().unwrap_or(0.0);
        if info["live"].is_object() && as_of >= self.live_as_of {
            self.live_as_of = as_of;
            self.live = Some(info["live"].take());
        }
    }

    pub(crate) fn hold(&mut self, session: Option<&str>, messages: &[Value]) {
        let Some(session) = session else {
            return;
        };
        self.asked = messages
            .iter()
            .filter(|message| message["type"] == "user")
            .filter_map(|message| {
                Some((
                    (session.to_owned(), message["id"].as_str()?.to_owned()),
                    message["text"].as_str()?.to_owned(),
                ))
            })
            .collect();
    }

    fn name_prompts(&self, rows: &mut [Value]) {
        let first = self.offset_of(self.view);
        for (index, row) in rows.iter_mut().enumerate() {
            let anchor = &row["dimensions"]["anchor"];
            let asked = anchor["sessionID"]
                .as_str()
                .zip(anchor["inputID"].as_str())
                .and_then(|(session, input)| {
                    self.asked.get(&(session.to_owned(), input.to_owned()))
                });
            let identified = anchor.is_object()
                || row["label"]
                    .as_str()
                    .is_some_and(|label| label.starts_with("msg_"));
            if identified {
                row["label"] = json!(ycoding_client::wording::prompt_label(
                    asked.map(String::as_str),
                    first + index + 1,
                ));
            }
        }
    }

    fn settle_report(&mut self, result: io::Result<Value>) -> bool {
        let report = match result {
            Ok(info) if info["status"] == "preparing" => {
                self.report_preparing();
                return true;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.report_preparing();
                return true;
            }
            Ok(mut info) if info["status"] == "ready" && info["breakdown"]["rows"].is_array() => {
                self.as_of = info["asOf"].as_f64();
                let mut report = info["breakdown"].take();
                if let Some(rows) = report["rows"].as_array_mut()
                    && rows.len() > PAGE_SIZE
                {
                    rows.truncate(PAGE_SIZE);
                    report["nextOffset"] =
                        json!(self.offset_of(self.view).saturating_add(PAGE_SIZE));
                }
                if group(self.view) == "prompt"
                    && let Some(rows) = report["rows"].as_array_mut()
                {
                    self.name_prompts(rows);
                }
                report
            }
            Ok(info) if info["status"] == "ready" && info["breakdown"].is_null() => {
                self.report_preparing();
                return true;
            }
            _ => {
                self.report_failed();
                return false;
            }
        };
        self.publish_report(report);
        false
    }

    fn publish_report(&mut self, report: Value) {
        let rows = report["rows"].as_array().map_or(&[][..], |v| v);
        let keep = self
            .selected
            .as_ref()
            .filter(|key| rows.iter().any(|row| wire::field(row, "key") == Some(key)));
        self.selected = keep.cloned().or_else(|| {
            rows.first()
                .and_then(|row| wire::field(row, "key"))
                .map(str::to_owned)
        });
        self.report.report = Some(report);
        self.report.loading = false;
        self.report.failed = false;
        self.report.stale = false;
        self.report.preparing = false;
    }

    pub(crate) fn configurable_dialog_open(&self) -> bool {
        matches!(
            self.dialog,
            Some(Dialog::Filter(..) | Dialog::Custom(_) | Dialog::Group(_) | Dialog::Range(_))
        )
    }

    pub(crate) fn configurable_dialog_key(
        &mut self,
        key: Key,
        keymap: &Keymap,
        timeout: Duration,
    ) -> Vec<Request> {
        if matches!(key, Key::Click { .. }) {
            self.dialog_leader = None;
            return self.key(key, keymap).unwrap_or_default();
        }
        let select = matches!(self.dialog, Some(Dialog::Group(_) | Dialog::Range(_)));
        let uses_leader = if select {
            keymap.select_uses_leader()
        } else {
            keymap.uses_leader(DIALOG_PROMPT_SUBMIT)
        };
        if key != Key::Escape && uses_leader && keymap.leader(&key) {
            self.dialog_leader = Some(Instant::now());
            return Vec::new();
        }
        let prefixed = self
            .dialog_leader
            .take()
            .is_some_and(|started| started.elapsed() <= timeout);
        if prefixed && key != Key::Escape {
            let matches = if select {
                keymap.select_in_scope(true, &key).is_some()
            } else {
                keymap.dialog_prompt_submit(&key, true)
            };
            if !matches {
                return Vec::new();
            }
        }
        self.dialog_key(key, keymap, prefixed)
    }

    pub(crate) fn key(&mut self, key: Key, keymap: &Keymap) -> Option<Vec<Request>> {
        if let Key::Click { col, row } = key {
            return self.click(col, row, keymap);
        }
        if self.dialog.is_some() {
            return Some(self.dialog_key(key, keymap, false));
        }
        if self.features.open
            && !matches!(
                key,
                Key::Tab | Key::BackTab | Key::Left | Key::Right | Key::Char('z')
            )
        {
            return Some(self.feature_key(key));
        }
        if self.view == 0 && key == Key::Enter {
            self.features.open = true;
            return Some(Vec::new());
        }
        if let Some(requests) = self.control_key(&key) {
            return Some(requests);
        }
        let mut requests = Vec::new();
        match key {
            Key::Escape => return None,
            Key::Char('r') => {
                requests.extend(self.refresh(true, false));
                requests.extend(self.load_report());
                requests.extend(self.reload_incidents());
            }
            Key::Left | Key::BackTab => {
                return Some(self.select_view((self.view + VIEWS.len() - 1) % VIEWS.len()));
            }
            Key::Right | Key::Tab => return Some(self.select_view((self.view + 1) % VIEWS.len())),
            Key::Char('f') if VIEWS[self.view] == "stats" => {
                self.dialog = Some(Dialog::Range(self.range.index()));
            }
            Key::Char(dashboard::METRIC_KEY)
                if self.view == 0
                    || matches!(VIEWS[self.view], "stats" | "incidents")
                    || self.table_view().is_some() =>
            {
                self.metric = (self.metric + 1) % dashboard::METRICS.len();
            }
            Key::Char(dashboard::TABLE_KEY) if self.table_view().is_some() => {
                self.table = !self.table;
                self.report_scroll.set(0);
            }
            Key::PageUp | Key::PageDown
                if self.incidents.is_some() || VIEWS[self.view] == "stats" =>
            {
                let step = self.page_step.get().max(1);
                let scroll = self.scroll.get();
                self.scroll.set(if key == Key::PageUp {
                    scroll.saturating_sub(step)
                } else {
                    scroll + step
                });
            }
            key if self.incidents.is_some() => {
                if matches!(key, Key::Up | Key::Down | Key::Home | Key::End) {
                    self.scroll.set(0);
                }
                requests.extend(self.incident_key(key));
            }
            key if self.table_view().is_some() => requests.extend(self.report_key(key)),
            key if self.report_view().is_none() => self.simple_key(key),
            _ => {}
        }
        Some(requests)
    }

    fn click(&mut self, col: usize, row: usize, keymap: &Keymap) -> Option<Vec<Request>> {
        if let Some(panel) = self.dialog_panel(self.size.get(), keymap) {
            return Some(self.dialog_click(panel, col, row, keymap));
        }
        let hit = self
            .hits
            .borrow()
            .iter()
            .rev()
            .find(|(y, from, to, _)| *y == row && (*from..*to).contains(&col))
            .map(|hit| hit.3.clone());
        match hit {
            None => Some(Vec::new()),
            Some(Click::Back) if self.features.open => self.key(Key::Escape, keymap),
            Some(Click::Back) => None,
            Some(Click::Refresh) => self.key(Key::Char('r'), keymap),
            Some(Click::View(view)) => Some(self.select_view(view)),
            Some(Click::Key(key)) => self.key(key, keymap),
            Some(Click::Row(key)) => {
                if self.selected.as_deref() == Some(key.as_str()) {
                    self.open_details();
                } else {
                    self.selected = Some(key);
                }
                Some(Vec::new())
            }
            Some(Click::Incident(key)) => Some(self.select_incident(Some(key))),
            Some(Click::Feature(id)) => {
                self.select_feature(id);
                Some(Vec::new())
            }
            Some(Click::Metric(metric)) => {
                self.metric = metric;
                Some(Vec::new())
            }
        }
    }

    fn dialog_click(
        &mut self,
        panel: Panel,
        col: usize,
        row: usize,
        keymap: &Keymap,
    ) -> Vec<Request> {
        let inside = (panel.x..panel.x + panel.width).contains(&col)
            && (panel.y..panel.y + panel.lines.len()).contains(&row);
        if let Some(Dialog::Receipt(receipt)) = &self.dialog {
            let esc = panel.x + panel.width.saturating_sub(7);
            if !inside || row == panel.y + 1 && (esc..esc + 3).contains(&col) {
                return self.dialog_key(Key::Escape, keymap, false);
            }
            if row + 2 == panel.y + panel.lines.len()
                && (panel.x + 3..panel.x + 13).contains(&col)
                && self.learning_link(receipt)
            {
                return self.dialog_key(Key::Char('l'), keymap, false);
            }
            return Vec::new();
        }
        if !inside {
            self.dialog = None;
            return Vec::new();
        }
        let at = row - panel.y;
        let size = self.size.get();
        let header = match self.dialog {
            Some(Dialog::Details { .. }) => 1,
            Some(Dialog::Group(_)) => 2,
            _ => 2.min(crate::dialog::bounded_height(size.1, size.1).saturating_sub(3)),
        };
        let esc = panel.x + panel.width.saturating_sub(7);
        if at == header && (esc..esc + 3).contains(&col) {
            self.dialog = None;
            return Vec::new();
        }
        let options = self.group_options();
        match &mut self.dialog {
            Some(Dialog::Group(select)) => {
                let list = crate::dialog::View::new(&options, &select.filter.text());
                let viewport = crate::dialog::dialog_viewport(size, &list);
                let Some(index) = select.hit(&list, at, viewport) else {
                    return Vec::new();
                };
                let Some(&group) = list.order.get(index) else {
                    return Vec::new();
                };
                self.dialog = None;
                self.select_group(group)
            }
            Some(Dialog::Range(selected)) => {
                let (header, first, rows) = Self::range_panel_window(size, *selected);
                let Some(index) = at.checked_sub(header + 1).filter(|index| *index < rows) else {
                    return Vec::new();
                };
                self.dialog = None;
                self.select_range(first + index)
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn destination(&self) -> &'static str {
        match VIEWS[self.view] {
            "incidents"
                if self
                    .incidents
                    .as_ref()
                    .is_some_and(|page| page.selected_row().is_some()) =>
            {
                "incident"
            }
            "incidents" => "incidents",
            "models" => "cost",
            "usage" => "quota",
            _ => "usage",
        }
    }

    pub(crate) fn open_destination(&mut self, id: &str) -> Vec<Request> {
        let view = match id {
            "incidents" => "incidents",
            "cost" => "models",
            "quota" => "usage",
            _ => return Vec::new(),
        };
        let Some(index) = VIEWS.iter().position(|entry| *entry == view) else {
            return Vec::new();
        };
        self.select_view(index)
    }

    pub(crate) fn on_quota(&self) -> bool {
        self.view == 1
    }

    fn select_view(&mut self, view: usize) -> Vec<Request> {
        if self.features.open {
            if view == self.view {
                return self.feature_key(Key::Escape);
            }
            self.features.open = false;
            self.features.chart_due = false;
        }
        let mounted = self.reports_mounted();
        let incidents = self.incidents.is_some();
        self.view = view;
        self.scroll.set(0);
        self.report_scroll.set(0);
        let mut requests = Vec::new();
        if VIEWS[view] != "incidents" {
            self.incidents = None;
        } else if !incidents {
            self.incidents = Some(Incidents::new());
            requests.extend(self.load_incidents(true));
        }
        if mounted && !self.reports_mounted() {
            self.report_token = Self::next_serial();
            self.sorting = None;
            self.page = None;
            self.grouping = None;
            self.filters = Default::default();
            self.range = Range::All;
            self.period_offset = 0;
            self.range_error = None;
            self.selected = None;
            self.report = Report::default();
            self.paging = None;
        }
        requests.extend(self.load_report());
        self.leave_controls();
        requests.extend(self.chart_request(view, 0));
        if matches!(VIEWS[view], "stats" | "incidents") {
            requests.extend(self.chart_request(0, 0));
        }
        requests
    }

    fn simple_key(&mut self, key: Key) {
        let content = self.simple_rows().0.len();
        let space = self.simple_viewport();
        let viewport = if VIEWS[self.view] == "usage" && content > space && space > 1 {
            space - 1
        } else {
            space
        };
        let limit = content.saturating_sub(viewport);
        let scroll = self.scroll.get();
        let next = match key {
            Key::Up => scroll.saturating_sub(1),
            Key::Down => scroll + 1,
            Key::Home => 0,
            Key::End => limit,
            Key::PageUp => scroll.saturating_sub(viewport.max(1)),
            Key::PageDown => scroll + viewport.max(1),
            Key::Char('d') if self.view == 1 => {
                self.details = !self.details;
                scroll
            }
            Key::Char(key) if self.view == 0 => {
                if let Some(sort) = Sort::from_key(key) {
                    self.overview_sort = Sort::toggle(self.overview_sort, sort);
                }
                scroll
            }
            _ => scroll,
        };
        self.scroll.set(next.min(limit));
    }

    fn report_key(&mut self, key: Key) -> Option<Request> {
        let view = self.table_view()?;
        let rows = self.report_rows();
        let index = rows
            .iter()
            .position(|row| wire::field(row, "key") == self.selected.as_deref())
            .unwrap_or(0);
        let page = self.report_viewport().max(1);
        let target = match key {
            Key::Up => Some(index.saturating_sub(1)),
            Key::Down => Some(index + 1),
            Key::Home => Some(0),
            Key::End => Some(rows.len().saturating_sub(1)),
            Key::PageUp => Some(index.saturating_sub(page)),
            Key::PageDown => Some(index + page),
            _ => None,
        };
        if let Some(target) = target {
            if let Some(row) = rows.get(target.min(rows.len().saturating_sub(1))) {
                self.selected = wire::field(row, "key").map(str::to_owned);
            }
            return None;
        }
        match key {
            Key::Char('[') => {
                self.page = Some((view, self.offset_of(view).saturating_sub(PAGE_SIZE)));
                self.load_report()
            }
            Key::Char(']') => {
                let next = self
                    .report
                    .report
                    .as_ref()
                    .and_then(|report| report["nextOffset"].as_u64())?;
                self.page = Some((view, next as usize));
                self.load_report()
            }
            Key::Char('b') => {
                self.open_group();
                None
            }
            Key::Enter => {
                let task = self
                    .report_rows()
                    .into_iter()
                    .find(|row| wire::field(row, "key") == self.selected.as_deref())
                    .filter(|row| {
                        self.group_of(view) == "task"
                            && wire::field(&row["dimensions"], "sessionID").is_some()
                    });
                match task {
                    Some(row) if self.controls.on => {
                        return self.follow(&row, "task", false).pop();
                    }
                    _ => self.open_details(),
                }
                None
            }
            Key::Char('f') => {
                self.dialog = Some(Dialog::Range(self.range.index()));
                None
            }
            Key::Char('<') if !matches!(self.range, Range::All) => {
                self.period_offset = self.period_offset.saturating_add(1);
                self.page = Some((view, 0));
                self.load_report()
            }
            Key::Char('>') if self.period_offset > 0 => {
                self.period_offset -= 1;
                self.page = Some((view, 0));
                self.load_report()
            }
            Key::Char(key) if FILTERS.iter().any(|(_, bind, _)| *bind == key) => {
                let field = FILTERS.iter().position(|(_, bind, _)| *bind == key)?;
                let mut value = Editor::default();
                value.insert(self.filters[field].as_deref().unwrap_or(""));
                self.dialog = Some(Dialog::Filter(field, value));
                None
            }
            Key::Char(key) => {
                let sort = Sort::from_key(key)?;
                let (current, ascending) = self.sort_of(view);
                let (sort, ascending) = Sort::toggle((current, ascending), sort);
                self.sorting = Some((view, sort, ascending));
                self.page = Some((view, 0));
                self.load_report()
            }
            _ => None,
        }
    }

    fn dialog_key(&mut self, key: Key, keymap: &Keymap, prefixed: bool) -> Vec<Request> {
        let Some(dialog) = self.dialog.take() else {
            return Vec::new();
        };
        match dialog {
            Dialog::Receipt(receipt) => {
                self.dialog = self.receipt_key(receipt, key);
                Vec::new()
            }
            Dialog::Group(mut select) => {
                let options = self.group_options();
                let list = crate::dialog::View::new(&options, &select.filter.text());
                let viewport = crate::dialog::dialog_viewport(self.size.get(), &list);
                match select.bound_key_in_scope(key, keymap, &list, viewport, prefixed) {
                    crate::dialog::Outcome::Close => Vec::new(),
                    crate::dialog::Outcome::Submit(index) => self.select_group(index),
                    crate::dialog::Outcome::None => {
                        self.dialog = Some(Dialog::Group(select));
                        Vec::new()
                    }
                }
            }
            Dialog::Range(selected) => {
                if key == Key::Escape {
                    return Vec::new();
                }
                let last = RANGES.len() - 1;
                let selected = match keymap.select_in_scope(prefixed, &key) {
                    Some(SelectAction::Submit) => return self.select_range(selected),
                    Some(SelectAction::Previous) => selected.checked_sub(1).unwrap_or(last),
                    Some(SelectAction::Next) => (selected + 1) % RANGES.len(),
                    Some(SelectAction::Home | SelectAction::PageDown) => 0,
                    Some(SelectAction::End | SelectAction::PageUp) => last,
                    None => selected,
                };
                self.dialog = Some(Dialog::Range(selected));
                Vec::new()
            }
            Dialog::Filter(field, mut value) => match key {
                Key::Escape => Vec::new(),
                key if keymap
                    .commands(prefixed, &key)
                    .contains(&DIALOG_PROMPT_SUBMIT) =>
                {
                    if self.features.open {
                        self.features.filter(field, value.text().trim());
                        return Vec::new();
                    }
                    let Some(view) = self.table_view() else {
                        return Vec::new();
                    };
                    let input_text = value.text();
                    let text = input_text.trim();
                    self.filters[field] = (!text.is_empty()).then(|| text.to_owned());
                    if field == 0 {
                        self.filters[1] = None;
                    }
                    self.page = Some((view, 0));
                    self.load_report().into_iter().collect()
                }
                key => {
                    value.edit(key);
                    self.dialog = Some(Dialog::Filter(field, value));
                    Vec::new()
                }
            },
            Dialog::Custom(mut value) => match key {
                Key::Escape => Vec::new(),
                key if keymap
                    .commands(prefixed, &key)
                    .contains(&DIALOG_PROMPT_SUBMIT) =>
                {
                    match Range::parse(&value.text()) {
                        Some(range) => self.change_range(range),
                        None => {
                            if self.features.open {
                                self.features.invalid_range = true;
                                return Vec::new();
                            }
                            match &mut self.incidents {
                                Some(state) => state.range_error = Some(RANGE_ERROR.into()),
                                None => self.range_error = Some(RANGE_ERROR.into()),
                            }
                            Vec::new()
                        }
                    }
                }
                key => {
                    value.edit(key);
                    self.dialog = Some(Dialog::Custom(value));
                    Vec::new()
                }
            },
            Dialog::Details { row, group, scroll } => {
                let page = self.details_viewport();
                let limit = self.details_content(&row, group).len().saturating_sub(page);
                let scroll = match key {
                    Key::Escape => return Vec::new(),
                    Key::PageUp => scroll.saturating_sub(page),
                    Key::PageDown => (scroll + page).min(limit),
                    Key::Char(bind @ ('j' | 'u')) if self.controls.on => {
                        return self.follow(&row, group, bind == 'u');
                    }
                    _ => scroll,
                };
                self.dialog = Some(Dialog::Details { row, group, scroll });
                Vec::new()
            }
        }
    }

    fn select_range(&mut self, selected: usize) -> Vec<Request> {
        if selected == RANGES.len() - 1 {
            self.dialog = Some(Dialog::Custom(Editor::default()));
            return Vec::new();
        }
        [
            Range::All,
            Range::Last(1),
            Range::Last(7),
            Range::Last(28),
            Range::Last(30),
        ]
        .into_iter()
        .nth(selected)
        .map(|range| self.change_range(range))
        .unwrap_or_default()
    }

    fn change_range(&mut self, range: Range) -> Vec<Request> {
        if self.features.open {
            self.features.set_range(range);
            return Vec::new();
        }
        if let Some(state) = &mut self.incidents {
            state.range = range;
            state.range_error = None;
            state.offset = 0;
            return self.load_incidents(true);
        }
        let Some(view) = self.report_view() else {
            return Vec::new();
        };
        self.range = range;
        self.period_offset = 0;
        self.range_error = None;
        self.page = Some((view, 0));
        self.load_report().into_iter().collect()
    }

    fn select_group(&mut self, index: usize) -> Vec<Request> {
        if self.features.open {
            self.dialog = self.features.choose_filter(index);
            return Vec::new();
        }
        if let Some(state) = &mut self.incidents {
            let group = ["model", "agent"][index];
            let changed = state.group != group || state.offset != 0;
            state.group = group;
            state.offset = 0;
            return if changed {
                self.load_incidents(true)
            } else {
                Vec::new()
            };
        }
        let Some(view) = self.table_view() else {
            return Vec::new();
        };
        self.grouping = Some((view, GROUPS[index].0));
        self.page = Some((view, 0));
        self.load_report().into_iter().collect()
    }

    fn group_options(&self) -> Vec<SelectOption> {
        if self.features.open {
            return self.features.options();
        }
        let (titles, current) = match &self.incidents {
            Some(state) => (vec!["Model", "Agent"], usize::from(state.group == "agent")),
            None => (
                GROUPS.iter().map(|(_, title)| *title).collect(),
                self.table_view()
                    .and_then(|view| {
                        GROUPS
                            .iter()
                            .position(|(value, _)| *value == self.group_of(view))
                    })
                    .unwrap_or(0),
            ),
        };
        titles
            .into_iter()
            .enumerate()
            .map(|(index, title)| SelectOption {
                title: title.to_owned(),
                description: None,
                category: String::new(),
                keywords: String::new(),
                footer: String::new(),
                current: index == current,
            })
            .collect()
    }

    fn open_group(&mut self) {
        let options = self.group_options();
        let selected = options
            .iter()
            .position(|option| option.current)
            .unwrap_or(0);
        let list = crate::dialog::View::new(&options, "");
        let viewport = crate::dialog::dialog_viewport(self.size.get(), &list);
        self.dialog = Some(Dialog::Group(Select {
            selected,
            offset: (selected + 1).saturating_sub(viewport),
            ..Default::default()
        }));
    }

    fn open_details(&mut self) {
        let Some(view) = self.table_view() else {
            return;
        };
        let row = self
            .report_rows()
            .into_iter()
            .find(|row| wire::field(row, "key") == self.selected.as_deref());
        if let Some(row) = row {
            self.dialog = Some(Dialog::Details {
                row,
                group: self.group_of(view),
                scroll: 0,
            });
        }
    }

    fn next_serial() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        SERIAL.fetch_add(1, Ordering::Relaxed)
    }

    fn load_incidents(&mut self, force: bool) -> Vec<Request> {
        let now = self.now();
        let token = Self::next_serial();
        let zone = &self.controls.zone;
        let Some(state) = &mut self.incidents else {
            return Vec::new();
        };
        let mut query = json!({"group": state.group, "offset": state.offset, "limit": PAGE_SIZE});
        if let Some((from, to)) = state.range.bounds_shifted(now, 0, zone) {
            query["from"] = json!(from as i64);
            query["to"] = json!(to as i64);
        }
        let key = query.to_string();
        if !force && key == state.report.key {
            return Vec::new();
        }
        state.token = token;
        state.confirming = false;
        state.clear_failed = false;
        let mut requests = vec![Request::Incidents { token, query }];
        if state.report.key == key && state.report.report.is_some() {
            state.report.loading = true;
            state.report.failed = false;
            state.report.stale = true;
        } else {
            state.report = Report {
                key,
                loading: true,
                ..Report::default()
            };
            requests.extend(self.select_incident(None));
        }
        requests
    }

    fn reload_incidents(&mut self) -> Vec<Request> {
        if self.incidents.is_none() {
            return Vec::new();
        }
        let mut requests = self.load_incidents(true);
        requests.extend(self.load_detail());
        requests
    }

    fn select_incident(&mut self, key: Option<String>) -> Vec<Request> {
        let Some(state) = &mut self.incidents else {
            return Vec::new();
        };
        if state.selected == key {
            return Vec::new();
        }
        state.selected = key;
        self.load_detail()
    }

    fn load_detail(&mut self) -> Vec<Request> {
        let detail = Self::next_serial();
        let clear = Self::next_serial();
        let Some(state) = &mut self.incidents else {
            return Vec::new();
        };
        state.detail_token = detail;
        state.clear_token = clear;
        state.confirming = false;
        state.clearing = false;
        state.clear_failed = false;
        state.recent = Load::Loading;
        state.guidance = Load::Loading;
        let agent = state.group == "agent";
        let Some(row) = state.selected_row() else {
            return Vec::new();
        };
        let model = json!({"provider": row["providerID"], "model": row["modelID"]});
        let mut recent = model.clone();
        if agent && let Some(name) = wire::field(row, "agent") {
            recent["agent"] = json!(name);
        }
        recent["limit"] = json!(RECENT_LIMIT);
        vec![
            Request::Recent {
                token: detail,
                query: recent,
            },
            Request::Guidance {
                token: detail,
                query: model,
                clear: false,
            },
        ]
    }

    fn settle_incidents(&mut self, token: u64, result: io::Result<Value>) -> Vec<Request> {
        let Some(state) = &mut self.incidents else {
            return Vec::new();
        };
        if state.token != token {
            return Vec::new();
        }
        let report = match result {
            Ok(mut report) if report["rows"].is_array() => {
                if let Some(rows) = report["rows"].as_array_mut() {
                    rows.truncate(PAGE_SIZE);
                }
                report
            }
            _ => {
                state.report.loading = false;
                state.report.failed = true;
                state.report.stale = state.report.report.is_some();
                return Vec::new();
            }
        };
        let rows = report["rows"].as_array().map_or(&[][..], |rows| rows);
        let keep = state
            .selected
            .clone()
            .filter(|key| rows.iter().any(|row| incident_key(row) == *key))
            .or_else(|| rows.first().map(incident_key));
        state.report.report = Some(report);
        state.report.loading = false;
        state.report.failed = false;
        state.report.stale = false;
        self.select_incident(keep)
    }

    fn incident_key(&mut self, key: Key) -> Vec<Request> {
        let Some(state) = &self.incidents else {
            return Vec::new();
        };
        let rows = state.rows();
        let index = rows
            .iter()
            .position(|row| Some(incident_key(row)) == state.selected)
            .unwrap_or(0);
        let target = match key {
            Key::Up => Some(index.saturating_sub(1)),
            Key::Down => Some(index + 1),
            Key::Home => Some(0),
            Key::End => Some(rows.len().saturating_sub(1)),
            _ => None,
        };
        if let Some(target) = target {
            let key = rows
                .get(target.min(rows.len().saturating_sub(1)))
                .map(incident_key);
            return match key {
                Some(key) => self.select_incident(Some(key)),
                None => Vec::new(),
            };
        }
        let offset = state.offset;
        let next = state.next_offset();
        let range = state.range.index();
        match key {
            Key::Char('[') => return self.incident_page(offset.saturating_sub(PAGE_SIZE)),
            Key::Char(']') => {
                return next
                    .map(|next| self.incident_page(next))
                    .unwrap_or_default();
            }
            Key::Char('b') => self.open_group(),
            Key::Char('f') => self.dialog = Some(Dialog::Range(range)),
            Key::Ctrl('r') => return self.reload_incidents(),
            Key::Char('t') => return self.retry_incident(),
            Key::Ctrl('d') => return self.request_clear(),
            _ => {}
        }
        Vec::new()
    }

    fn incident_page(&mut self, offset: usize) -> Vec<Request> {
        let Some(state) = &mut self.incidents else {
            return Vec::new();
        };
        if state.offset == offset {
            return Vec::new();
        }
        state.offset = offset;
        self.load_incidents(true)
    }

    fn request_clear(&mut self) -> Vec<Request> {
        let token = Self::next_serial();
        let Some(state) = &mut self.incidents else {
            return Vec::new();
        };
        let ready =
            matches!(&state.guidance, Load::Ready(value) if wire::field(value, "text").is_some());
        let Some(row) = state.selected_row() else {
            return Vec::new();
        };
        if state.clearing || !ready {
            return Vec::new();
        }
        if !state.confirming || !self.confirm_shown.replace(false) {
            state.clear_failed = false;
            state.confirming = true;
            return Vec::new();
        }
        let query = json!({"provider": row["providerID"], "model": row["modelID"]});
        state.confirming = false;
        state.clearing = true;
        state.clear_token = token;
        state.clear_key = state.selected.clone();
        vec![Request::Guidance {
            token,
            query,
            clear: true,
        }]
    }

    fn range_panel_window(size: (usize, usize), selected: usize) -> (usize, usize, usize) {
        let capacity = crate::dialog::bounded_height(size.1, size.1);
        let header = 2.min(capacity.saturating_sub(3));
        let rows = capacity.saturating_sub(header + 2).min(RANGES.len());
        let first = selected
            .saturating_sub(rows.saturating_sub(1))
            .min(RANGES.len().saturating_sub(rows));
        (header, first, rows)
    }

    fn dialog_panel(&self, size: (usize, usize), keymap: &Keymap) -> Option<Panel> {
        let dialog = self.dialog.as_ref()?;
        let (width, height) = size;
        let panel = crate::dialog::bounded_width(width, crate::dialog::PANEL_WIDTH);
        let capacity = crate::dialog::bounded_height(height, height);
        let x = 0;
        let y = 0;
        let header = 2.min(capacity.saturating_sub(3));
        let mut rows: Vec<Vec<(usize, Span, Option<Color>)>> = vec![Vec::new(); header];
        let filter_title;
        let title: &str = match dialog {
            Dialog::Group(select) => {
                let options = self.group_options();
                let list = crate::dialog::View::new(&options, &select.filter.text());
                let title = if self.features.open {
                    "Feature filters"
                } else if self.incidents.is_some() {
                    "Incident grouping"
                } else {
                    "Usage group"
                };
                return Some(crate::dialog::select_panel(
                    title,
                    select,
                    &options,
                    &list,
                    size,
                    crate::dialog::Layout::Dialog,
                ));
            }
            Dialog::Details { row, group, scroll } => {
                return Some(self.details_panel(row, group, *scroll, size));
            }
            Dialog::Receipt(receipt) => return Some(self.receipt_panel(receipt, size)),
            Dialog::Range(_) if self.features.open => "Trend dates · totals unchanged",
            Dialog::Range(_) => "Usage range",
            Dialog::Filter(field, _) if self.features.open => {
                filter_title = features::filter_title(*field);
                &filter_title
            }
            Dialog::Filter(field, _) => FILTERS[*field].2,
            Dialog::Custom(_) if self.controls.zone.utc => "Date range (UTC)",
            Dialog::Custom(_) => "Date range (local time)",
        };
        rows.push(vec![
            (3, bold(title, TEXT), None),
            (panel.saturating_sub(7), span("esc", SUBDUED), None),
        ]);
        let search = || {
            vec![
                (3, span("▌", ACTIVE), None),
                (6, span("Search", SUBDUED), None),
            ]
        };
        let mut cursor = None;
        let option = |rows: &mut Vec<Vec<(usize, Span, Option<Color>)>>,
                      title: &str,
                      active: bool,
                      current: bool| {
            let fg = if current { INFO } else { TEXT };
            let mut row = vec![(6, styled(title, fg, active), None)];
            if current {
                row.push((3, span("●", fg), None));
            }
            if active {
                row.push((0, span("", fg), Some(SELECTED)));
                row.push((1, span("▌", ACTIVE), None));
            }
            rows.push(row);
        };
        match dialog {
            Dialog::Range(selected) => {
                let (_, first, visible) = Self::range_panel_window(size, *selected);
                for (index, label) in RANGES.iter().enumerate().skip(first).take(visible) {
                    option(
                        &mut rows,
                        if index == RANGES.len() - 1 && !self.controls.zone.utc {
                            "Custom local range"
                        } else {
                            label
                        },
                        index == *selected,
                        index
                            == if self.features.open {
                                self.features.range.index()
                            } else {
                                self.range.index()
                            },
                    );
                }
            }
            Dialog::Filter(_, value) | Dialog::Custom(value) => {
                if capacity >= 12 {
                    rows.extend([Vec::new(), Vec::new()]);
                    rows.push(search());
                    rows.push(Vec::new());
                }
                if capacity >= 5
                    && let Dialog::Custom(_) = dialog
                {
                    rows.push(vec![(
                        6,
                        span("From is inclusive; To is exclusive.", TEXT),
                        None,
                    )]);
                }
                let placeholder = if let Dialog::Custom(_) = dialog {
                    "FROM..TO (YYYY-MM-DD..YYYY-MM-DD)"
                } else {
                    "Leave empty for all"
                };
                if value.text().is_empty() {
                    rows.push(vec![(6, span(placeholder, SUBDUED), None)]);
                } else {
                    rows.push(vec![(
                        6,
                        span(&crate::terminal::safe(&value.text()), TEXT),
                        None,
                    )]);
                }
                cursor = (panel > 6 && rows.len() <= capacity).then(|| {
                    (
                        6 + value.cursor_cells().min(panel.saturating_sub(10)),
                        rows.len() - 1,
                    )
                });
                if capacity >= 12 {
                    rows.push(Vec::new());
                    if let Dialog::Filter(..) = dialog {
                        rows.push(Vec::new());
                    }
                }
                let submit = keymap.dialog_prompt_hint();
                if submit.is_empty() {
                    rows.push(Vec::new());
                } else {
                    rows.push(vec![
                        (6, span(&submit, TEXT), None),
                        (6 + cell_width(&submit), span(" confirm", SUBDUED), None),
                    ]);
                }
            }
            Dialog::Group(_) | Dialog::Details { .. } | Dialog::Receipt(_) => {}
        }
        rows.push(Vec::new());
        rows.truncate(capacity);
        let mut canvas = Canvas::new(panel, rows.len());
        for (index, row) in rows.iter().enumerate() {
            canvas.fill(index, PANEL);
            for (column, (text, fg, strong), bg) in row {
                if let Some(bg) = bg {
                    if text.is_empty() {
                        canvas.fill(index, *bg);
                    } else {
                        canvas.fill_span(*column, column + cell_width(text), index, *bg);
                    }
                }
                canvas.draw(*column, index, panel, &[styled(text, *fg, *strong)]);
            }
        }
        Some(
            Panel {
                x,
                y,
                width: panel,
                lines: canvas.frame().lines,
                cursor,
            }
            .centered(size),
        )
    }

    fn report_rows(&self) -> Vec<Value> {
        self.report
            .report
            .as_ref()
            .and_then(|report| report["rows"].as_array().cloned())
            .unwrap_or_default()
    }

    pub(crate) fn session_frame(
        &self,
        app: &crate::session::App,
        size: (usize, usize),
        now: f64,
    ) -> Frame {
        let mut facts = Vec::new();
        if self.view == 0 && !self.features.open && app.id.is_some() {
            let mut context = Vec::new();
            if let Some((used, prefix)) = crate::rail::context_percent(app) {
                context.push(format!("Context {prefix}{}%", used.round()));
            }
            if let Some(total) = crate::rail::last_reported(app) {
                context.push(total);
            }
            if let Some(hit) = crate::rail::cache_hit(app) {
                context.push(format!("Step cache {hit}%"));
            }
            if !context.is_empty() {
                facts.push(context.join(" · "));
            }
            let (cost, _) = crate::atelier::cost(app);
            let mut prices = format!("Session cost: {cost}");
            if let Some(models) = app
                .usage_summary()
                .and_then(|summary| summary["models"].as_array())
            {
                prices.push_str(&format!(" · Models used: {}", models.len()));
            }
            facts.push(prices);
            let goal = match app.autonomy["goalRequest"]["status"].as_str() {
                Some("accepted" | "generating") => "pending",
                _ => match app.autonomy["goal"]["status"].as_str() {
                    Some("active") => "on",
                    Some("completed") => "completed",
                    Some("stopped") => "stopped",
                    Some("exhausted") => "exhausted",
                    _ if app.autonomy.get("goal").is_some_and(Value::is_null) => "off",
                    _ => "not reported",
                },
            };
            let defer = match app.autonomy["effective"]["deferred"].as_bool() {
                Some(true) => "on",
                Some(false) => "off",
                None => "not reported",
            };
            facts.push(format!(
                "Goal {goal} · Defer {defer} · Graphics {}",
                app.settings.graphics_mode()
            ));
        }
        self.session_facts.replace(facts);
        self.frame(size, now, &app.keymap)
    }

    pub(crate) fn frame(&self, size: (usize, usize), now: f64, keymap: &Keymap) -> Frame {
        self.size.set(size);
        self.now.set(now);
        self.hits.borrow_mut().clear();
        let (width, height) = size;
        self.confirm_shown.set(false);
        let mut canvas = Canvas::new(width, height);
        if width == 0 || height == 0 {
            return canvas.frame();
        }
        canvas.draw(3, 1, width, &[bold("Usage", TEXT)]);
        let right = width.saturating_sub(3);
        let actions = hints(&[("r", "refresh"), ("esc", "back")]);
        let start = right.saturating_sub(actions.len());
        if start > 9 {
            canvas.place_from(start, 1, &actions);
        }
        self.hit(1, start, start + 9, Click::Refresh);
        self.hit(1, right.saturating_sub(8), right, Click::Back);
        let (kicker, scope) = self.kicker();
        canvas.draw(3, 2, right, &[span(kicker, LABEL)]);
        let scope_at = right.saturating_sub(cell_width(&scope));
        if scope_at >= 6 + cell_width(kicker) {
            canvas.draw(scope_at, 2, right, &[span(&scope, SUBDUED)]);
        }
        if self.view == 0 && (self.controls.on || self.features.report_available()) {
            self.feature_heading(&mut canvas);
        }
        let (footer, footer_lines) = self.footer(width);
        let footer_top = height.saturating_sub(footer.max(3));
        for (y, line) in footer_lines.iter().enumerate() {
            canvas.place(footer_top + (footer.max(3) - footer) / 2 + y, line);
        }
        self.navigation(&mut canvas);
        let notices = self.notice_rows(width);
        for (y, row) in notices.iter().enumerate() {
            let mut cells = vec![Glyph::blank(); 3];
            cells.extend(row.iter().cloned());
            canvas.place(6 + y, &cells);
        }
        let top = 6 + notices.len();
        let bottom = footer_top.max(top);
        if self.features.open {
            self.draw_features(&mut canvas, top, bottom);
        } else if self.report_view().is_none() {
            self.draw_simple(&mut canvas, top, bottom);
        } else if self.table_view().is_some() {
            self.draw_report(&mut canvas, top, bottom);
        } else if self.incidents.is_some() {
            let confirm = self.clear_confirmation();
            self.confirm_shown.set(confirm.is_some() && bottom > top);
            self.draw_paged(&mut canvas, top, bottom, confirm, |tall| {
                self.draw_incidents(tall, top, bottom, height);
            });
        } else {
            self.draw_paged(&mut canvas, top, bottom, None, |tall| {
                self.draw_stats(tall, top, bottom);
            });
        }
        let mut frame = canvas.frame();
        if let Some(panel) = self.dialog_panel(size, keymap) {
            crate::dialog::overlay(&mut frame, panel);
        }
        frame
    }

    /// The view's kicker for the first visible row and the data scope shown at its right.
    fn kicker(&self) -> (&'static str, String) {
        if self.features.open {
            return ("FEATURE COMPARISON", self.feature_scope());
        }
        match VIEWS[self.view] {
            "overview" => (
                "BACKEND ANALYTICS · RETAINED REQUEST HISTORY",
                "YCoding backend".into(),
            ),
            "usage" => (
                "PROVIDER-REPORTED QUOTA WINDOWS",
                "Recorded consumption is not provider quota".into(),
            ),
            "incidents" => (
                "RETAINED MODEL INCIDENTS · BACKEND-WIDE",
                self.incidents
                    .as_ref()
                    .map(|state| state.range.label())
                    .unwrap_or_default(),
            ),
            _ => {
                let mut label = format!("All sessions · {}", self.range.label());
                if self.period_offset > 0 && !matches!(self.range, Range::All) {
                    let noun = if self.period_offset == 1 {
                        "period"
                    } else {
                        "periods"
                    };
                    label.push_str(&format!(" · −{} {noun}", self.period_offset));
                }
                ("RETAINED ANALYTICS · NOT A BILL", label)
            }
        }
    }

    /// One `▌` notice per loading, refresh or failure state of the active view, in priority order.
    fn notices(&self) -> Vec<(Cow<'_, str>, Color)> {
        let mut notices: Vec<(Cow<'_, str>, Color)> = Vec::new();
        if self.features.open {
            return notices;
        }
        let shown = self.as_of.map_or_else(
            || "stale data".to_owned(),
            |as_of| {
                let minutes = ((self.now() - as_of).max(0.0) / 60_000.0).floor();
                format!("data from {minutes}m ago")
            },
        );
        let view = VIEWS[self.view];
        if let Some((text, ink)) = &self.controls.notice {
            notices.push((text.as_str().into(), *ink));
        }
        if let Some(hint) = self.control_hint() {
            notices.push((hint.into(), SUBDUED));
        }
        if self.backfilling && view != "incidents" {
            notices.push(("Loading older usage. Totals are partial.".into(), WARNING));
        }
        match view {
            "overview" if self.summary.is_some() => {
                if self.preparing {
                    notices.push((self.preparing_text().into(), WARNING));
                } else if self.summary_loading {
                    notices.push((
                        "Refreshing YCoding backend usage · showing previous data".into(),
                        WARNING,
                    ));
                }
                if self.failed {
                    let message = match &self.dashboard_error {
                        Some(error) => format!(
                            "YCoding backend usage refresh failed ({error}) · showing {shown}"
                        ),
                        None => format!("YCoding backend usage refresh failed · showing {shown}"),
                    };
                    notices.push((message.into(), ERROR));
                }
            }
            "overview" => {}
            "usage" => {
                if self.preparing {
                    notices.push((self.preparing_text().into(), WARNING));
                }
                if self.failed {
                    notices.push((
                        "Some provider usage could not be refreshed.".into(),
                        WARNING,
                    ));
                }
            }
            "incidents" => {
                let Some(state) = &self.incidents else {
                    return notices;
                };
                if let Some(error) = &state.range_error {
                    notices.push((error.into(), ERROR));
                }
                if state.report.loading && state.report.report.is_some() {
                    notices.push(("Refreshing · showing previous data".into(), WARNING));
                }
                if state.report.failed {
                    notices.push((
                        if state.report.stale {
                            "Refresh failed · showing stale data · ctrl+r retry".into()
                        } else {
                            "Incident report could not be loaded. ctrl+r retry".into()
                        },
                        ERROR,
                    ));
                }
            }
            _ => {
                if let Some(error) = &self.range_error
                    && self.table_view().is_some()
                {
                    notices.push((error.into(), ERROR));
                }
                if self.report.report.is_some() && (self.report.loading || self.report.preparing) {
                    notices.push(("Updating · showing the last totals".into(), WARNING));
                } else if self.report.preparing {
                    notices.push((self.preparing_text().into(), WARNING));
                }
                if self.report.failed {
                    notices.push((
                        match (self.report.stale, self.table_view().is_some()) {
                            (true, _) => format!("Refresh failed · showing {shown}").into(),
                            (false, true) => "Usage report could not be loaded.".into(),
                            (false, false) => "Activity graph could not be loaded.".into(),
                        },
                        ERROR,
                    ));
                }
            }
        }
        notices
    }

    fn notice_rows(&self, width: usize) -> Vec<Vec<Glyph>> {
        let inner = width.saturating_sub(6).max(1);
        self.notices()
            .into_iter()
            .flat_map(|(text, ink)| wrap(&glyphs(&[span("▌ ", ink), span(&text, ink)]), inner))
            .collect()
    }

    fn body_top(&self) -> usize {
        6 + self.notice_rows(self.size.get().0).len()
    }

    fn footer(&self, width: usize) -> (usize, Vec<Vec<Glyph>>) {
        if self.features.open {
            return self.feature_footer(width);
        }
        let mut items = vec![("←→", "views")];
        items.push((
            "↑↓",
            if self.report_view().is_some() {
                "select"
            } else {
                "scroll"
            },
        ));
        if self.table_view().is_some() {
            items.push(("enter", "details"));
            if !self.table {
                items.push(("v", "table"));
            }
        }
        items.extend([("r", "refresh"), ("esc", "back")]);
        let rows = wrap(&hints(&items), width.saturating_sub(6).max(1))
            .into_iter()
            .map(|row| {
                let mut cells = vec![Glyph::blank(); 3];
                cells.extend(row);
                cells
            })
            .collect::<Vec<_>>();
        (rows.len(), rows)
    }

    fn navigation(&self, canvas: &mut Canvas) {
        let count = ((canvas.width + 1).saturating_sub(6) / (NAV_CELL + 1)).max(1);
        let start = self.view.min(VIEWS.len().saturating_sub(count));
        let end = VIEWS.len().min(start + count);
        let mut x = 3;
        for (index, view) in (start..end).enumerate() {
            if index > 0 {
                x += 1;
            }
            let label = view_label(view);
            let limit = (x + NAV_CELL).min(canvas.width.saturating_sub(3));
            if view == self.view {
                canvas.draw(x, 4, limit, &[bold(&label, INFO)]);
                canvas.draw(
                    x,
                    5,
                    limit,
                    &[span(&"▔".repeat(cell_width(&label)), crate::chrome::ACTIVE)],
                );
            } else {
                canvas.draw(x, 4, limit, &[span(&label, SUBDUED)]);
            }
            self.hit(4, x, x + NAV_CELL, Click::View(view));
            x += NAV_CELL;
        }
        if start > 0 {
            canvas.draw(1, 4, 2, &[span("‹", SUBDUED)]);
        }
        if end < VIEWS.len() && canvas.width > 3 {
            canvas.draw(canvas.width - 2, 4, canvas.width - 1, &[span("›", SUBDUED)]);
        }
    }

    fn simple_viewport(&self) -> usize {
        let (width, height) = self.size.get();
        height
            .saturating_sub(self.footer(width).0.max(3))
            .saturating_sub(self.body_top())
    }

    fn hit(&self, y: usize, from: usize, to: usize, click: Click) {
        self.hits.borrow_mut().push((y, from, to, click));
    }

    fn simple_rows(&self) -> (Vec<Vec<Glyph>>, Vec<(usize, Tag)>) {
        let (width, _) = self.size.get();
        let viewport = self.simple_viewport();
        let wide = width.saturating_sub(6).max(1);
        let rows = self.simple_layout(wide, wide);
        if rows.0.len() <= viewport {
            return rows;
        }
        let narrow = width.saturating_sub(7).max(1);
        if self.view == 0 {
            self.simple_layout(narrow, wide)
        } else {
            self.simple_layout(narrow, narrow)
        }
    }

    /// Draws a page of any height and shows the part that fits, naming what is left.
    fn draw_paged(
        &self,
        canvas: &mut Canvas,
        top: usize,
        bottom: usize,
        confirm: Option<String>,
        draw: impl FnOnce(&mut Canvas),
    ) {
        let mut tall = Canvas::new(canvas.width, top + PAGE_ROWS);
        let first_hit = self.hits.borrow().len();
        draw(&mut tall);
        let used = tall
            .rows
            .iter()
            .rposition(|row| {
                row.iter()
                    .any(|(glyph, bg)| *bg != BACKGROUND || !glyph.text.trim().is_empty())
            })
            .map_or(top, |row| row + 1)
            .saturating_sub(top);
        let space = bottom - top;
        let view = if used > space {
            space.saturating_sub(1)
        } else {
            space
        };
        let offset = self.scroll.get().min(used.saturating_sub(view));
        self.scroll.set(offset);
        self.page_step.set(view);
        for (row, cells) in tall
            .rows
            .into_iter()
            .skip(top + offset)
            .take(view)
            .enumerate()
        {
            canvas.rows[top + row] = cells;
        }
        if let Some(confirm) = confirm
            && space > 0
        {
            canvas.rows[bottom - 1] = Canvas::new(canvas.width, 1).rows.remove(0);
            canvas.draw(3, bottom - 1, canvas.width, &[span(&confirm, WARNING)]);
        } else if used > space && space > 0 {
            let below = used - offset - view;
            let hint = if below > 0 {
                format!("↓ {below} more lines · PgUp PgDn scroll")
            } else {
                "↑ more above · PgUp PgDn scroll".to_owned()
            };
            canvas.draw(3, bottom - 1, canvas.width, &[span(&hint, SUBDUED)]);
        }
        let mut hits = self.hits.borrow_mut();
        let added = hits.split_off(first_hit);
        hits.extend(added.into_iter().filter_map(|(y, from, to, click)| {
            let row = y.checked_sub(top + offset).filter(|row| *row < view)?;
            Some((top + row, from, to, click))
        }));
    }

    /// The second-press prompt, shown in the row that is always on screen.
    fn clear_confirmation(&self) -> Option<String> {
        let state = self.incidents.as_ref()?;
        let row = state.selected_row().filter(|_| state.confirming)?;
        Some(format!(
            "Press ctrl+d again to clear guidance for {}/{}",
            wire::field(row, "providerID").unwrap_or(""),
            wire::field(row, "modelID").unwrap_or("")
        ))
    }

    fn draw_simple(&self, canvas: &mut Canvas, top: usize, bottom: usize) {
        let (rows, tags) = self.simple_rows();
        let space = bottom - top;
        let long = VIEWS[self.view] == "usage" && rows.len() > space && space > 1;
        let viewport = if long { space - 1 } else { space };
        self.page_step.set(viewport);
        let scroll = self.scroll.get().min(rows.len().saturating_sub(viewport));
        for (index, row) in rows.iter().skip(scroll).take(viewport).enumerate() {
            let mut line = vec![Glyph::blank(); 3];
            line.extend(row.iter().cloned());
            line.truncate(canvas.width.saturating_sub(3));
            canvas.place(top + index, &line);
        }
        if long {
            let scroll = self.scroll.get().min(rows.len() - viewport);
            let below = rows.len() - scroll - viewport;
            let hint = if below > 0 {
                format!("↓ {below} more lines · PgUp PgDn scroll")
            } else {
                "↑ more above · PgUp PgDn scroll".to_owned()
            };
            canvas.draw(3, bottom - 1, canvas.width, &[span(&hint, SUBDUED)]);
        }
        for (row, tag) in tags {
            let Some(y) = row
                .checked_sub(scroll)
                .filter(|line| *line < viewport)
                .map(|line| top + line)
            else {
                continue;
            };
            match tag {
                Tag::Details => self.hit(
                    y,
                    3,
                    canvas.width.saturating_sub(4),
                    Click::Key(Key::Char('d')),
                ),
                Tag::Metrics => {
                    for (metric, (from, to)) in
                        dashboard::tabs(self.metric).1.into_iter().enumerate()
                    {
                        self.hit(y, 3 + from, 3 + to, Click::Metric(metric));
                    }
                }
                Tag::Header(measure) => {
                    let Some(columns) = OverviewColumns::new(measure) else {
                        continue;
                    };
                    let mut x = 3;
                    for (sort, _, width) in columns.cells() {
                        if let Some(sort) = sort {
                            self.hit(y, x, x + width, Click::Key(Key::Char(sort.bind())));
                        }
                        x += width;
                    }
                }
            }
        }
        if rows.len() > viewport && viewport > 0 {
            let column = canvas.width - 4;
            for y in top..top + viewport {
                canvas.put(column, y, Glyph::blank());
            }
            let track = viewport * 2;
            let range = rows.len() - viewport;
            let size = ((track as f64) / ((range + 1) as f64)).floor().max(1.0) as usize;
            let size = size.min(track);
            let start = ((scroll as f64 / range as f64) * (track - size) as f64).round() as usize;
            let end = start + size;
            for cell in start / 2..end.div_ceil(2) {
                let from = start.max(cell * 2);
                let to = end.min(cell * 2 + 2);
                let ch = match (to - from, from - cell * 2) {
                    (2, _) => "█",
                    (_, 0) => "▀",
                    _ => "▄",
                };
                canvas.put(column, top + cell, Glyph::new(ch, BORDER, false));
            }
        }
    }

    fn now(&self) -> f64 {
        self.now.get()
    }
}

impl Usage {
    fn simple_layout(&self, measure: usize, draw: usize) -> (Vec<Vec<Glyph>>, Vec<(usize, Tag)>) {
        let mut blocks = Vec::new();
        let width = self.size.get().0;
        if self.view == 1 {
            self.chart_blocks(self.view, measure, &mut blocks);
        }
        if self.view == 0 {
            let facts = self.session_facts.borrow();
            if !facts.is_empty() {
                blocks.push(Block::Text(ruled(
                    glyphs(&[span("CURRENT SESSION", LABEL)]),
                    measure,
                )));
                for line in facts.iter() {
                    blocks.push(Block::text(&[span(line, TEXT)]));
                }
                blocks.push(Block::Blank);
                blocks.push(Block::Text(ruled(
                    glyphs(&[span("BACKEND TOTALS", LABEL)]),
                    measure,
                )));
            }
            match &self.summary {
                Some(summary) => {
                    let [spend, tokens, steps, cache] = overview_figures(summary);
                    let shown = |value: String| {
                        if value.is_empty() {
                            "not reported".to_owned()
                        } else {
                            value
                        }
                    };
                    for row in dashboard::noted_cards(
                        &[
                            ("Total spend", shown(spend.value.clone())),
                            ("Recorded steps", shown(steps.value.clone())),
                        ],
                        &[&spend.note],
                        measure,
                    ) {
                        blocks.push(Block::Text(row));
                    }
                    for row in figures(&[tokens, cache], measure) {
                        blocks.push(Block::Text(row));
                    }
                }
                None => {
                    let waiting = self.preparing_text();
                    let (title, message, ink) = if self.failed {
                        (
                            "Usage unavailable",
                            self.dashboard_error
                                .as_deref()
                                .unwrap_or("YCoding backend usage could not be loaded."),
                            ERROR,
                        )
                    } else if self.preparing {
                        ("Preparing usage", waiting.as_str(), TEXT)
                    } else if self.summary_loading {
                        ("Loading usage", "Loading YCoding backend usage...", TEXT)
                    } else {
                        (
                            "No retained usage yet",
                            "No retained usage is reported across the YCoding backend.",
                            TEXT,
                        )
                    };
                    blocks.extend(empty(title, message, ink).map(Block::Text));
                }
            }
            blocks.push(Block::Blank);
            self.chart_blocks(0, measure, &mut blocks);
            if let Some(live) = &self.live {
                self.live_blocks(live, measure, &mut blocks);
            }
            if let Some(summary) = &self.summary {
                self.overview_blocks(summary, measure, &mut blocks);
            }
        }
        if self.view == 1 {
            self.quota_blocks(width.saturating_sub(7).max(1), &mut blocks);
        }
        let mut rows = Vec::new();
        let mut tags = Vec::new();
        for block in blocks {
            block.layout(measure, draw, &mut rows, &mut tags);
        }
        rows.push(Vec::new());
        (rows, tags)
    }

    fn live_blocks(&self, live: &Value, measure: usize, blocks: &mut Vec<Block>) {
        blocks.push(Block::Blank);
        let active = number(&live["active"]);
        let mut line = vec![
            span("LIVE   ", LABEL),
            span("● ", if active > 0.0 { SUCCESS } else { SUBDUED }),
            bold(&format!("{} active", format_number(active)), TEXT),
            span(
                &format!(" · {} streaming", format_number(number(&live["streaming"]))),
                SUBDUED,
            ),
        ];
        if let Some(rate) = live["outputTokensPerSecond"].as_f64() {
            line.push(span(" · ", SUBDUED));
            line.push(span(
                &format!("{} aggregate", tokens_per_second(rate)),
                INFO,
            ));
        }
        let history = live["history"].as_array().map_or(&[][..], |v| v);
        let keep = measure.saturating_sub(14).clamp(1, 60);
        let points = &history[history.len().saturating_sub(keep)..];
        if points
            .iter()
            .any(|point| point["outputTokensPerSecond"].is_number())
        {
            let values = points
                .iter()
                .map(|point| number(&point["outputTokensPerSecond"]))
                .collect::<Vec<_>>();
            line.push(span(&format!("  {}", speed_trend(&values)), INFO));
        }
        blocks.push(Block::Text(ruled(glyphs(&line), measure)));
        if self.live_failed {
            blocks.push(Block::text(&[span(
                "▌ Live updates paused · refresh to resume",
                WARNING,
            )]));
        }
        for entry in live["models"].as_array().into_iter().flatten() {
            let identity = model_identity(&entry["model"]);
            let rate = entry["outputTokensPerSecond"]
                .as_f64()
                .map(|rate| format!(" · {}", tokens_per_second(rate)))
                .unwrap_or_default();
            let text = truncate(
                &format!(
                    "{identity} · {} active · {} streaming{rate}",
                    js_number(number(&entry["active"])),
                    js_number(number(&entry["streaming"])),
                ),
                measure.saturating_sub(2).max(1),
            );
            let lead = identity.graphemes(true).count();
            let mut cells = glyphs(&[span(&text, SUBDUED)]);
            for cell in cells.iter_mut().take(lead) {
                cell.fg = TEXT;
            }
            blocks.push(Block::Indented(2, cells));
        }
    }

    fn overview_blocks(&self, summary: &Value, measure: usize, blocks: &mut Vec<Block>) {
        let mut models = summary["models"]
            .as_array()
            .into_iter()
            .flatten()
            .map(OverviewItem::model)
            .collect::<Vec<_>>();
        let (sort, ascending) = self.overview_sort;
        models.sort_by(|left, right| {
            let order = if sort == Sort::Key {
                locale_compare(&left.model, &right.model)
            } else {
                left.value(sort).total_cmp(&right.value(sort))
            };
            let order = if ascending { order } else { order.reverse() };
            order.then_with(|| locale_compare(&left.model, &right.model))
        });
        let metric = if sort == Sort::Key {
            Sort::Tokens
        } else {
            sort
        };
        let peak = models
            .iter()
            .map(|item| item.value(metric))
            .fold(0.0, f64::max);
        let mut items = vec![OverviewItem::summary(summary)];
        items.extend(models);
        blocks.push(Block::Blank);
        blocks.push(Block::Text(ruled(
            glyphs(&[span("BREAKDOWN · retained by model", LABEL)]),
            measure,
        )));
        let Some(columns) = OverviewColumns::new(measure) else {
            for (index, item) in items.iter().enumerate() {
                let total = index == 0;
                let identity = if total { "Total" } else { &item.model };
                let spent = if item.spent.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", item.spent)
                };
                blocks.push(Block::Blank);
                blocks.push(Block::text(&[styled(
                    &truncate(identity, measure),
                    TEXT,
                    total,
                )]));
                blocks.push(Block::Indented(
                    2,
                    glyphs(&[span(
                        &format!("{} in · {} out{spent}", item.input, item.output),
                        TEXT,
                    )]),
                ));
                blocks.push(Block::Indented(
                    2,
                    glyphs(&[span(
                        &format!(
                            "steps {} · reasoning {} · cache {}/{}",
                            item.steps, item.reasoning, item.cache_read, item.cache_write
                        ),
                        SUBDUED,
                    )]),
                ));
            }
            return;
        };
        let mut header = Vec::new();
        for (key, label, width) in columns.cells() {
            let sorted = key == Some(sort);
            let caption = match key {
                Some(_) if sorted => format!("{label}{}", if ascending { '▲' } else { '▼' }),
                _ => label.to_owned(),
            };
            let caption = if key == Some(Sort::Key) {
                pad_end(&caption, width)
            } else {
                pad_start(&caption, width)
            };
            header.push(styled(&caption, if sorted { INFO } else { LABEL }, sorted));
        }
        blocks.push(Block::Tagged(Tag::Header(measure), glyphs(&header)));
        for (index, item) in items.iter().enumerate() {
            let total = index == 0;
            let identity = if total { "Total" } else { &item.model };
            let ink = |key: Sort| {
                if total || key == sort { TEXT } else { SUBDUED }
            };
            let mut spans = vec![styled(
                &pad_end(&truncate(identity, columns.name - 1), columns.name),
                TEXT,
                total,
            )];
            for (key, value, width) in [
                (Sort::Steps, item.steps.clone(), 7),
                (Sort::Input, item.input.clone(), 10),
                (Sort::Output, item.output.clone(), 9),
                (Sort::Reasoning, item.reasoning.clone(), 10),
                (
                    Sort::CacheRead,
                    format!("{}/{}", item.cache_read, item.cache_write),
                    15,
                ),
                (Sort::Cost, item.spent.clone(), 10),
            ] {
                spans.push(styled(
                    &format!(" {}", pad_start(&value, width)),
                    ink(key),
                    total,
                ));
            }
            let mut cells = glyphs(&spans);
            if columns.meter > 0 && !total {
                cells.push(Glyph::blank());
                cells.push(Glyph::blank());
                cells.extend(meter(item.value(metric) / peak, columns.meter, INFO));
            }
            blocks.push(Block::Text(cells));
        }
    }

    fn quota_blocks(&self, width: usize, blocks: &mut Vec<Block>) {
        let now = self.now();
        let providers = visible_snapshots(&self.snapshots)
            .iter()
            .filter_map(|snapshot| wire::field(snapshot, "providerID"))
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        let mut reads = visible_snapshots(&self.snapshots)
            .iter()
            .map(|snapshot| snapshot["updatedAt"].as_f64().filter(|at| *at > 0.0))
            .collect::<Vec<_>>();
        reads.dedup_by_key(|at| at.map(|at| ((now - at) / 60_000.0).floor() as i64));
        let shared_read = match reads[..] {
            [] => Some(None),
            [read] => Some(read),
            _ => None,
        };
        let link = if self.details {
            "hide details"
        } else {
            "details"
        };
        let mut heading = glyphs(&[span("PROVIDER QUOTAS   ", LABEL)]);
        heading.extend(hints(&[("d", link)]));
        blocks.push(Block::Tagged(Tag::Details, heading));
        let loading = self.refreshing && self.forecast.is_none();
        if let QuotaState::Failed(Some(message)) = &self.quota {
            blocks.push(Block::text(&[span(message, ERROR)]));
        }
        let forecast = self.forecast.as_ref();
        let quotas = forecast.and_then(|forecast| forecast["quotas"].as_array());
        if !loading
            && matches!(self.quota, QuotaState::Ready | QuotaState::Failed(None))
            && quotas.is_none()
        {
            blocks.push(Block::text(&[span("Quota forecasts unavailable", SUBDUED)]));
        }
        let as_of = forecast.and_then(|forecast| forecast["asOf"].as_f64());
        let snapshots = visible_snapshots(&self.snapshots);
        for &snapshot in &snapshots {
            self.quota_section(
                snapshot,
                quotas,
                as_of.unwrap_or(now),
                shared_read.is_none(),
                width,
                blocks,
            );
        }
        if !matches!(self.quota, QuotaState::Failed(Some(_))) && snapshots.is_empty() {
            let (title, message, ink) = if loading {
                ("Loading quotas", "Loading provider quotas...", TEXT)
            } else if matches!(self.quota, QuotaState::Preparing) {
                ("Preparing quotas", "Preparing provider quotas...", TEXT)
            } else if matches!(self.quota, QuotaState::Failed(_)) {
                (
                    "Quotas unavailable",
                    "Provider quotas could not be loaded.",
                    ERROR,
                )
            } else {
                (
                    "No provider quotas",
                    "No provider quotas are reported.",
                    TEXT,
                )
            };
            blocks.extend(empty(title, message, ink).map(Block::Text));
        }
        blocks.push(Block::Blank);
        for row in dashboard::cards(
            &[
                (
                    "Quota checks",
                    self.quota_interval
                        .clone()
                        .filter(|interval| interval != "Not loaded")
                        .unwrap_or_else(|| "not reported".to_owned()),
                ),
                (
                    "Providers",
                    if providers == 0 {
                        "not reported".to_owned()
                    } else {
                        providers.to_string()
                    },
                ),
            ],
            width,
        ) {
            blocks.push(Block::Text(row));
        }
        let shown = visible_snapshots(&self.snapshots);
        for &snapshot in &shown {
            let tightest = snapshot["windows"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|window| {
                    quota_ratio(window)
                        .filter(|ratio| ratio.is_finite())
                        .map(|ratio| (ratio, window))
                })
                .max_by(|left, right| left.0.total_cmp(&right.0));
            let note = tightest
                .and_then(|(_, window)| relative_deadline(window["resetAt"].as_f64(), now))
                .unwrap_or_else(|| "reset time not reported".to_owned());
            let mut name = wire::field(snapshot, "label").unwrap_or("").to_owned();
            if let Some(profile) = wire::field(snapshot, "profile") {
                name = format!("{name} · {profile}");
            }
            let left = tightest.map(|(ratio, _)| (100.0 - ratio).clamp(0.0, 100.0));
            for row in dashboard::limit_card(&name, left, &note, width) {
                blocks.push(Block::Text(row));
            }
        }
        blocks.push(Block::Text(hints(&[
            ("r", "Refresh quotas"),
            ("i", "Refresh interval"),
        ])));
        if let Some(read) = shared_read {
            blocks.push(Block::text(&[span(
                &dashboard::last_success(read, now),
                SUBDUED,
            )]));
        }
        blocks.push(Block::Blank);
        blocks.push(Block::Text(ruled(
            glyphs(&[span("RECORDED CONSUMPTION · YCoding backend", LABEL)]),
            width,
        )));
        let rates = forecast.and_then(|forecast| forecast["localRates"].as_array());
        if loading {
            blocks.push(Block::text(&[span(
                "Loading recorded consumption...",
                SUBDUED,
            )]));
        } else if rates.is_none() && matches!(self.quota, QuotaState::Failed(Some(_))) {
            blocks.push(Block::text(&[span(
                "Recorded consumption not available",
                SUBDUED,
            )]));
        } else if rates.is_none() && (matches!(self.quota, QuotaState::Preparing) || self.preparing)
        {
            blocks.push(Block::text(&[span(
                "Preparing recorded consumption...",
                SUBDUED,
            )]));
        } else {
            self.recorded(rates, width, blocks);
        }
    }

    fn quota_section(
        &self,
        snapshot: &Value,
        quotas: Option<&Vec<Value>>,
        as_of: f64,
        each_read: bool,
        width: usize,
        blocks: &mut Vec<Block>,
    ) {
        let now = self.now();
        let status = wire::field(snapshot, "status").unwrap_or("");
        let healthy = matches!(status, "available" | "stale");
        let fresh = if healthy && !matches!(self.quota, QuotaState::Ready) {
            "stale".into()
        } else if healthy {
            freshness(snapshot, now)
        } else {
            status.to_owned()
        };
        let profile = wire::field(snapshot, "profile")
            .map(|profile| format!(" · {profile}"))
            .unwrap_or_default();
        blocks.push(Block::Blank);
        blocks.push(Block::text(&[
            bold(wire::field(snapshot, "label").unwrap_or(""), TEXT),
            span(&format!("{profile} · "), SUBDUED),
            span(&fresh, if healthy { SUBDUED } else { WARNING }),
        ]));
        if healthy && each_read {
            let read = snapshot["updatedAt"].as_f64().filter(|at| *at > 0.0);
            blocks.push(Block::Indented(
                2,
                glyphs(&[span(&dashboard::last_success(read, now), SUBDUED)]),
            ));
        }
        if self.details {
            blocks.push(Block::Indented(
                2,
                glyphs(&[span(
                    &format!(
                        "Source {} · Stability {}",
                        humanize(wire::field(snapshot, "source").unwrap_or("")),
                        humanize(wire::field(snapshot, "stability").unwrap_or(""))
                    ),
                    SUBDUED,
                )]),
            ));
        }
        let windows = snapshot["windows"].as_array().map_or(&[][..], |v| v);
        let label = windows
            .iter()
            .map(|window| cell_width(wire::field(window, "label").unwrap_or("")))
            .max()
            .unwrap_or(0)
            .min(18);
        let gauge = (width / 4).clamp(10, 32);
        let mut previous: Option<&Value> = None;
        for window in windows {
            let group = &window["group"];
            if group.is_string() && previous.is_none_or(|previous| previous["group"] != *group) {
                blocks.push(Block::Indented(
                    2,
                    glyphs(&[span(group.as_str().unwrap_or(""), LABEL)]),
                ));
            }
            previous = Some(window);
            let ratio = quota_ratio(window).filter(|ratio| ratio.is_finite());
            let deadline = relative_deadline(window["resetAt"].as_f64(), now)
                .map(|text| format!(" · {text}"))
                .unwrap_or_default();
            let mut cells = glyphs(&[span(
                &pad_end(
                    &truncate(wire::field(window, "label").unwrap_or(""), label),
                    label,
                ),
                TEXT,
            )]);
            cells.extend(glyphs(&[span("  ", TEXT)]));
            if let Some(ratio) = ratio {
                let ink = match ratio {
                    ratio if ratio >= 90.0 => ERROR,
                    ratio if ratio >= 70.0 => WARNING,
                    _ => SUCCESS,
                };
                cells.extend(meter(ratio / 100.0, gauge, ink));
                cells.extend(glyphs(&[span("  ", TEXT)]));
            }
            cells.extend(glyphs(&[span(
                &format!("{}{deadline}", window_value(window)),
                TEXT,
            )]));
            blocks.push(Block::Indented(2, cells));
            let matching = quotas.and_then(|quotas| {
                ycoding_client::quota::dashboard_forecast(&self.snapshots, quotas, snapshot, window)
            });
            match matching {
                Some(quota) if self.details => {
                    for line in forecast_lines(quota, now, as_of) {
                        blocks.push(Block::Indented(4, glyphs(&[span(&line, SUBDUED)])));
                    }
                }
                Some(quota) => {
                    let (text, tone) = forecast_summary(quota, now, as_of);
                    let mut line = vec![span(&text, tone)];
                    if quota["pace"].is_object() {
                        let (pace, tone) = pace_summary(&quota["pace"], now, as_of);
                        line.push(span(&format!(" · Pace: {pace}"), tone));
                    }
                    blocks.push(Block::Indented(4, glyphs(&line)));
                }
                None => {
                    let reason = if matches!(self.quota, QuotaState::Failed(_)) {
                        "lookup failed"
                    } else if quotas.is_none() {
                        "Not loaded"
                    } else {
                        "No matching quota observation"
                    };
                    blocks.push(Block::Indented(
                        4,
                        glyphs(&[span(&format!("Forecast unavailable · {reason}"), SUBDUED)]),
                    ));
                }
            }
        }
        if let Some(message) = wire::field(snapshot, "message") {
            blocks.push(Block::Indented(2, glyphs(&[span(message, SUBDUED)])));
        } else if windows.is_empty() {
            blocks.push(Block::Indented(
                2,
                glyphs(&[span("Quota information is not reported.", SUBDUED)]),
            ));
        }
    }

    fn recorded(&self, rates: Option<&Vec<Value>>, width: usize, blocks: &mut Vec<Block>) {
        let Some(rates) = rates else {
            blocks.push(Block::text(&[span(
                "Recorded consumption unavailable",
                SUBDUED,
            )]));
            return self.recorded_note(blocks);
        };
        if rates.is_empty() {
            blocks.push(Block::text(&[span("No recorded consumption", SUBDUED)]));
        }
        let rows = rates.iter().map(recorded_row).collect::<Vec<_>>();
        let tokens = rows.iter().map(|row| cell_width(&row.1)).max().unwrap_or(0);
        let cost = rows
            .iter()
            .map(|row| cell_width(&row.2) + if row.3 { PARTIAL.len() } else { 0 })
            .max()
            .unwrap_or(0);
        let identity = width as isize - tokens as isize - cost as isize - 4;
        let stacked = rows
            .iter()
            .any(|row| cell_width(&row.0) as isize > identity);
        for (rate, row) in rates.iter().zip(&rows) {
            let cost = if row.2.is_empty() {
                String::new()
            } else {
                format!("  {}", row.2)
            };
            let measures = format!("  {}{cost}", pad_start(&row.1, tokens));
            let mut tail = vec![];
            if row.3 {
                tail.push(span(PARTIAL, WARNING));
            }
            if stacked {
                blocks.push(Block::text(&[span(&row.0, TEXT)]));
                let mut line = vec![span(&measures, SUBDUED)];
                line.extend(tail);
                blocks.push(Block::text(&line));
            } else {
                let mut line = vec![
                    span(&pad_end(&row.0, identity.max(0) as usize), TEXT),
                    span(&measures, SUBDUED),
                ];
                line.extend(tail);
                blocks.push(Block::text(&line));
            }
            if self.details {
                for line in recorded_lines(rate) {
                    blocks.push(Block::Indented(2, glyphs(&[span(&line, SUBDUED)])));
                }
            }
        }
        self.recorded_note(blocks);
    }

    fn recorded_note(&self, blocks: &mut Vec<Block>) {
        if self.details {
            blocks.push(Block::text(&[span(
                "Local recorded consumption · not provider quota",
                SUBDUED,
            )]));
        }
    }

    fn report_viewport(&self) -> usize {
        let (width, height) = self.size.get();
        let inner = width.saturating_sub(6).max(1);
        let bottom = height.saturating_sub(self.footer(width).0.max(3));
        let head = match (self.table_view(), &self.report.report) {
            (Some(view), Some(report)) => self.report_head(view, report, inner).0.len(),
            _ => 0,
        } + 1;
        let foot = 1 + self.scope_lines(width).len() + self.sort_rows(width).len();
        let rows = bottom.saturating_sub(self.body_top() + head + foot).max(1);
        if Table::new(inner).is_none() {
            rows / 2
        } else {
            rows
        }
    }

    fn scope_lines(&self, width: usize) -> Vec<Vec<Glyph>> {
        let Some(view) = self.table_view() else {
            return Vec::new();
        };
        let Some(report) = &self.report.report else {
            return Vec::new();
        };
        let (sort, ascending) = self.sort_of(view);
        let rows = report["rows"].as_array().map_or(0, Vec::len);
        let count = format_number(number(&report["rowCount"]));
        let offset = self.offset_of(view);
        let page = if rows == 0 {
            format!("Rows 0 of {count}")
        } else {
            format!(
                "Rows {}–{} of {count}",
                format_number((offset + 1) as f64),
                format_number((offset + rows) as f64)
            )
        };
        let metered = if sort == Sort::Key {
            Sort::Tokens
        } else {
            sort
        };
        let text = format!(
            "Sort: {} {} · {page} · Meters compare {} on this page",
            sort.label(),
            if ascending { "ascending" } else { "descending" },
            metered.label(),
        );
        wrap(
            &glyphs(&[span(&text, SUBDUED)]),
            width.saturating_sub(6).max(1),
        )
    }

    /// The rows above a report table: the Total figures, the inclusive-task caution, the keyed
    /// filter row with the pointer target of each filter when it fits on one row, and the cobalt
    /// lead-in rule.
    fn report_head(
        &self,
        view: usize,
        report: &Value,
        inner: usize,
    ) -> (Vec<Vec<Glyph>>, Vec<FilterHit>) {
        let total = &report["total"];
        let gap = || span("   ", SUBDUED);
        let mut items = vec![glyphs(&[
            span("TOTAL   ", LABEL),
            bold(&format_number(number(&total["logical"])), TEXT),
            span(" steps", SUBDUED),
        ])];
        let tokens = token_total(total, format_number);
        if !tokens.is_empty() {
            items.push(glyphs(&[bold(&tokens, TEXT), span(" tokens", SUBDUED)]));
        }
        if let Some(note) = token_note(total) {
            items.push(glyphs(&[span(&note, WARNING)]));
        }
        let cost = cost_label(total);
        if let Some(prices) = PriceCoverage::read(total) {
            items.push(glyphs(&[span(&prices.label(), WARNING)]));
        }
        if !cost.is_empty() {
            let ink = if incomplete_cost(total) {
                WARNING
            } else {
                TEXT
            };
            items.push(glyphs(&[bold(&cost, ink)]));
        }
        let mut rows = arrange(&items, &[], inner)
            .0
            .into_iter()
            .flat_map(|row| wrap(&row, inner))
            .collect::<Vec<_>>();
        let group = self.group_of(view);
        if group == "task" {
            rows.extend(wrap(
                &glyphs(&[span(
                    "Inclusive task rows overlap; do not add them for a family total. Duration runs from first start to last end and includes idle time.",
                    SUBDUED,
                )]),
                inner,
            ));
        }
        let named = GROUPS
            .iter()
            .find(|(key, _)| *key == group)
            .map_or(group, |(_, label)| label);
        let range = self.range.label();
        let mut items = vec![
            ('b', "group", Some(named.to_owned())),
            ('f', "range", Some(range)),
        ];
        for (field, (_, bind, _)) in FILTERS.iter().enumerate() {
            let label = ["provider", "profile", "model", "effort"][field];
            items.push((*bind, label, self.filters[field].clone()));
        }
        let mut line: Vec<Glyph> = Vec::new();
        let mut places = Vec::new();
        for (index, (key, label, value)) in items.into_iter().enumerate() {
            let set = index > 1 && value.is_some();
            let item = glyphs(&[
                bold(&key.to_string(), TEXT),
                span(&format!(" {label} "), SUBDUED),
                span(
                    value.as_deref().unwrap_or("any"),
                    if set {
                        INFO
                    } else if value.is_some() {
                        TEXT
                    } else {
                        SUBDUED
                    },
                ),
            ]);
            if !line.is_empty() && line.len() + 3 + item.len() > inner {
                rows.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.extend(glyphs(&[gap()]));
            }
            let from = line.len();
            line.extend(item);
            places.push((rows.len(), from, line.len().min(inner), key));
            line.truncate(inner);
        }
        rows.push(line);
        rows.push(lead_rule(inner));
        (rows, places)
    }

    fn draw_report(&self, canvas: &mut Canvas, top: usize, bottom: usize) {
        let Some(view) = self.table_view() else {
            return;
        };
        let width = canvas.width;
        let inner = width.saturating_sub(6).max(1);
        let place = |canvas: &mut Canvas, y: usize, row: Vec<Glyph>| {
            if y < bottom {
                let mut cells = vec![Glyph::blank(); 3];
                cells.extend(row);
                canvas.place(y, &cells);
            }
        };
        let Some(report) = &self.report.report else {
            let state = if self.report.loading {
                Some(("Loading report", "Loading usage...", TEXT))
            } else if self.report.failed {
                Some(("Report unavailable", "Press r to try again.", ERROR))
            } else {
                None
            };
            for (at, row) in state
                .map(|(title, message, ink)| empty(title, message, ink))
                .into_iter()
                .flatten()
                .enumerate()
            {
                place(canvas, top + at, row);
            }
            return;
        };
        if !self.table {
            self.draw_dashboard(canvas, view, report, top, bottom);
            return;
        }
        let group = self.group_of(view);
        let (sort, ascending) = self.sort_of(view);
        let (head, places) = self.report_head(view, report, inner);
        let mut y = top;
        for (row, from, to, key) in places {
            self.hit(top + row, 3 + from, 3 + to, Click::Key(Key::Char(key)));
        }
        for row in head {
            place(canvas, y, row);
            y += 1;
        }
        let date = matches!(VIEWS[view], "daily" | "hourly" | "monthly");
        let indicator = if ascending { "▲" } else { "▼" };
        let mut table = Table::new(inner);
        if let Some(table) = &mut table
            && let Some(rows) = report["rows"].as_array()
            && let Some(width) = rows
                .iter()
                .filter(|row| incomplete_cost(row))
                .map(|row| crate::terminal::cell_width(&table_cost(row)))
                .max()
        {
            table.fit_cost(width);
        }
        match &table {
            Some(table) => {
                let mut header = Vec::new();
                let mut x = 3;
                for (index, (column, size)) in table.columns.iter().enumerate() {
                    let gap = usize::from(index > 0);
                    let sorted = column.sort() == Some(sort);
                    let caption = column.caption(date, table.compact);
                    let caption = if sorted {
                        format!("{caption} {indicator}")
                    } else {
                        caption.to_owned()
                    };
                    let caption = if *column == Column::Name {
                        pad_end(&caption, *size)
                    } else {
                        format!("{}{}", " ".repeat(gap), pad_start(&caption, *size))
                    };
                    if let Some(key) = column.sort() {
                        self.hit(y, x, x + size + gap, Click::Key(Key::Char(key.bind())));
                    }
                    x += size + gap;
                    header.push(styled(&caption, if sorted { INFO } else { LABEL }, sorted));
                }
                place(canvas, y, glyphs(&header));
            }
            None => {
                let heading = if date { "DATE" } else { "NAME" };
                let current = match sort {
                    Sort::Key => heading.to_owned(),
                    Sort::Tokens => "TOTAL".into(),
                    Sort::CacheRead => "CACHE READ".into(),
                    Sort::CacheWrite => "CACHE WRITE".into(),
                    other => other.wire().to_uppercase(),
                };
                place(
                    canvas,
                    y,
                    wrap(
                        &glyphs(&[
                            span(
                                &format!("{heading} · STEPS / TOTAL TOKENS / COST · "),
                                LABEL,
                            ),
                            bold(&format!("{current} {indicator}"), INFO),
                        ]),
                        inner,
                    )
                    .remove(0),
                );
            }
        }
        y += 1;
        let foot = 1 + self.scope_lines(width).len() + self.sort_rows(width).len();
        let area_bottom = bottom.saturating_sub(foot).max(y + 1);
        let rows = report["rows"].as_array().map_or(&[][..], |v| v);
        let per = if table.is_some() { 1 } else { 2 };
        let viewport = area_bottom - y;
        let selected = rows
            .iter()
            .position(|row| wire::field(row, "key") == self.selected.as_deref());
        let mut scroll = self
            .report_scroll
            .get()
            .min((rows.len() * per).saturating_sub(viewport));
        if let Some(index) = selected {
            if index * per < scroll {
                scroll = index * per;
            } else if index * per + per > scroll + viewport {
                scroll = index * per + per - viewport;
            }
        }
        self.report_scroll.set(scroll);
        if rows.is_empty() {
            for (at, row) in empty(
                "No usage in this range",
                "No retained usage matches this range and these filters.",
                TEXT,
            )
            .into_iter()
            .enumerate()
            {
                if y + at < area_bottom {
                    place(canvas, y + at, row);
                }
            }
        }
        let metric = if sort == Sort::Key {
            Sort::Tokens
        } else {
            sort
        };
        let measures = rows
            .iter()
            .map(|row| measured(row, metric))
            .collect::<Vec<_>>();
        let peak = measures.iter().flatten().copied().fold(0.0, f64::max);
        for (index, row) in rows.iter().enumerate() {
            let chosen = selected == Some(index);
            let label = report_label(row, group);
            let mark = if chosen { "▌ " } else { "  " };
            let name = |text: String, size: usize| {
                styled(
                    &pad_end(&truncate(&text, size.saturating_sub(1).max(1)), size),
                    TEXT,
                    chosen,
                )
            };
            let lines = match &table {
                Some(table) => {
                    let mut cells = glyphs(&[span(mark, ACTIVE)]);
                    for (position, (column, size)) in table.columns.iter().enumerate() {
                        let gap = if position > 0 { " " } else { "" };
                        match column {
                            Column::Name => {
                                cells.extend(glyphs(&[name(label.clone(), size - 2)]));
                            }
                            Column::Meter => {
                                cells.extend(glyphs(&[span(gap, TEXT)]));
                                let share = measures[index].map_or(0.0, |value| value / peak);
                                cells.extend(meter(share, *size, INFO));
                            }
                            other => {
                                let (value, ink) = other.value(row);
                                cells.extend(glyphs(&[styled(
                                    &format!("{gap}{}", pad_start(&value, *size)),
                                    ink,
                                    chosen && ink != SUBDUED,
                                )]));
                            }
                        }
                    }
                    vec![cells]
                }
                None => {
                    let mut second = vec![span(
                        &format!(
                            "  {}",
                            crate::sheet_view::noun(
                                &format_number(number(&row["logical"])),
                                "step"
                            )
                        ),
                        SUBDUED,
                    )];
                    let tokens = token_total(row, compact_number);
                    if !tokens.is_empty() {
                        second.push(span(" · ", SUBDUED));
                        second.push(span(&format!("{tokens} tokens"), TEXT));
                    } else if coverage(row) == Some(Coverage::Unreported) {
                        second.push(span(" · ", SUBDUED));
                        second.push(span(
                            &cache_only_note(row).unwrap_or_else(|| "no token counts".to_owned()),
                            SUBDUED,
                        ));
                    }
                    let cost = table_cost(row);
                    if !cost.is_empty() {
                        second.push(span(" · ", SUBDUED));
                        let ink = if incomplete_cost(row) { WARNING } else { TEXT };
                        second.push(span(&cost, ink));
                    }
                    let mut first = glyphs(&[span(mark, ACTIVE)]);
                    first.extend(glyphs(&[name(label, inner.saturating_sub(2).max(1))]));
                    vec![first, glyphs(&second)]
                }
            };
            for (offset, cells) in lines.into_iter().enumerate() {
                let Some(target) = (index * per + offset)
                    .checked_sub(scroll)
                    .filter(|line| *line < viewport)
                    .map(|line| y + line)
                else {
                    continue;
                };
                if chosen {
                    canvas.fill_span(3, width - 3, target, crate::chrome::SELECTED);
                }
                if let Some(key) = wire::field(row, "key") {
                    self.hit(target, 3, width - 3, Click::Row(key.to_owned()));
                }
                place(
                    canvas,
                    target,
                    wrap(&cells, inner).into_iter().next().unwrap_or_default(),
                );
            }
        }
        let mut y = area_bottom;
        let legend = if table.as_ref().is_some_and(|table| !table.compact) {
            LEGEND
        } else {
            "STEPS model calls · TOKENS include cache · ≥ lower bound · details hold every token category"
        };
        place(
            canvas,
            y,
            glyphs(&[span(&truncate(legend, inner), SUBDUED)]),
        );
        y += 1;
        for row in self.scope_lines(width) {
            place(canvas, y, row);
            y += 1;
        }
        let (rows, places) = self.sort_items(width);
        let keys = [
            Key::Char('d'),
            Key::Char('t'),
            Key::Char('c'),
            Key::Char('f'),
            Key::Enter,
            Key::Char('['),
            Key::Char(']'),
        ];
        for ((row, left, size), key) in places.into_iter().zip(keys) {
            self.hit(y + row, 3 + left, 3 + left + size, Click::Key(key));
        }
        for row in rows {
            place(canvas, y, row);
            y += 1;
        }
    }

    fn sort_rows(&self, width: usize) -> Vec<Vec<Glyph>> {
        self.sort_items(width).0
    }

    fn sort_items(&self, width: usize) -> Arranged {
        let (Some(view), Some(report)) = (self.table_view(), &self.report.report) else {
            return (Vec::new(), Vec::new());
        };
        arrange(
            &[
                hints(&[("d", "date/name")]),
                hints(&[("t", "tokens")]),
                hints(&[("c", "cost")]),
                hints(&[("f", "range")]),
                hints(&[("enter", "details")]),
            ],
            &[
                pager("[", "previous", self.offset_of(view) > 0),
                pager("]", "next", report["nextOffset"].is_number()),
            ],
            width.saturating_sub(6).max(1),
        )
    }
}

impl Usage {
    fn draw_stats(&self, canvas: &mut Canvas, top: usize, bottom: usize) {
        let width = canvas.width;
        let inner = width.saturating_sub(6).max(1);
        let available = width.saturating_sub(10).max(8);
        let cell = if available >= 52 * 3 { 3 } else { 2 };
        let weeks = (available / cell).clamp(1, 52);
        let mut y = top;
        let end = canvas.rows.len();
        let line = |canvas: &mut Canvas, y: &mut usize, cells: Vec<Glyph>| {
            for row in wrap(&cells, inner) {
                if *y < end {
                    let mut line = vec![Glyph::blank(); 3];
                    line.extend(row);
                    canvas.place(*y, &line);
                }
                *y += 1;
            }
        };
        let Some(report) = &self.report.report else {
            let state = if self.report.loading {
                Some(("Loading activity", "Loading daily usage...", TEXT))
            } else if self.report.failed {
                Some(("Activity unavailable", "Press r to try again.", ERROR))
            } else {
                None
            };
            for row in state
                .map(|(title, message, ink)| empty(title, message, ink))
                .into_iter()
                .flatten()
            {
                line(canvas, &mut y, row);
            }
            return;
        };
        let rows = report["rows"].as_array().map_or(&[][..], |rows| rows);
        let days_by_key = rows
            .iter()
            .filter_map(|row| Some((wire::field(row, "key")?.get(..10)?, row)))
            .collect::<std::collections::BTreeMap<_, _>>();
        let by_day = |day: &str| days_by_key.get(day).copied();
        let (start, today) = stats_start(self.controls.zone.wall(self.now()));
        let days = ((today - start) / DAY).floor() as usize + 1;
        let active = (0..days)
            .map(|index| {
                by_day(&iso(start + index as f64 * DAY)[..10]).map_or(0.0, known_tokens) > 0.0
            })
            .collect::<Vec<_>>();
        let longest = active
            .iter()
            .fold((0, 0), |(run, best), value| {
                let run = if *value { run + 1 } else { 0 };
                (run, best.max(run))
            })
            .1;
        let trailing = if active.last() == Some(&true) {
            &active[..]
        } else {
            &active[..active.len().saturating_sub(1)]
        };
        let current = trailing.len()
            - trailing
                .iter()
                .rposition(|value| !value)
                .map_or(0, |at| at + 1);
        let total = &report["total"];
        let cost = table_cost(total);
        let strip = [
            Figure {
                caption: "TOTAL TOKENS",
                value: if coverage(total) == Some(Coverage::Unreported) {
                    "No measurements".into()
                } else {
                    token_total(total, compact_number)
                },
                ink: TEXT,
                note: if matches!(self.range, Range::All) {
                    "last 52 weeks".into()
                } else {
                    self.range.label()
                },
            },
            Figure {
                caption: "TOTAL COST",
                value: if cost.is_empty() {
                    wording::NO_RECORDED_COST.into()
                } else {
                    cost.clone()
                },
                ink: match cost.as_str() {
                    "" => SUBDUED,
                    _ if incomplete_cost(total) => WARNING,
                    _ => TEXT,
                },
                note: "retained estimate".into(),
            },
            Figure {
                caption: "ACTIVE DAYS",
                value: format!(
                    "{}/{}",
                    format_number(active.iter().filter(|value| **value).count() as f64),
                    format_number(days as f64)
                ),
                ink: TEXT,
                note: format!("{} days with tokens", self.controls.zone.word()),
            },
            Figure {
                caption: "CURRENT STREAK",
                value: day_count(current),
                ink: TEXT,
                note: format!("longest {}", day_count(longest)),
            },
        ];
        let performance = dashboard::performance(total);
        let window = if matches!(self.range, Range::All) {
            "Last 52 weeks".to_owned()
        } else {
            self.range.label()
        };
        line(
            canvas,
            &mut y,
            glyphs(&[
                bold("f", TEXT),
                span(" window ", SUBDUED),
                span(&window, TEXT),
            ]),
        );
        for row in dashboard::cards(
            &[
                ("First token", performance[0].1.clone()),
                ("Output per second", performance[1].1.clone()),
                ("Cache hit", cache_hit(total)),
            ],
            inner,
        ) {
            line(canvas, &mut y, row);
        }
        if bottom.saturating_sub(top) >= 30 {
            for row in self.activity(inner) {
                line(canvas, &mut y, row);
            }
        }
        for row in figures(&strip, inner) {
            line(canvas, &mut y, row);
        }
        y += 1;
        line(canvas, &mut y, glyphs(&[bold("Breakdown", TEXT)]));
        for (label, value) in &performance {
            line(
                canvas,
                &mut y,
                glyphs(&[span(&format!("{label}   "), SUBDUED), span(value, TEXT)]),
            );
        }
        y += 1;
        line(
            canvas,
            &mut y,
            ruled(
                glyphs(&[span(&format!("ACTIVITY · LAST {weeks} WEEKS"), LABEL)]),
                inner,
            ),
        );
        let graph = today - (weekday(today) + (weeks - 1) * 7) as f64 * DAY;
        let maximum = rows.iter().map(known_tokens).fold(1.0, f64::max);
        let level = |row: Option<&Value>| {
            let tokens = row.map_or(0.0, known_tokens);
            if tokens == 0.0 {
                return 0;
            }
            match tokens / maximum {
                ratio if ratio >= 0.75 => 4,
                ratio if ratio >= 0.5 => 3,
                ratio if ratio >= 0.25 => 2,
                _ => 1,
            }
        };
        let mut months = String::new();
        for week in 0..weeks {
            let date = graph + (week * 7) as f64 * DAY;
            let (_, month, day, ..) = civil(date);
            let starts = if week == 0 {
                day <= 7
            } else {
                civil(date - 7.0 * DAY).1 != month
            };
            let position = week * cell;
            let used = months.chars().count();
            if !starts || position < used + usize::from(used > 0) {
                continue;
            }
            months = format!("{months:<position$}{}", MONTHS[month as usize - 1]);
        }
        line(
            canvas,
            &mut y,
            glyphs(&[span(&format!("    {months}"), LABEL)]),
        );
        for (index, label) in WEEKDAYS.iter().enumerate() {
            let mut spans = vec![span(&format!("{label} "), LABEL)];
            for week in 0..weeks {
                let time = graph + (week * 7 + index) as f64 * DAY;
                if time > today {
                    spans.push(span(&" ".repeat(cell), SUBDUED));
                    continue;
                }
                let level = level(by_day(&iso(time)[..10]));
                spans.push(span(
                    &format!("{} ", LEVELS[level].repeat(cell - 1)),
                    if level == 0 { SEPARATOR } else { SUCCESS },
                ));
            }
            line(canvas, &mut y, glyphs(&spans));
        }
        let mut legend = vec![span("Less ", SUBDUED), span("· ", SEPARATOR)];
        legend.push(span(&LEVELS[1..].join(" "), SUCCESS));
        legend.push(span(
            &format!(
                " More · height = tokens per {} day",
                self.controls.zone.word()
            ),
            SUBDUED,
        ));
        line(canvas, &mut y, glyphs(&legend));
        y += 1;
        line(
            canvas,
            &mut y,
            ruled(glyphs(&[span("HIGHLIGHTS", LABEL)]), inner),
        );
        let busiest = rows
            .iter()
            .fold(None, |best: Option<&Value>, row| match best {
                Some(best) if known_tokens(row) <= known_tokens(best) => Some(best),
                _ => Some(row),
            });
        let (favorite, sessions) = self.report.stats.clone().unwrap_or((None, 0.0));
        let busiest = busiest.map_or("No usage yet".to_owned(), |day| {
            let tokens = token_total(day, compact_number);
            let date = wire::field(day, "key")
                .unwrap_or("")
                .chars()
                .take(10)
                .collect::<String>();
            if tokens.is_empty() {
                date
            } else {
                format!("{date} · {tokens} tokens")
            }
        });
        let columns = [
            [
                ("Favorite model", favorite.unwrap_or("No usage yet".into())),
                ("Sessions", format_number(sessions)),
            ],
            [
                ("Longest streak", day_count(longest)),
                ("Busiest day", busiest),
            ],
        ];
        let half = inner / 2;
        let mut height = 0;
        for (column, stats) in columns.iter().enumerate() {
            let mut at = y;
            for (label, value) in stats {
                let cells = glyphs(&[span(&pad_end(label, 16), LABEL), span(value, TEXT)]);
                for row in wrap(&cells, half.saturating_sub(2).max(1)) {
                    if at < end {
                        canvas.place_from(3 + column * half, at, &row);
                    }
                    at += 1;
                }
            }
            height = height.max(at - y);
        }
        let note = if rows.is_empty() {
            "No usage recorded in the last 52 weeks."
        } else {
            "Retained history only; missing days do not prove inactivity."
        };
        let mut y = bottom.saturating_sub(1).max(y + height);
        line(canvas, &mut y, glyphs(&[span(note, SUBDUED)]));
    }

    fn draw_incidents(&self, canvas: &mut Canvas, top: usize, bottom: usize, height: usize) {
        let Some(state) = &self.incidents else {
            return;
        };
        let width = canvas.width;
        let end = canvas.rows.len();
        let inner = width.saturating_sub(6).max(1);
        let mut y = top;
        let line = |canvas: &mut Canvas, y: &mut usize, cells: Vec<Glyph>| {
            for row in wrap(&cells, inner) {
                if *y < end {
                    let mut line = vec![Glyph::blank(); 3];
                    line.extend(row);
                    canvas.place(*y, &line);
                }
                *y += 1;
            }
        };
        let Some(report) = &state.report.report else {
            let empty_state = if state.report.loading {
                Some(("Loading incidents", "Loading incidents...", TEXT))
            } else if state.report.failed {
                Some(("Incidents unavailable", "Press ctrl+r to try again.", ERROR))
            } else {
                None
            };
            for row in empty_state
                .map(|(title, message, ink)| empty(title, message, ink))
                .into_iter()
                .flatten()
            {
                line(canvas, &mut y, row);
            }
            return;
        };
        let group = state.group;
        let count = |value: &Value| format_number(number(value));
        let shown = state.rows();
        let recovered = if report["groups"].as_u64() == Some(shown.len() as u64) {
            format_number(shown.iter().map(|row| number(&row["fallbacks"])).sum())
        } else {
            "not reported".to_owned()
        };
        for row in dashboard::cards(
            &[
                ("Model incidents", count(&report["groups"])),
                ("Recovered", recovered),
            ],
            inner,
        ) {
            line(canvas, &mut y, row);
        }
        let charted = height >= 40;
        if charted {
            for row in self.activity(inner) {
                line(canvas, &mut y, row);
            }
        }
        line(canvas, &mut y, glyphs(&[bold("Incident details", TEXT)]));
        line(
            canvas,
            &mut y,
            glyphs(&[
                span("INCIDENTS   ", LABEL),
                bold(&count(&report["groups"]), TEXT),
                span(&format!(" groups · Group {group}"), SUBDUED),
            ]),
        );
        line(
            canvas,
            &mut y,
            hints(&[
                ("b", "group"),
                ("f", "range"),
                ("ctrl+r", "refresh"),
                ("ctrl+d", "clear guidance"),
                ("[ ]", "page"),
            ]),
        );
        line(canvas, &mut y, lead_rule(inner));
        let rows = state.rows();
        let page = if rows.is_empty() {
            format!("Rows 0 of {}", count(&report["groups"]))
        } else {
            format!(
                "Rows {}–{} of {}",
                format_number((state.offset + 1) as f64),
                format_number((state.offset + rows.len()) as f64),
                count(&report["groups"])
            )
        };
        let scope = wrap(
            &glyphs(&[span(
                &format!("Range: {} · {page}", state.range.label()),
                SUBDUED,
            )]),
            inner,
        );
        let (pager, places) = arrange(
            &[hints(&[
                ("b", "group"),
                ("f", "range"),
                ("ctrl+r", "refresh"),
            ])],
            &[
                pager("[", "previous", state.offset > 0),
                pager("]", "next", state.next_offset().is_some()),
            ],
            inner,
        );
        let footer = 1 + scope.len() + pager.len();
        if rows.is_empty() {
            for row in empty("No incidents", "No incidents recorded in this range.", TEXT) {
                line(canvas, &mut y, row);
            }
        } else {
            let name = inner.saturating_sub(50).max(22);
            let fits = inner >= 72;
            if fits {
                let heading = if group == "agent" {
                    "MODEL · AGENT"
                } else {
                    "MODEL"
                };
                line(
                    canvas,
                    &mut y,
                    glyphs(&[span(
                        &format!(
                            "{} {} {} {} {}",
                            pad_end(heading, name),
                            pad_start("FALLBACKS", 10),
                            pad_start("ESCALATED", 10),
                            pad_start("REJECTED", 10),
                            pad_start("LAST", 16)
                        ),
                        LABEL,
                    )]),
                );
            }
            let per = if fits { 1 } else { 2 };
            let reserved = if charted { 31 } else { 22 };
            let viewport = (rows.len() * per).min((height.saturating_sub(reserved) / 2).max(3));
            let selected = rows
                .iter()
                .position(|row| Some(incident_key(row)) == state.selected);
            let mut scroll = state
                .table_scroll
                .get()
                .min((rows.len() * per).saturating_sub(viewport));
            if let Some(index) = selected {
                if index * per < scroll {
                    scroll = index * per;
                } else if index * per + per > scroll + viewport {
                    scroll = index * per + per - viewport;
                }
            }
            state.table_scroll.set(scroll);
            for (index, row) in rows.iter().enumerate() {
                let chosen = selected == Some(index);
                let label = incident_label(row, group);
                let mark = span(if chosen { "▌ " } else { "  " }, ACTIVE);
                let tally = |value: &Value, ink: Color| {
                    if number(value) > 0.0 { ink } else { SUBDUED }
                };
                let lines = if fits {
                    vec![vec![
                        mark,
                        styled(
                            &pad_end(&truncate(&label, name - 3), name - 2),
                            TEXT,
                            chosen,
                        ),
                        span(" ", TEXT),
                        span(
                            &pad_start(&count(&row["fallbacks"]), 10),
                            tally(&row["fallbacks"], WARNING),
                        ),
                        span(" ", TEXT),
                        span(
                            &pad_start(&count(&row["escalated"]), 10),
                            tally(&row["escalated"], INFO),
                        ),
                        span(" ", TEXT),
                        span(
                            &pad_start(&count(&row["rejected"]), 10),
                            tally(&row["rejected"], ERROR),
                        ),
                        span(" ", TEXT),
                        span(&pad_start(&self.stamp(number(&row["last"])), 16), SUBDUED),
                    ]]
                } else {
                    vec![
                        vec![
                            mark,
                            styled(
                                &truncate(&label, inner.saturating_sub(2).max(1)),
                                TEXT,
                                chosen,
                            ),
                        ],
                        vec![span(
                            &format!(
                                "  {} fallbacks · {} escalated · {} rejected · last {}",
                                count(&row["fallbacks"]),
                                count(&row["escalated"]),
                                count(&row["rejected"]),
                                self.stamp(number(&row["last"]))
                            ),
                            SUBDUED,
                        )],
                    ]
                };
                for (offset, spans) in lines.iter().enumerate() {
                    let Some(target) = (index * per + offset)
                        .checked_sub(scroll)
                        .filter(|line| *line < viewport)
                        .map(|line| y + line)
                        .filter(|target| *target < end)
                    else {
                        continue;
                    };
                    if chosen {
                        canvas.fill_span(3, width - 3, target, crate::chrome::SELECTED);
                    }
                    self.hit(target, 3, width - 3, Click::Incident(incident_key(row)));
                    let mut cells = vec![Glyph::blank(); 3];
                    cells.extend(
                        wrap(&glyphs(spans), inner)
                            .into_iter()
                            .next()
                            .unwrap_or_default(),
                    );
                    canvas.place(target, &cells);
                }
            }
            y += viewport + 1;
            let detail = self.incident_detail(state, inner);
            let detail_bottom = bottom.saturating_sub(footer).max(y + detail.len().max(4));
            for (index, row) in detail.into_iter().enumerate() {
                let mut cells = vec![Glyph::blank(); 3];
                cells.extend(row);
                canvas.place(y + index, &cells);
            }
            y = detail_bottom;
        }
        line(
            canvas,
            &mut y,
            glyphs(&[span(
                &format!(
                    "Counts are exact retained incidents · LAST and recent times are {} · FALLBACKS model fallbacks · ESCALATED/REJECTED guardrail reviews",
                    self.controls.zone.word()
                ),
                SUBDUED,
            )]),
        );
        for row in scope {
            line(canvas, &mut y, row);
        }
        for ((row, left, size), key) in places.into_iter().skip(1).zip(['[', ']']) {
            self.hit(
                y + row,
                3 + left,
                3 + left + size,
                Click::Key(Key::Char(key)),
            );
        }
        for row in pager {
            if y < end {
                let mut cells = vec![Glyph::blank(); 3];
                cells.extend(row);
                canvas.place(y, &cells);
            }
            y += 1;
        }
    }

    fn incident_detail(&self, state: &Incidents, inner: usize) -> Vec<Vec<Glyph>> {
        let Some(row) = state.selected_row() else {
            return Vec::new();
        };
        let mut lines = vec![ruled(glyphs(&[span("DETAIL", LABEL)]), inner)];
        let mut push = |spans: &[Span]| lines.extend(wrap(&glyphs(spans), inner));
        push(&[bold(&incident_label(row, state.group), TEXT)]);
        push(&[span("GUIDANCE", LABEL)]);
        match &state.guidance {
            Load::Loading => push(&[span("Loading guidance...", SUBDUED)]),
            Load::Failed => push(&[span("Guidance could not be loaded · ctrl+r retry", ERROR)]),
            Load::Ready(guidance) => {
                match wire::field(guidance, "text") {
                    Some(text) => push(&[span(text, TEXT)]),
                    None => push(&[span("No guidance for this model", SUBDUED)]),
                }
                if let Some(cleared) = guidance["clearedAt"].as_f64() {
                    push(&[span(
                        &format!(
                            "Cleared {} {}",
                            self.stamp(cleared),
                            self.controls.zone.word()
                        ),
                        SUBDUED,
                    )]);
                }
                if guidance["enabled"] == false {
                    push(&[span(
                        "Guidance disabled · this Location's capabilities turn model guidance off",
                        WARNING,
                    )]);
                }
            }
        }
        if state.clearing {
            push(&[span("Clearing guidance...", WARNING)]);
        }
        if state.clear_failed {
            push(&[span(
                "Guidance could not be cleared · press ctrl+d twice to retry",
                ERROR,
            )]);
        }
        if self.controls.on {
            push(&[span("RETRY", LABEL)]);
            for (text, ink) in self.retry_lines(state, row) {
                push(&[span(text, ink)]);
            }
        }
        let items = match &state.recent {
            Load::Ready(items) => items.as_array().map(Vec::as_slice),
            _ => None,
        };
        let count = items
            .map(|items| format!(" · {}", items.len()))
            .unwrap_or_default();
        push(&[span(&format!("RECENT INCIDENTS{count}"), LABEL)]);
        lines.push(Vec::new());
        match &state.recent {
            Load::Loading => lines.extend(wrap(
                &glyphs(&[span("Loading recent incidents...", SUBDUED)]),
                inner,
            )),
            Load::Failed => lines.extend(wrap(
                &glyphs(&[span(
                    "Recent incidents could not be loaded · ctrl+r retry",
                    ERROR,
                )]),
                inner,
            )),
            Load::Ready(_) if items.is_some_and(<[Value]>::is_empty) => lines.extend(wrap(
                &glyphs(&[span("No recent incidents.", SUBDUED)]),
                inner,
            )),
            Load::Ready(_) => {}
        }
        for item in items.unwrap_or_default() {
            lines.extend(wrap(
                &glyphs(&[span(
                    &truncate(
                        &incident_line(item, self.stamp(number(&item["time"]))),
                        inner,
                    ),
                    TEXT,
                )]),
                inner,
            ));
        }
        lines
    }

    fn details_viewport(&self) -> usize {
        let height = self.size.get().1;
        height
            .saturating_sub(height / 4 + 6)
            .max(3)
            .min(crate::dialog::bounded_height(height, height).saturating_sub(4))
    }

    fn details_content(&self, row: &Value, group: &str) -> Vec<Vec<Glyph>> {
        let inner = crate::dialog::palette_geometry(self.size.get())
            .2
            .saturating_sub(6)
            .max(1);
        let mut content = vec![Vec::new()];
        for (text, color) in details_lines(row, group) {
            content.extend(wrap(&glyphs(&[span(&text, color)]), inner));
        }
        content
    }

    fn details_panel(
        &self,
        row: &Value,
        group: &str,
        scroll: usize,
        size: (usize, usize),
    ) -> Panel {
        let (x, _, panel, _) = crate::dialog::palette_geometry(size);
        let y = 0;
        let content = self.details_content(row, group);
        let viewport = self.details_viewport().min(content.len());
        let height = crate::dialog::bounded_height(size.1, viewport + 4);
        let mut canvas = Canvas::new(panel, height);
        for index in 0..height {
            canvas.fill(index, PANEL);
        }
        canvas.draw(3, 1, panel, &[bold("Usage details", TEXT)]);
        canvas.draw(panel.saturating_sub(7), 1, panel, &[span("esc", SUBDUED)]);
        for (index, row) in content.into_iter().skip(scroll).take(viewport).enumerate() {
            let mut cells = vec![Glyph::blank(); 3];
            cells.extend(row);
            canvas.place(2 + index, &cells);
        }
        canvas.draw(
            0,
            viewport + 2,
            panel,
            &[span(
                if self.controls.on && group == "task" {
                    "Page Up/Page Down scroll · j open · u owner · Escape close"
                } else if self.controls.on && matches!(group, "session" | "project" | "prompt") {
                    "Page Up/Page Down scroll · j open · Escape close"
                } else {
                    "Page Up/Page Down scroll · Escape close"
                },
                SUBDUED,
            )],
        );
        Panel {
            x,
            y,
            width: panel,
            lines: canvas.frame().lines,
            cursor: None,
        }
        .centered(size)
    }
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const LEVELS: [&str; 5] = ["·", "▂", "▄", "▆", "█"];

fn weekday(time: f64) -> usize {
    ((time / DAY).floor() as i64 + 4).rem_euclid(7) as usize
}

fn stats_start(now: f64) -> (f64, f64) {
    let today = (now / DAY).floor() * DAY;
    (today - (weekday(today) + 51 * 7) as f64 * DAY, today)
}

fn day_count(value: usize) -> String {
    format!(
        "{} {}",
        format_number(value as f64),
        if value == 1 { "day" } else { "days" }
    )
}

fn utc(time: f64) -> String {
    iso(time)[..16].replace('T', " ")
}

fn incident_key(row: &Value) -> String {
    format!(
        "{}\u{0}{}\u{0}{}",
        wire::field(row, "providerID").unwrap_or(""),
        wire::field(row, "modelID").unwrap_or(""),
        row["agent"].as_str().unwrap_or("")
    )
}

fn incident_label(row: &Value, group: &str) -> String {
    let agent = wire::field(row, "agent")
        .filter(|_| group == "agent")
        .map(|agent| format!(" · {agent}"))
        .unwrap_or_default();
    format!(
        "{}/{}{agent}",
        wire::field(row, "providerID").unwrap_or(""),
        wire::field(row, "modelID").unwrap_or("")
    )
}

fn incident_line(item: &Value, time: String) -> String {
    let kind = match wire::field(item, "kind") {
        Some("fallback") => "fallback",
        Some("guardrail-escalated") => "escalated",
        Some("guardrail-rejected") => "rejected",
        _ => "",
    };
    let mut parts = vec![
        time,
        kind.to_owned(),
        item["category"].as_str().unwrap_or("").to_owned(),
    ];
    let rules = item["ruleIDs"]
        .as_array()
        .map(|rules| {
            rules
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    if !rules.is_empty() {
        parts.push(rules);
    }
    let target = &item["target"];
    if target.is_object() {
        let profile = target["profile"]
            .as_str()
            .map(|profile| format!("{profile}#"))
            .unwrap_or_default();
        let variant = target["variant"]
            .as_str()
            .map(|variant| format!("#{variant}"))
            .unwrap_or_default();
        parts.push(format!(
            "→ {profile}{}/{}{variant}",
            target["providerID"].as_str().unwrap_or(""),
            target["id"].as_str().unwrap_or("")
        ));
    }
    parts.join(" · ")
}

fn joined(parts: &[String]) -> Option<String> {
    let known = parts
        .iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>();
    (!known.is_empty()).then(|| known.join(" · "))
}

fn labelled(label: &str, value: Option<String>) -> String {
    value
        .filter(|value| !value.is_empty())
        .map(|value| format!("{label} {value}"))
        .unwrap_or_default()
}

pub(crate) fn task_duration(row: &Value) -> String {
    let Some(milliseconds) = row["duration"]["milliseconds"].as_f64() else {
        return "not reported".to_owned();
    };
    let elapsed = crate::composer::duration(milliseconds as u64);
    let elapsed = if row["duration"]["running"] == true {
        format!("{elapsed} so far, running")
    } else {
        elapsed
    };
    if row["duration"]["resumed"] == true {
        format!("{elapsed}, resumed, includes idle time")
    } else {
        elapsed
    }
}

fn details_lines(row: &Value, group: &str) -> Vec<(String, Color)> {
    let tokens = &row["tokens"];
    let speed = &row["speed"];
    let latency = |key: &str| {
        speed[key]
            .as_f64()
            .map(|value| format!("{}ms", format_number(value)))
    };
    let mut lines = vec![
        (report_label(row, group), INFO),
        (
            format!(
                "Steps (model calls) {} · provider attempts {}",
                format_number(number(&row["logical"])),
                format_number(number(&row["physical"]))
            ),
            TEXT,
        ),
        (
            format!(
                "Helpers {} · continued {} · fallback {}",
                format_number(number(&row["helpers"])),
                format_number(number(&row["continued"])),
                format_number(number(&row["fallback"]))
            ),
            TEXT,
        ),
    ];
    let usage = coverage(row);
    let read = cache_read(row, format_number);
    let write = cache_write(row, format_number);
    let has_cache = !read.is_empty() || !write.is_empty();
    let bounded_cache = read.starts_with('≥') || write.starts_with('≥');
    if let Some(note) = token_note(row) {
        lines.push((note, SUBDUED));
    }
    if usage != Some(Coverage::Unreported) {
        let token = |value: &Value| token_subtotal(row, value, format_number);
        lines.extend([
            (
                format!(
                    "Input {} · Output (excluding reported reasoning) {}",
                    token(&tokens["input"]),
                    token(&tokens["output"])
                ),
                TEXT,
            ),
            (
                format!("Reported reasoning {}", token(&tokens["reasoning"])),
                TEXT,
            ),
        ]);
    }
    if has_cache || usage != Some(Coverage::Unreported) {
        lines.push((
            format!(
                "Cache read {} · write {}",
                or_missing(read),
                or_missing(write)
            ),
            if usage == Some(Coverage::Unreported) {
                SUBDUED
            } else {
                TEXT
            },
        ));
    }
    if group == "task" {
        lines.push((format!("Duration: {}", task_duration(row)), SUBDUED));
    }
    let cost = if group == "task" {
        "Cost (inclusive)"
    } else {
        "Cost"
    };
    let optional = [
        joined(&[
            labelled("Total tokens", Some(token_total(row, format_number))),
            labelled(cost, Some(cost_label(row))),
        ]),
        joined(&[labelled(
            "First output",
            joined(&[
                labelled("p50", latency("firstOutputP50Ms")),
                labelled("p95", latency("firstOutputP95Ms")),
            ]),
        )]),
        joined(&[
            labelled(
                "Total",
                joined(&[
                    labelled("p50", latency("totalP50Ms")),
                    labelled("p95", latency("totalP95Ms")),
                ]),
            ),
            labelled(
                "Aggregate",
                speed["outputTokensPerSecond"]
                    .as_f64()
                    .map(|value| format!("{} tok/s", to_fixed(value, 1))),
            ),
        ]),
        outcome_line(row),
    ];
    lines.extend(optional.into_iter().flatten().map(|line| (line, TEXT)));
    lines.extend(
        measured_speed_lines(speed)
            .into_iter()
            .map(|line| (line, SUBDUED)),
    );
    if let Some(prices) = PriceCoverage::read(row) {
        lines.push((prices.label(), TEXT));
    } else if let Some(priced) = row["costCoverage"]["pricedRequests"]
        .as_u64()
        .filter(|priced| *priced > 0)
    {
        lines.push((
            format!("All {} requests priced", wording::grouped(priced)),
            TEXT,
        ));
    }
    if let Some(variant) = wire::field(&row["model"], "variant") {
        lines.push((format!("Selected effort {variant}"), TEXT));
    }
    if let Some(state) = row["dimensions"].get("profileState") {
        lines.push((
            if state == "provider-default" {
                "Provider default at request time"
            } else {
                "Recorded profile"
            }
            .to_owned(),
            TEXT,
        ));
    }
    if bounded_cache {
        lines.push((
            "≥ marks a lower bound: some cache reads or writes were not reported.".to_owned(),
            SUBDUED,
        ));
    }
    lines
}

fn outcome_line(row: &Value) -> Option<String> {
    let outcomes = &row["outcomes"];
    if !outcomes.is_object() {
        return None;
    }
    let total = number(&outcomes["completed"])
        + number(&outcomes["failed"])
        + number(&outcomes["cancelled"]);
    let rate = error_rate(row);
    let tail = if !rate.is_empty() {
        format!(" · error rate {rate}")
    } else if total != number(&row["logical"]) {
        format!(
            " · outcomes recorded for {} of {} requests",
            format_number(total),
            format_number(number(&row["logical"]))
        )
    } else {
        String::new()
    };
    Some(format!(
        "Outcomes {} completed · {} failed · {} cancelled{tail}",
        format_number(number(&outcomes["completed"])),
        format_number(number(&outcomes["failed"])),
        format_number(number(&outcomes["cancelled"]))
    ))
}

fn measured_speed_lines(speed: &Value) -> Vec<String> {
    if !speed.is_object() {
        return Vec::new();
    }
    let rate = |label: &str, key: &str| {
        speed[key]
            .as_f64()
            .map(|value| format!("{label} {} tok/s", to_fixed(value, 1)))
    };
    let mut lines = Vec::new();
    let generation = [
        rate("median", "generationP50TokensPerSecond"),
        rate("p90", "generationP90TokensPerSecond"),
        rate("p95", "generationP95TokensPerSecond"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    if !generation.is_empty() {
        lines.push(format!("Measured generation {}", generation.join(" · ")));
    }
    lines.push(format!(
        "{} measured requests · {} provider-timed · {} observed",
        js_number(number(&speed["generationSamples"])),
        js_number(number(&speed["providerTimedSamples"])),
        js_number(number(&speed["observedSamples"]))
    ));
    let mut throughput = [
        rate("Aggregate throughput", "outputTokensPerSecond"),
        rate("mean per request", "meanTokensPerSecond"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    throughput.push(format!(
        "{} first-output latency samples",
        js_number(number(&speed["samples"]))
    ));
    lines.push(throughput.join(" · "));
    lines
}

/// Bold keys with muted labels, three columns apart.
fn hints(items: &[(&str, &str)]) -> Vec<Glyph> {
    let mut spans = Vec::new();
    for (index, (key, label)) in items.iter().enumerate() {
        if index > 0 {
            spans.push(span("   ", SUBDUED));
        }
        spans.push(bold(key, TEXT));
        spans.push(span(&format!(" {label}"), SUBDUED));
    }
    glyphs(&spans)
}

/// A section heading: its caption, then a hairline to the measure when it fits on the row.
fn ruled(mut cells: Vec<Glyph>, measure: usize) -> Vec<Glyph> {
    let used = cells.iter().map(|cell| cell.text.width()).sum::<usize>();
    if used + 4 <= measure {
        cells.push(Glyph::blank());
        cells.extend(glyphs(&[span(&"─".repeat(measure - used - 1), BORDER)]));
    }
    cells
}

/// The cobalt lead-in that separates a filter row from the rows below it.
fn lead_rule(measure: usize) -> Vec<Glyph> {
    glyphs(&[
        span(&"━".repeat(measure.min(3)), INFO),
        span(&"─".repeat(measure.saturating_sub(3)), BORDER),
    ])
}

/// A meter: `━` filled to the share in its ink over a `─` hairline. A positive share keeps one
/// cell; zero, an unreported measure or an empty page fills none.
fn meter(share: f64, width: usize, ink: Color) -> Vec<Glyph> {
    let filled = if share.is_finite() && share > 0.0 {
        ((share.min(1.0) * width as f64).round() as usize).clamp(1, width)
    } else {
        0
    };
    glyphs(&[
        span(&"━".repeat(filled), ink),
        span(&"─".repeat(width - filled), BORDER),
    ])
}

struct Figure {
    caption: &'static str,
    value: String,
    ink: Color,
    note: String,
}

/// A metric strip: each figure's caption over its bold value and a muted qualifier, in equal
/// columns, two to a row under 96 columns.
fn figures(items: &[Figure], measure: usize) -> Vec<Vec<Glyph>> {
    let per = if measure >= 96 { items.len() } else { 2 }.max(1);
    let column = measure / per;
    let room = column.saturating_sub(2).max(1);
    let mut rows = Vec::new();
    for (group, chunk) in items.chunks(per).enumerate() {
        if group > 0 {
            rows.push(Vec::new());
        }
        let mut lines = vec![vec![Glyph::blank(); measure]; 3];
        for (index, item) in chunk.iter().enumerate() {
            let parts = [
                glyphs(&[span(&truncate(item.caption, room), LABEL)]),
                glyphs(&[bold(&truncate(&item.value, room), item.ink)]),
                glyphs(&[span(&truncate(&item.note, room), SUBDUED)]),
            ];
            for (line, cells) in lines.iter_mut().zip(parts) {
                for (offset, cell) in cells.into_iter().enumerate() {
                    if let Some(slot) = line.get_mut(index * column + offset) {
                        *slot = cell;
                    }
                }
            }
        }
        rows.extend(lines);
    }
    rows
}

fn overview_figures(summary: &Value) -> [Figure; 4] {
    let tokens = &summary["tokens"];
    let shown = |value: String, missing: &str| {
        if value.is_empty() {
            (missing.to_owned(), SUBDUED)
        } else {
            (value, TEXT)
        }
    };
    let (spend, spend_ink) = match shown(cost_label(summary), wording::NO_RECORDED_COST) {
        (value, _) if incomplete_cost(summary) => (value, WARNING),
        other => other,
    };
    let unavailable =
        if coverage(summary) == Some(Coverage::Unreported) && cache_only_note(summary).is_some() {
            "Cache only"
        } else {
            "No token counts"
        };
    let (total, total_ink) = shown(token_total(summary, compact_number), unavailable);
    let (read, read_ink) = shown(cache_read(summary, compact_number), "not reported");
    [
        Figure {
            caption: "SPEND",
            value: spend,
            ink: spend_ink,
            note: "estimate · not a bill".into(),
        },
        Figure {
            caption: "TOKENS",
            value: total,
            ink: total_ink,
            note: token_note(summary).unwrap_or_else(|| {
                format!(
                    "{} in · {} out",
                    compact_number(number(&tokens["input"])),
                    compact_number(number(&tokens["output"]))
                )
            }),
        },
        Figure {
            caption: "STEPS",
            value: format_number(number(&summary["logical"])),
            ink: TEXT,
            note: "model calls".into(),
        },
        Figure {
            caption: "CACHE READ",
            value: read,
            ink: read_ink,
            note: match cache_write(summary, compact_number) {
                write if write.is_empty() => "writes not reported".into(),
                write => format!("{write} written"),
            },
        },
    ]
}

/// An empty or loading region: one blank row, a bold title and the region's own message.
fn empty(title: &str, message: &str, ink: Color) -> [Vec<Glyph>; 3] {
    [
        Vec::new(),
        glyphs(&[bold(title, ink)]),
        glyphs(&[span(message, SUBDUED)]),
    ]
}

/// The Overview model table: the name, six figures and, when there is room, a meter of the
/// sorted measure at the end of each row.
struct OverviewColumns {
    name: usize,
    meter: usize,
}

impl OverviewColumns {
    const FIGURES: [(Sort, &'static str, usize); 6] = [
        (Sort::Steps, "STEPS", 7),
        (Sort::Input, "INPUT", 10),
        (Sort::Output, "OUTPUT", 9),
        (Sort::Reasoning, "REASONING", 10),
        (Sort::CacheRead, "CACHE R/W", 15),
        (Sort::Cost, "COST", 10),
    ];

    fn new(measure: usize) -> Option<Self> {
        let free = measure.checked_sub(61 + 6).filter(|free| *free >= 20)?;
        let meter = if free >= 24 + 10 {
            (free - 24 - 2).min(16)
        } else {
            0
        };
        Some(Self {
            name: free - if meter > 0 { meter + 2 } else { 0 },
            meter,
        })
    }

    /// Each column's sort key, caption and width, the gap before it included.
    fn cells(&self) -> Vec<(Option<Sort>, &'static str, usize)> {
        let mut cells = vec![(Some(Sort::Key), "MODEL", self.name)];
        cells.extend(
            Self::FIGURES
                .iter()
                .map(|(sort, label, width)| (Some(*sort), *label, width + 1)),
        );
        if self.meter > 0 {
            cells.push((None, "", self.meter + 2));
        }
        cells
    }
}

const TIMING: [&str; 7] = [
    "FIRST P50",
    "FIRST P95",
    "TOTAL P50",
    "TOTAL P95",
    "MEAN TOK/S",
    "AGG TOK/S",
    "ERR RATE",
];

#[derive(Clone, Copy, PartialEq)]
enum Column {
    Name,
    Steps,
    Input,
    Output,
    Reasoning,
    CacheRead,
    CacheWrite,
    Tokens,
    Cost,
    Timing(usize),
    Meter,
}

impl Column {
    fn sort(self) -> Option<Sort> {
        Some(match self {
            Self::Name => Sort::Key,
            Self::Steps => Sort::Steps,
            Self::Input => Sort::Input,
            Self::Output => Sort::Output,
            Self::Reasoning => Sort::Reasoning,
            Self::CacheRead => Sort::CacheRead,
            Self::CacheWrite => Sort::CacheWrite,
            Self::Tokens => Sort::Tokens,
            Self::Cost => Sort::Cost,
            Self::Timing(_) | Self::Meter => return None,
        })
    }

    fn caption(self, date: bool, compact: bool) -> &'static str {
        match self {
            Self::Name if date => "DATE",
            Self::Name => "NAME",
            Self::Steps => "STEPS",
            Self::Input => "INPUT",
            Self::Output => "OUTPUT",
            Self::Reasoning => "REASON",
            Self::CacheRead => "CACHE READ",
            Self::CacheWrite => "CACHE WRITE",
            Self::Tokens if compact => "TOKENS",
            Self::Tokens => "TOTAL",
            Self::Cost => "COST",
            Self::Timing(index) => TIMING[index],
            Self::Meter => "",
        }
    }

    /// The cell text and ink of a figure column; a missing value stays empty and an unreported
    /// total says so.
    fn value(self, row: &Value) -> (String, Color) {
        let tokens = &row["tokens"];
        let token = |value: &Value| token_subtotal(row, value, compact_number);
        let speed = &row["speed"];
        let latency = |key: &str| {
            speed[key]
                .as_f64()
                .map(|value| format!("{}ms", format_number(value)))
                .unwrap_or_default()
        };
        let rate = |key: &str| {
            speed[key]
                .as_f64()
                .map(|value| to_fixed(value, 1))
                .unwrap_or_default()
        };
        match self {
            Self::Name | Self::Meter => (String::new(), TEXT),
            Self::Steps => (compact_number(number(&row["logical"])), SUBDUED),
            Self::Input => (token(&tokens["input"]), SUBDUED),
            Self::Output => (token(&tokens["output"]), SUBDUED),
            Self::Reasoning => (token(&tokens["reasoning"]), SUBDUED),
            Self::CacheRead => (cache_read(row, compact_number), SUBDUED),
            Self::CacheWrite => (cache_write(row, compact_number), SUBDUED),
            Self::Tokens if coverage(row) == Some(Coverage::Unreported) => (
                if cache_only_note(row).is_some() {
                    "Cache only".into()
                } else {
                    "No counts".into()
                },
                SUBDUED,
            ),
            Self::Tokens => (token_total(row, compact_number), TEXT),
            Self::Cost => match table_cost(row) {
                cost if incomplete_cost(row) => (cost, WARNING),
                cost => (cost, TEXT),
            },
            Self::Timing(index) => (
                match index {
                    0 => latency("firstOutputP50Ms"),
                    1 => latency("firstOutputP95Ms"),
                    2 => latency("totalP50Ms"),
                    3 => latency("totalP95Ms"),
                    4 => rate("meanTokensPerSecond"),
                    5 => rate("outputTokensPerSecond"),
                    _ => error_rate(row),
                },
                SUBDUED,
            ),
        }
    }
}

/// A report table's columns and their widths (the gap before each column excluded): every token
/// column from 144 content columns, with timing from 288; one compact line from 72; none below.
struct Table {
    columns: Vec<(Column, usize)>,
    compact: bool,
}

impl Table {
    fn fit_cost(&mut self, width: usize) {
        let Some(index) = self
            .columns
            .iter()
            .position(|(column, _)| *column == Column::Cost)
        else {
            return;
        };
        let extra = width
            .saturating_sub(self.columns[index].1)
            .min(self.columns[0].1.saturating_sub(8));
        self.columns[0].1 -= extra;
        self.columns[index].1 += extra;
    }

    fn new(inner: usize) -> Option<Self> {
        let (mut columns, compact) = if inner >= 144 {
            let mut columns = vec![
                (Column::Steps, 7),
                (Column::Input, 8),
                (Column::Output, 8),
                (Column::Reasoning, 8),
                (Column::CacheRead, 11),
                (Column::CacheWrite, 11),
                (Column::Tokens, 9),
                (Column::Cost, 14),
            ];
            if inner >= 60 + 84 + 7 * 12 {
                columns.extend((0..TIMING.len()).map(|index| (Column::Timing(index), 11)));
            }
            (columns, false)
        } else if inner >= 72 {
            (
                vec![(Column::Steps, 7), (Column::Tokens, 10), (Column::Cost, 12)],
                true,
            )
        } else {
            return None;
        };
        let fixed = columns.iter().map(|(_, size)| size + 1).sum::<usize>();
        let free = inner.saturating_sub(fixed);
        let meter = (free / 4).clamp(8, 18);
        let name = if free >= meter + 1 + 24 {
            columns.insert(0, (Column::Meter, meter));
            free - meter - 1
        } else {
            free.max(22)
        };
        columns.insert(0, (Column::Name, name));
        Some(Self { columns, compact })
    }
}

/// The measure a row's meter shows, or None when the row did not report it.
fn measured(row: &Value, sort: Sort) -> Option<f64> {
    let tokens = &row["tokens"];
    let reported = coverage(row) != Some(Coverage::Unreported);
    match sort {
        Sort::Key => None,
        Sort::Steps => row["logical"].as_f64(),
        Sort::Tokens => (!token_total(row, compact_number).is_empty()).then(|| known_tokens(row)),
        Sort::Cost => row["cost"].as_f64(),
        Sort::Input => reported.then(|| number(&tokens["input"])),
        Sort::Output => reported.then(|| number(&tokens["output"])),
        Sort::Reasoning => reported.then(|| number(&tokens["reasoning"])),
        Sort::CacheRead => {
            (!cache_read(row, compact_number).is_empty()).then(|| number(&tokens["cache"]["read"]))
        }
        Sort::CacheWrite => (!cache_write(row, compact_number).is_empty())
            .then(|| number(&tokens["cache"]["write"])),
    }
}

/// Key groups on as few rows as fit: the left items three columns apart from the left edge, the
/// right items after them, aligned to the right edge on the last row. Returns the rows and each
/// item's row, column and width, left items first.
/// Arranged rows and each item's row, column and width.
type Arranged = (Vec<Vec<Glyph>>, Vec<(usize, usize, usize)>);

/// A filter's row, columns and key on the report head.
type FilterHit = (usize, usize, usize, char);

/// A pager key: live as a key hint, or dimmed when there is no page that way.
fn pager(key: &str, label: &str, open: bool) -> Vec<Glyph> {
    if open {
        hints(&[(key, label)])
    } else {
        glyphs(&[span(&format!("{key} {label}"), SEPARATOR)])
    }
}

fn arrange(left: &[Vec<Glyph>], right: &[Vec<Glyph>], available: usize) -> Arranged {
    let mut rows: Vec<Vec<Glyph>> = vec![Vec::new()];
    let mut places = Vec::new();
    for item in left {
        let line = rows.last().map_or(0, Vec::len);
        if line > 0 && line + 3 + item.len() > available {
            rows.push(Vec::new());
        }
        let row = rows.len() - 1;
        let line = &mut rows[row];
        if !line.is_empty() {
            line.extend(vec![Glyph::blank(); 3]);
        }
        places.push((row, line.len(), item.len()));
        line.extend(item.iter().cloned());
    }
    let size = right.iter().map(Vec::len).sum::<usize>() + 3 * right.len().saturating_sub(1);
    if size > 0 {
        let used = rows.last().map_or(0, Vec::len);
        if used > 0 && used + 3 + size > available {
            rows.push(Vec::new());
        }
        let row = rows.len() - 1;
        let line = &mut rows[row];
        let start = available
            .saturating_sub(size)
            .max(line.len() + usize::from(!line.is_empty()) * 3);
        line.resize(start, Glyph::blank());
        for (index, item) in right.iter().enumerate() {
            if index > 0 {
                line.extend(vec![Glyph::blank(); 3]);
            }
            places.push((row, line.len(), item.len()));
            line.extend(item.iter().cloned());
        }
    }
    (rows, places)
}

#[derive(Clone, Debug, PartialEq)]
struct Glyph {
    text: String,
    fg: Color,
    bold: bool,
    bg: Option<Color>,
}

impl Glyph {
    fn new(text: &str, fg: Color, bold: bool) -> Self {
        Self {
            text: text.to_owned(),
            fg,
            bold,
            bg: None,
        }
    }

    fn blank() -> Self {
        Self::new(" ", TEXT, false)
    }
}

type Span = (String, Color, bool);

fn span(text: &str, fg: Color) -> Span {
    (text.to_owned(), fg, false)
}

fn bold(text: &str, fg: Color) -> Span {
    (text.to_owned(), fg, true)
}

fn styled(text: &str, fg: Color, strong: bool) -> Span {
    (text.to_owned(), fg, strong)
}

fn glyphs(spans: &[Span]) -> Vec<Glyph> {
    spans
        .iter()
        .flat_map(|(text, fg, strong)| {
            text.graphemes(true)
                .map(move |grapheme| Glyph::new(grapheme, *fg, *strong))
        })
        .collect()
}

fn breakable(text: &str) -> bool {
    matches!(text, "," | "/" | "-" | "." | ":" | ";" | "(" | ")")
}

fn wrap(cells: &[Glyph], width: usize) -> Vec<Vec<Glyph>> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current: Vec<Glyph> = Vec::new();
    let mut used = 0;
    let mut opportunity: Option<usize> = None;
    let mut skipping = false;
    for glyph in cells {
        let size = glyph.text.width();
        let space = glyph.text.trim().is_empty();
        if skipping && space {
            continue;
        }
        skipping = false;
        if used + size <= width {
            used += size;
            current.push(glyph.clone());
            if space || breakable(&glyph.text) {
                opportunity = Some(current.len());
            }
            continue;
        }
        if space {
            lines.push(std::mem::take(&mut current));
            used = 0;
            opportunity = None;
            skipping = true;
            continue;
        }
        match opportunity.filter(|at| *at < current.len()) {
            Some(at) => {
                let rest = current.split_off(at);
                lines.push(std::mem::replace(&mut current, rest));
            }
            None => lines.push(std::mem::take(&mut current)),
        }
        current.push(glyph.clone());
        used = current.iter().map(|glyph| glyph.text.width()).sum();
        opportunity = None;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

enum Block {
    Blank,
    Text(Vec<Glyph>),
    Indented(usize, Vec<Glyph>),
    Tagged(Tag, Vec<Glyph>),
}

impl Block {
    fn text(spans: &[Span]) -> Self {
        Self::Text(glyphs(spans))
    }

    fn layout(
        self,
        measure: usize,
        draw: usize,
        rows: &mut Vec<Vec<Glyph>>,
        tags: &mut Vec<(usize, Tag)>,
    ) {
        let (indent, cells) = match self {
            Self::Blank => return rows.push(Vec::new()),
            Self::Text(cells) => (0, cells),
            Self::Indented(indent, cells) => (indent, cells),
            Self::Tagged(tag, cells) => {
                tags.push((rows.len(), tag));
                (0, cells)
            }
        };
        let height = wrap(&cells, measure.saturating_sub(indent)).len();
        let mut drawn = wrap(&cells, draw.saturating_sub(indent));
        drawn.resize(height, Vec::new());
        for line in drawn.into_iter().take(height) {
            let mut row = vec![Glyph::blank(); indent];
            row.extend(line);
            rows.push(row);
        }
    }
}

struct Canvas {
    width: usize,
    rows: Vec<Vec<(Glyph, Color)>>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            rows: vec![vec![(Glyph::blank(), BACKGROUND); width]; height],
        }
    }

    fn fill(&mut self, y: usize, bg: Color) {
        let width = self.width;
        self.fill_span(0, width, y, bg);
    }

    fn fill_span(&mut self, from: usize, to: usize, y: usize, bg: Color) {
        if let Some(row) = self.rows.get_mut(y) {
            for cell in row.iter_mut().take(to).skip(from) {
                cell.1 = bg;
            }
        }
    }

    fn put(&mut self, x: usize, y: usize, glyph: Glyph) {
        if let Some(cell) = self.rows.get_mut(y).and_then(|row| row.get_mut(x)) {
            cell.0 = glyph;
        }
    }

    fn place(&mut self, y: usize, cells: &[Glyph]) {
        self.place_from(0, y, cells);
    }

    fn place_from(&mut self, start: usize, y: usize, cells: &[Glyph]) {
        let mut x = start;
        for glyph in cells {
            let size = glyph.text.width();
            if x + size > self.width {
                break;
            }
            self.put(x, y, glyph.clone());
            for offset in 1..size {
                self.put(x + offset, y, Glyph::new("", glyph.fg, glyph.bold));
            }
            x += size.max(1);
        }
    }

    fn draw(&mut self, x: usize, y: usize, limit: usize, spans: &[Span]) {
        let mut at = x;
        for glyph in glyphs(spans) {
            let size = glyph.text.width();
            if at + size > limit.min(self.width) {
                break;
            }
            for offset in 1..size {
                self.put(at + offset, y, Glyph::new("", glyph.fg, glyph.bold));
            }
            self.put(at, y, glyph);
            at += size.max(1);
        }
    }

    fn frame(self) -> Frame {
        let width = self.width;
        let lines = self
            .rows
            .into_iter()
            .map(|row| {
                let text = row
                    .iter()
                    .map(|(glyph, _)| glyph.text.as_str())
                    .collect::<String>();
                let spans = row
                    .into_iter()
                    .filter(|(glyph, _)| !glyph.text.is_empty())
                    .map(|(glyph, bg)| {
                        let mut style = ContentStyle {
                            foreground_color: Some(glyph.fg),
                            background_color: Some(glyph.bg.unwrap_or(bg)),
                            ..ContentStyle::default()
                        };
                        if glyph.bold {
                            style.attributes.set(Attribute::Bold);
                        }
                        (style, glyph.text)
                    })
                    .collect();
                let mut line = Line::new(text, Ink::Normal);
                line.spans = spans;
                line
            })
            .collect();
        Frame {
            width,
            lines,
            cursor: None,
        }
    }
}

struct OverviewItem {
    model: String,
    steps: String,
    input: String,
    output: String,
    reasoning: String,
    cache_read: String,
    cache_write: String,
    spent: String,
    values: [f64; 8],
}

impl OverviewItem {
    fn build(model: String, steps: f64, source: &Value, cost: &Value) -> Self {
        let tokens = &source["tokens"];
        let input = number(&tokens["input"]);
        let output = number(&tokens["output"]);
        let reasoning = number(&tokens["reasoning"]);
        let read = number(&tokens["cache"]["read"]);
        let write = number(&tokens["cache"]["write"]);
        Self {
            model,
            steps: format_number(steps),
            input: or_dash(token_subtotal(source, &tokens["input"], format_number)),
            output: or_dash(token_subtotal(source, &tokens["output"], format_number)),
            reasoning: or_dash(token_subtotal(source, &tokens["reasoning"], format_number)),
            cache_read: or_dash(cache_read(source, format_number)),
            cache_write: or_dash(cache_write(source, format_number)),
            spent: cost
                .as_f64()
                .map(|cost| format!("${}", to_fixed(cost, 2)))
                .unwrap_or_default(),
            values: [
                steps,
                input,
                output,
                reasoning,
                read,
                write,
                input + output + reasoning + read + write,
                cost.as_f64().unwrap_or(0.0),
            ],
        }
    }

    fn summary(summary: &Value) -> Self {
        Self::build(
            "Total".into(),
            number(&summary["logical"]),
            summary,
            &summary["cost"],
        )
    }

    fn model(spend: &Value) -> Self {
        Self::build(
            model_identity(&spend["model"]),
            number(&spend["requests"]),
            spend,
            &spend["cost"],
        )
    }

    fn value(&self, sort: Sort) -> f64 {
        match sort {
            Sort::Key => 0.0,
            Sort::Steps => self.values[0],
            Sort::Input => self.values[1],
            Sort::Output => self.values[2],
            Sort::Reasoning => self.values[3],
            Sort::CacheRead => self.values[4],
            Sort::CacheWrite => self.values[5],
            Sort::Tokens => self.values[6],
            Sort::Cost => self.values[7],
        }
    }
}

fn visible_snapshots(snapshots: &[Value]) -> Vec<&Value> {
    let mut kept: Vec<&Value> = Vec::new();
    for snapshot in snapshots.iter().filter(|snapshot| {
        snapshot["status"] != "unsupported"
            || snapshot["source"] == "response_stream"
                && snapshot["stability"] == "observed"
                && wire::field(snapshot, "message")
                    .is_some_and(|message| !message.trim().is_empty())
    }) {
        let same = kept.iter().position(|current| {
            current["providerID"] == snapshot["providerID"]
                && current["profile"] == snapshot["profile"]
        });
        match same {
            Some(index) if number(&snapshot["updatedAt"]) >= number(&kept[index]["updatedAt"]) => {
                kept[index] = snapshot
            }
            Some(_) => {}
            None => kept.push(snapshot),
        }
    }
    let text = |value: &Value, key: &str| wire::field(value, key).unwrap_or("").to_owned();
    kept.sort_by(|left, right| {
        (left["source"] == "local_session")
            .cmp(&(right["source"] == "local_session"))
            .then_with(|| locale_compare(&text(left, "label"), &text(right, "label")))
            .then_with(|| locale_compare(&text(left, "providerID"), &text(right, "providerID")))
            .then_with(|| locale_compare(&text(left, "profile"), &text(right, "profile")))
    });
    kept
}

fn locale_compare(left: &str, right: &str) -> std::cmp::Ordering {
    left.to_lowercase()
        .cmp(&right.to_lowercase())
        .then_with(|| right.cmp(left))
}

fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

fn group_digits(digits: &str) -> String {
    let mut result = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(ch);
    }
    result
}

fn to_fixed(value: f64, digits: usize) -> String {
    let negative = value < 0.0;
    let exact = format!("{:.*}", digits + 30, value.abs());
    let (whole, fraction) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut kept = format!("{whole}{}", &fraction[..digits]);
    if fraction
        .as_bytes()
        .get(digits)
        .is_some_and(|digit| *digit >= b'5')
    {
        let mut bytes = kept.into_bytes();
        let mut index = bytes.len();
        loop {
            if index == 0 {
                bytes.insert(0, b'1');
                break;
            }
            index -= 1;
            if bytes[index] == b'9' {
                bytes[index] = b'0';
            } else {
                bytes[index] += 1;
                break;
            }
        }
        kept = String::from_utf8(bytes).unwrap_or_default();
    }
    let split = kept.len() - digits;
    let sign = if negative && kept.bytes().any(|b| b != b'0') {
        "-"
    } else {
        ""
    };
    if digits == 0 {
        format!("{sign}{kept}")
    } else {
        format!("{sign}{}.{}", &kept[..split], &kept[split..])
    }
}

fn format_fraction(value: f64, digits: usize) -> String {
    let fixed = to_fixed(value, digits);
    let (whole, fraction) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let fraction = fraction.trim_end_matches('0');
    let (sign, whole) = whole
        .strip_prefix('-')
        .map_or(("", whole), |whole| ("-", whole));
    if fraction.is_empty() {
        format!("{sign}{}", group_digits(whole))
    } else {
        format!("{sign}{}.{fraction}", group_digits(whole))
    }
}

fn format_number(value: f64) -> String {
    format_fraction(value, 3)
}

fn js_number(value: f64) -> String {
    format!("{value}")
}

fn compact_number(value: f64) -> String {
    if value < 100_000.0 {
        format_number(value)
    } else if value >= 999_950_000.0 {
        format!("{}B", to_fixed(value / 1_000_000_000.0, 1))
    } else if value >= 999_950.0 {
        format!("{}M", to_fixed(value / 1_000_000.0, 1))
    } else {
        format!("{}K", to_fixed(value / 1_000.0, 1))
    }
}

fn money(value: f64) -> String {
    let digits = if value > 0.0 && value < 0.01 { 4 } else { 2 };
    let fixed = to_fixed(value.abs(), digits);
    let (whole, fraction) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let fraction = if digits == 4 {
        let trimmed = fraction.trim_end_matches('0');
        format!("{trimmed:0<2}")
    } else {
        fraction.to_owned()
    };
    let sign = if value < 0.0 { "-" } else { "" };
    format!("{sign}${}.{fraction}", group_digits(whole))
}

fn known_tokens(value: &Value) -> f64 {
    let tokens = &value["tokens"];
    number(&tokens["input"])
        + number(&tokens["output"])
        + number(&tokens["reasoning"])
        + number(&tokens["cache"]["read"])
        + number(&tokens["cache"]["write"])
}

fn cache_only_note(value: &Value) -> Option<String> {
    let read = cache_read(value, compact_number);
    let write = cache_write(value, compact_number);
    joined(&[labelled("read", Some(read)), labelled("write", Some(write))])
        .map(|counts| format!("Cache {counts}"))
}

fn token_note(value: &Value) -> Option<String> {
    let usage = coverage(value)?;
    if usage == Coverage::Unreported && cache_only_note(value).is_some() {
        return Some("Only cache counts were reported".to_owned());
    }
    usage.note()
}

fn input_lower_bound(value: &Value) -> bool {
    value["cacheReadReported"] != true || value["cacheWriteReported"] == false
}

fn token_lower_bound(value: &Value, total: f64) -> bool {
    matches!(coverage(value), Some(Coverage::Partial { .. }))
        || input_lower_bound(value) && total > 0.0
}

fn token_total(value: &Value, format: fn(f64) -> String) -> String {
    let total = known_tokens(value);
    match coverage(value) {
        Some(Coverage::Unreported) => String::new(),
        _ if token_lower_bound(value, total) => format!("≥{}", format(total)),
        Some(Coverage::Complete) if total == 0.0 => format(total),
        _ if value["cacheReadReported"] == true => format(total),
        _ => String::new(),
    }
}

fn token_subtotal(report: &Value, value: &Value, format: fn(f64) -> String) -> String {
    match coverage(report) {
        Some(Coverage::Unreported) => String::new(),
        Some(Coverage::Partial { .. }) => format!("≥{}", format(number(value))),
        _ => format(number(value)),
    }
}

fn cache_count(value: &Value, reported: &Value, format: fn(f64) -> String) -> String {
    match value.as_f64() {
        Some(count) if count >= 0.0 && reported == true => format(count),
        Some(count) if count > 0.0 => format!("≥{}", format(count)),
        _ => String::new(),
    }
}

fn cache_read(value: &Value, format: fn(f64) -> String) -> String {
    cache_count(
        &value["tokens"]["cache"]["read"],
        &value["cacheReadReported"],
        format,
    )
}

fn cache_write(value: &Value, format: fn(f64) -> String) -> String {
    cache_count(
        &value["tokens"]["cache"]["write"],
        &value["cacheWriteReported"],
        format,
    )
}

fn or_missing(count: String) -> String {
    if count.is_empty() {
        "not reported".into()
    } else {
        count
    }
}

fn or_dash(count: String) -> String {
    if count.is_empty() {
        "—".into()
    } else {
        count
    }
}

pub(crate) fn incomplete_cost(summary: &Value) -> bool {
    if let Some(missing) = summary["costCoverage"]["unpricedRequests"].as_u64() {
        return missing > 0;
    }
    summary["models"]
        .as_array()
        .is_some_and(|models| models.iter().any(|entry| !entry["cost"].is_number()))
        || (number(&summary["logical"]) > 0.0
            && !summary["cost"].is_number()
            && summary["scope"].is_string())
}

fn recorded_subtotal(cost: Option<f64>, money: fn(f64) -> String) -> String {
    match cost {
        Some(cost) if cost > 0.0 => wording::recorded(&money(cost)),
        _ => wording::NOT_PRICED.into(),
    }
}

pub(crate) fn session_cost(summary: &Value) -> Option<String> {
    let cost = summary["cost"].as_f64();
    if incomplete_cost(summary) {
        return Some(recorded_subtotal(cost, crate::rail::money));
    }
    cost.map(crate::rail::money)
}

fn table_cost(value: &Value) -> String {
    if incomplete_cost(value) {
        return cost_label(value);
    }
    match value["cost"].as_f64() {
        None => String::new(),
        Some(cost) if cost >= 100_000.0 => format!("${}", compact_number(cost)),
        Some(cost) => format!("${}", to_fixed(cost, 2)),
    }
}

fn cost_label(value: &Value) -> String {
    let cost = value["cost"].as_f64();
    if incomplete_cost(value) {
        return recorded_subtotal(cost, money);
    }
    if !value["costCoverage"].is_object() {
        return cost
            .map(|cost| format!("${}", to_fixed(cost, 2)))
            .unwrap_or_default();
    }
    cost.map(money).unwrap_or_default()
}

fn error_rate(row: &Value) -> String {
    let outcomes = &row["outcomes"];
    let total = number(&outcomes["completed"])
        + number(&outcomes["failed"])
        + number(&outcomes["cancelled"]);
    if !outcomes.is_object() || total == 0.0 || total != number(&row["logical"]) {
        return String::new();
    }
    format!(
        "{}%",
        to_fixed(number(&outcomes["failed"]) / total * 100.0, 1)
    )
}

fn report_label(row: &Value, group: &str) -> String {
    let label = wire::field(row, "label").unwrap_or("");
    let key = wire::field(row, "key").unwrap_or("");
    if group == "task" {
        return format!("{label} (inclusive)");
    }
    if group == "session" && (label.trim().is_empty() || label == key) {
        return format!("Session {key}");
    }
    if row["model"].is_object() {
        return model_identity(&row["model"]);
    }
    if group == "project"
        && label.starts_with('/')
        && let Some(name) = label
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
    {
        return format!("{name} · {label}");
    }
    label.to_owned()
}

fn model_identity(model: &Value) -> String {
    let mut text = crate::chrome::model_id_label(
        wire::field(model, "providerID").unwrap_or(""),
        wire::field(model, "id").unwrap_or(""),
    );
    if let Some(variant) = wire::field(model, "variant") {
        text.push_str(&format!(" · selected effort {variant}"));
    }
    if let Some(profile) = model["profile"].as_str() {
        text.push_str(&format!(" · profile {profile}"));
    }
    text
}

fn tokens_per_second(rate: f64) -> String {
    let value = if rate >= 1.0 {
        format_number(rate.round())
    } else {
        precision(rate, 2)
    };
    format!("≈ {value} tok/s")
}

fn precision(value: f64, digits: usize) -> String {
    if value == 0.0 {
        return format!("0.{}", "0".repeat(digits - 1));
    }
    let exponent = value.abs().log10().floor() as i32;
    let decimals = (digits as i32 - 1 - exponent).max(0) as usize;
    to_fixed(value, decimals)
}

fn speed_trend(values: &[f64]) -> String {
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let peak = values.iter().copied().fold(0.0, f64::max);
    values
        .iter()
        .map(|value| {
            if peak <= 0.0 {
                LEVELS[0]
            } else {
                LEVELS[((value / peak * 7.0).floor() as usize).min(7)]
            }
        })
        .collect()
}

fn truncate(text: &str, width: usize) -> String {
    let parts = text.graphemes(true).collect::<Vec<_>>();
    if parts.len() <= width {
        return text.to_owned();
    }
    format!("{}…", parts[..width.saturating_sub(1)].concat())
}

fn pad_end(text: &str, width: usize) -> String {
    format!(
        "{text}{}",
        " ".repeat(width.saturating_sub(cell_width(text)))
    )
}

fn pad_start(text: &str, width: usize) -> String {
    format!(
        "{}{text}",
        " ".repeat(width.saturating_sub(cell_width(text)))
    )
}

fn humanize(value: &str) -> String {
    value
        .replace('_', " ")
        .split(' ')
        .map(|word| if word == "api" { "API" } else { word })
        .collect::<Vec<_>>()
        .join(" ")
}

fn freshness(snapshot: &Value, now: f64) -> String {
    let status = wire::field(snapshot, "status").unwrap_or("");
    if status == "stale" {
        return "stale".into();
    }
    if status != "available" {
        return status.into();
    }
    if matches!(
        wire::field(snapshot, "source"),
        Some("response_headers" | "response_stream")
    ) {
        return "live".into();
    }
    let age = (now - number(&snapshot["updatedAt"])).max(0.0);
    if age < 60_000.0 {
        "updated now".into()
    } else {
        format!("updated {}m", (age / 60_000.0).floor())
    }
}

fn relative_deadline(at: Option<f64>, now: f64) -> Option<String> {
    let at = at.filter(|at| at.is_finite())?;
    let remaining = at - now;
    if remaining <= 0.0 {
        return Some("reset due".into());
    }
    if remaining <= 6.0 * 60.0 * 60.0 * 1_000.0 {
        let minutes = (remaining / 60_000.0).ceil() as u64;
        let (hours, tail) = (minutes / 60, minutes % 60);
        let text = match (hours, tail) {
            (0, _) => format!("{minutes}m"),
            (_, 0) => format!("{hours}h"),
            _ => format!("{hours}h {tail}m"),
        };
        return Some(format!("resets in {text}"));
    }
    Some(format!("resets {}", absolute_date(at)))
}

pub(crate) fn civil(ms: f64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let total = ms.floor() as i64;
    let days = total.div_euclid(86_400_000);
    let within = total.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    let seconds = (within / 1000) as u32;
    (
        year,
        month,
        day,
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        (within % 1000) as u32,
    )
}

fn iso(ms: f64) -> String {
    let (year, month, day, hour, minute, second, milli) = civil(ms);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

fn absolute_date(ms: f64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (year, month, day, hour, minute, _, _) = civil(ms);
    let (clock, half) = match hour {
        0 => (12, "AM"),
        1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        _ => (hour - 12, "PM"),
    };
    format!(
        "{} {day}, {year}, {clock}:{minute:02}\u{202f}{half}",
        MONTHS[month as usize - 1]
    )
}

fn quota_ratio(window: &Value) -> Option<f64> {
    if window["unlimited"] == true {
        return None;
    }
    if window["unit"] == "percent" {
        return window["used"].as_f64();
    }
    let used = window["used"].as_f64()?;
    let limit = window["limit"].as_f64().filter(|limit| *limit > 0.0)?;
    Some(used / limit * 100.0)
}

fn intl(value: f64) -> String {
    format_fraction(value, 2)
}

fn window_value(window: &Value) -> String {
    let used = window["used"].as_f64();
    let limit = window["limit"].as_f64();
    let remaining = window["remaining"].as_f64();
    let unit = wire::field(window, "unit").unwrap_or("");
    let id = wire::field(window, "id").unwrap_or("");
    if window["unlimited"] == true {
        return "Unlimited".into();
    }
    if id == "extra-usage"
        && unit == "count"
        && let Some(limit) = limit
    {
        return if limit == 0.0 {
            "Disabled".into()
        } else {
            format!("{} cap", format_number(limit))
        };
    }
    if id == "org-spend"
        && unit == "usd"
        && let Some(used) = used
    {
        return format!("{} billed", money_fixed(used));
    }
    if matches!(id, "credits" | "org-credits")
        && unit == "count"
        && let Some(used) = used
    {
        return format!("{} credits", intl(used));
    }
    if unit == "percent" {
        return used.map_or("Usage not provided by the provider".into(), |used| {
            format!("{}% used", js_number((used * 100.0).round() / 100.0))
        });
    }
    if unit == "usd" {
        return match (used, limit, remaining) {
            (Some(used), Some(limit), remaining) => {
                let base = format!("{} / {}", money_fixed(used), money_fixed(limit));
                match remaining {
                    Some(remaining) => format!("{base} ({} left)", money_fixed(remaining)),
                    None => base,
                }
            }
            (_, _, Some(remaining)) => format!("{} left", money_fixed(remaining)),
            (Some(used), _, _) => format!("{} used", money_fixed(used)),
            _ => "Amount not provided by the provider".into(),
        };
    }
    if let Some(remaining) = remaining {
        return format!("{} remaining", intl(remaining));
    }
    let unit = if unit == "count" { "used" } else { unit };
    match (used, limit) {
        (Some(used), Some(limit)) => format!("{} / {} {unit}", intl(used), intl(limit)),
        (Some(used), None) => format!("{} {unit}", intl(used)),
        _ => "Amount not provided by the provider".into(),
    }
}

fn money_fixed(value: f64) -> String {
    let fixed = to_fixed(value.abs(), 2);
    let (whole, fraction) = fixed.split_once('.').unwrap_or((&fixed, "00"));
    let sign = if value < 0.0 { "-" } else { "" };
    format!("{sign}${}.{fraction}", group_digits(whole))
}

fn exhaustion(at: f64, now: f64, as_of: f64) -> String {
    if at <= now.max(as_of) {
        "now".into()
    } else {
        iso(at)
    }
}

fn amount(forecast: &Value, value: f64) -> String {
    let unit = match wire::field(forecast, "unit").unwrap_or("") {
        "percent" => "percentage points",
        "usd" => "USD",
        other => other,
    };
    format!("{} {unit}", format_fraction(value, 1))
}

fn forecast_summary(forecast: &Value, now: f64, as_of: f64) -> (String, Color) {
    let state = wire::field(forecast, "state").unwrap_or("");
    if state == "exhausted" {
        return ("Exhausted".into(), ERROR);
    }
    if state == "unlimited" {
        return ("Unlimited".into(), SUBDUED);
    }
    if state == "insufficient" {
        let reason = wire::field(forecast, "reason").unwrap_or("");
        let lower = reason.to_lowercase();
        let text = if reason.starts_with("No increase observed") {
            "No increase observed"
        } else if lower.contains("expired") {
            "Forecast expired"
        } else if lower.contains("stale") {
            "Forecast stale"
        } else {
            "Forecast unavailable"
        };
        return (text.into(), SUBDUED);
    }
    let evidence = format!(
        "{} evidence",
        wire::field(forecast, "evidence").unwrap_or("")
    );
    if let Some(at) = forecast["exhaustionAt"].as_f64() {
        return (
            format!(
                "Estimated exhaustion {} · {evidence}",
                exhaustion(at, now, as_of)
            ),
            WARNING,
        );
    }
    match forecast["ratePerHour"].as_f64() {
        Some(0.0) => ("No increase observed".into(), SUBDUED),
        Some(rate) => (
            format!("Quota burn {}/hour · {evidence}", amount(forecast, rate)),
            SUBDUED,
        ),
        None => match forecast["projectedUsedAtReset"].as_f64() {
            Some(projected) => (
                format!(
                    "Projected at reset {} · {evidence}",
                    amount(forecast, projected)
                ),
                SUBDUED,
            ),
            None => (format!("Estimated forecast · {evidence}"), SUBDUED),
        },
    }
}

fn pace_summary(pace: &Value, now: f64, as_of: f64) -> (String, Color) {
    match wire::field(pace, "verdict").unwrap_or("") {
        "ahead" => ("Ahead".into(), SUBDUED),
        "cutting-it-close" => ("Cutting it close".into(), WARNING),
        _ => (
            match pace["exhaustionAt"].as_f64() {
                Some(at) => format!("Will run out {}", exhaustion(at, now, as_of)),
                None => "Will run out".into(),
            },
            ERROR,
        ),
    }
}

fn forecast_lines(forecast: &Value, now: f64, as_of: f64) -> Vec<String> {
    let state = wire::field(forecast, "state").unwrap_or("");
    let mut lines = vec![
        match state {
            "unlimited" => "Unlimited",
            "exhausted" => "Exhausted",
            "insufficient" => "Not enough data for a forecast",
            _ => "Estimated forecast",
        }
        .to_owned(),
    ];
    if let Some(rate) = forecast["ratePerHour"].as_f64() {
        lines.push(format!("Quota burn {}/hour", amount(forecast, rate)));
    }
    if let Some(at) = forecast["exhaustionAt"].as_f64() {
        lines.push(format!(
            "Estimated exhaustion {}",
            exhaustion(at, now, as_of)
        ));
    }
    if let Some(projected) = forecast["projectedUsedAtReset"].as_f64() {
        lines.push(format!(
            "Projected at reset {}",
            amount(forecast, projected)
        ));
    }
    let method = match wire::field(forecast, "method") {
        Some("quota-delta-ema") => "Recent quota deltas · 15m half-life · 1h horizon",
        Some("window-mean") => "Window mean",
        _ => "No supported method",
    };
    lines.push(format!(
        "{method} · {} evidence",
        wire::field(forecast, "evidence").unwrap_or("")
    ));
    if let (Some(from), Some(to)) = (
        forecast["observedFrom"].as_f64(),
        forecast["observedTo"].as_f64(),
    ) {
        lines.push(format!("Observed {} – {}", iso(from), iso(to)));
    }
    lines.push(format!(
        "Updated {}m ago",
        ((now - number(&forecast["updatedAt"])).max(0.0) / 60_000.0).floor()
    ));
    if let Some(reason) = wire::field(forecast, "reason") {
        lines.push(reason.to_owned());
    }
    lines
}

fn recorded_row(rate: &Value) -> (String, String, String, bool) {
    let profile = wire::field(rate, "profile")
        .map_or(" · provider default".to_owned(), |profile| {
            format!(" · {profile}")
        });
    let model = wire::field(rate, "modelID")
        .map(|model| format!(" · {model}"))
        .unwrap_or_default();
    let per_minute = number(&rate["tokensPerMinute"]);
    let tokens = if per_minute > 0.0 && per_minute < 0.1 {
        "<0.1".to_owned()
    } else {
        format_fraction(per_minute, if per_minute < 100.0 { 1 } else { 0 })
    };
    let cost = match rate["estimatedUSDPerHour"].as_f64() {
        None => String::new(),
        Some(value) if value > 0.0 && value < 0.01 => "<$0.01/hour".into(),
        Some(value) => format!("~${}/hour", to_fixed(value, 2)),
    };
    (
        format!(
            "{}{profile}{model}",
            wire::field(rate, "providerID").unwrap_or("")
        ),
        format!("{tokens} tok/min"),
        cost,
        rate["estimatedUSDPerHour"].is_number()
            && number(&rate["coverage"]["unpricedRequests"]) > 0.0,
    )
}

fn recorded_lines(rate: &Value) -> Vec<String> {
    let profile = wire::field(rate, "profile").map_or(
        " · provider default at request time".to_owned(),
        |profile| format!(" · profile {profile}"),
    );
    let model = wire::field(rate, "modelID")
        .map(|model| format!(" · {model}"))
        .unwrap_or_default();
    let mut consumption = vec![format!(
        "Recorded consumption {} tokens/min",
        js_number(number(&rate["tokensPerMinute"]))
    )];
    for (label, key) in [("5m", "tokensPerMinute5"), ("60m", "tokensPerMinute60")] {
        if let Some(value) = rate[key].as_f64() {
            consumption.push(format!("{label} {}", js_number(value)));
        }
    }
    let mut cost = Vec::new();
    if let Some(value) = rate["estimatedUSDPerHour"].as_f64() {
        cost.push(format!("Estimated cost ${}/hour", js_number(value)));
    }
    cost.extend(
        PriceCoverage::read(&json!({"costCoverage": rate["coverage"]})).map(PriceCoverage::label),
    );
    vec![
        format!(
            "{}{profile}{model}",
            wire::field(rate, "providerID").unwrap_or("")
        ),
        consumption.join(" · "),
        cost.join(" · "),
        format!(
            "Observed {} – {}",
            iso(number(&rate["observedFrom"])),
            iso(number(&rate["observedTo"]))
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{compare, encode, fixture, fixture_names};

    fn published_dashboard(name: &str) -> Value {
        let bytes = std::fs::read(std::env::var_os(name).expect(name)).unwrap();
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        if value["data"].is_object() {
            value = value["data"].take();
        }
        assert_eq!(value["status"], "ready");
        assert!(value["summary"].is_object());
        assert!(wire::field(&value, "revision").is_some());
        assert_eq!(value["features"]["revision"], value["revision"]);
        assert_eq!(value["features"]["asOf"], value["asOf"]);
        value
    }

    fn check_cache_receipts(required: &str, matches: impl Fn(&Value) -> bool) {
        let dashboard = published_dashboard("YCODING_TEST_USAGE_DASHBOARD");
        let now = dashboard["asOf"].as_f64().unwrap();
        let rows = dashboard["features"]["rows"].as_array().unwrap();
        let selected = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| matches(row))
            .collect::<Vec<_>>();
        assert!(!selected.is_empty(), "publication prerequisite: {required}");
        let keys = Keymap::default();
        let (mut usage, mut reads) = Usage::open();
        usage.enable(&crate::settings::Settings::default());
        let press = |usage: &mut Usage, key| assert!(usage.key(key, &keys).unwrap().is_empty());
        press(&mut usage, Key::Enter);
        let follow = usage.apply(Response {
            request: reads.pop().unwrap(),
            result: Ok(dashboard.clone()),
        });
        assert!(follow.is_empty() && usage.features.report_available());
        for (index, row) in selected {
            press(&mut usage, Key::Home);
            for _ in 0..index {
                press(&mut usage, Key::Down);
            }
            press(&mut usage, Key::Enter);
            let frame = usage.frame(crate::atelier::page_body((80, 80), PAGE_SKIP), now, &keys);
            let shown = crate::testing::grid(&frame).rows().join(" ");
            let shown = shown.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                shown.contains("Evidence receipt") && shown.contains(row["id"].as_str().unwrap())
            );
            let (_, resources) = shown.split_once("RESOURCES").expect("receipt resources");
            let resources = resources.replace(',', "");
            let check = |label: &str, expected: &str| {
                let key = format!("{label}: ");
                assert_eq!(resources.matches(&key).count(), 1, "{label} in {required}");
                let (_, value) = resources.split_once(&key).unwrap();
                assert!(
                    value
                        .strip_prefix(expected)
                        .is_some_and(|end| end.starts_with(' ')),
                    "{label} should show {expected} in {required}"
                );
            };
            let tokens = &row["tokens"];
            if tokens.is_object() {
                check(
                    "Reported input",
                    &tokens["input"].as_f64().unwrap().to_string(),
                );
                check(
                    "Reported output",
                    &tokens["output"].as_f64().unwrap().to_string(),
                );
            } else {
                if row.get("cacheReadTokens").is_none() && row.get("cacheWriteTokens").is_none() {
                    check("Tokens", "not reported");
                } else {
                    assert!(!resources.contains("Tokens: not reported"));
                }
                for forbidden in [
                    "Reported input:",
                    "Reported output:",
                    "Total tokens:",
                    "Cache hit:",
                ] {
                    assert!(
                        !resources.contains(forbidden),
                        "invented {forbidden} in {required}"
                    );
                }
            }
            for (label, measured, normalized) in [
                (
                    "Cache read",
                    row.get("cacheReadTokens"),
                    &tokens["cache"]["read"],
                ),
                (
                    "Cache write",
                    row.get("cacheWriteTokens"),
                    &tokens["cache"]["write"],
                ),
                ("Reasoning", None, &tokens["reasoning"]),
            ] {
                let observed = measured.map(|n| n.as_f64().unwrap());
                match observed.or_else(|| normalized.as_f64().filter(|n| *n > 0.0)) {
                    Some(0.0) => check(label, "0 reported"),
                    Some(n) => check(label, &format!("≥{n}")),
                    None => check(label, "not reported"),
                }
            }
            press(&mut usage, Key::Escape);
        }
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with real local discovery and Harness² receipts"]
    fn feature_learning_discovery_keeps_the_published_decision_and_exposure_distinct() {
        let dashboard = published_dashboard("YCODING_TEST_USAGE_DASHBOARD");
        let now = dashboard["asOf"].as_f64().unwrap();
        let rows = dashboard["features"]["rows"].as_array().unwrap();
        let find = |id: &str| {
            rows.iter()
                .position(|row| row["id"] == id)
                .expect("published feature row")
        };
        let discovery = find("learning.discovery");
        let learning = &rows[discovery];
        let receipt = learning["receipt"].as_str().unwrap();
        for evidence in [
            "Transfer",
            "validation",
            "Net",
            "Whole cycle",
            "Retained",
            "next",
            "No live change",
        ] {
            assert!(
                receipt.contains(evidence),
                "missing prerequisite {evidence}"
            );
        }
        assert_eq!(learning["status"], "insufficient_evidence");
        let keys = Keymap::default();
        let (mut usage, mut reads) = Usage::open();
        usage.enable(&crate::settings::Settings::default());
        let press = |usage: &mut Usage, key| assert!(usage.key(key, &keys).unwrap().is_empty());
        press(&mut usage, Key::Enter);
        assert!(
            usage
                .apply(Response {
                    request: reads.pop().unwrap(),
                    result: Ok(dashboard.clone())
                })
                .is_empty()
        );
        assert!(usage.features.report_available());
        let open = |usage: &mut Usage, index| {
            press(usage, Key::Home);
            for _ in 0..index {
                press(usage, Key::Down);
            }
            press(usage, Key::Enter);
        };
        let screen = |usage: &Usage, size| {
            let body = crate::atelier::page_body(size, PAGE_SKIP);
            let grid = crate::testing::grid(&usage.frame(body, now, &keys));
            let panel = usage.dialog_panel(body, &keys).expect("visible receipt");
            (panel.y..panel.y + panel.lines.len())
                .map(|row| {
                    grid.row(row)[panel.x..panel.x + panel.width]
                        .iter()
                        .map(|cell| cell.symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join(" ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        open(&mut usage, discovery);
        let shown = screen(&usage, (168, 80));
        for required in [
            "Evidence receipt",
            "learning.discovery",
            "insufficient evidence",
            receipt,
            learning["uncertainty"].as_str().unwrap(),
            &format!(
                "Verified: {} of {}",
                learning["verified"], learning["observations"]
            ),
        ] {
            assert!(
                shown.contains(required),
                "discovery receipt lost {required}"
            );
        }
        let small = screen(&usage, (80, 24));
        assert!(small.contains("Evidence receipt") && small.contains("PgUp/PgDn"));
        press(&mut usage, Key::End);
        assert!(screen(&usage, (80, 24)).contains("PUBLICATION"));
        press(&mut usage, Key::Home);
        assert_eq!(small, screen(&usage, (80, 24)));
        press(&mut usage, Key::Escape);
        open(&mut usage, find("service.harness"));
        let guidance = screen(&usage, (168, 80));
        assert!(
            guidance.contains("service.harness")
                && guidance.contains("Learning")
                && guidance.contains("Compare isolated source checks")
        );
        assert!(
            !guidance.contains(receipt),
            "guidance exposure must not inherit a discovery outcome"
        );
        press(&mut usage, Key::Char('l'));
        let linked = screen(&usage, (168, 80));
        assert_eq!(linked, shown);
        for action in [
            "ycoding-runtime harness learning",
            "harness.trials",
            "revert-learning",
        ] {
            assert!(
                linked.contains(action),
                "missing operator guidance: {action}"
            );
        }
        press(&mut usage, Key::Escape);
        assert_eq!(guidance, screen(&usage, (168, 80)));
        let size = crate::atelier::page_body((168, 80), PAGE_SKIP);
        let panel = usage.dialog_panel(size, &keys).unwrap();
        press(
            &mut usage,
            Key::Click {
                row: panel.y + panel.lines.len() - 2,
                col: panel.x + 3,
            },
        );
        assert_eq!(shown, screen(&usage, (168, 80)));
        let panel = usage.dialog_panel(size, &keys).unwrap();
        press(
            &mut usage,
            Key::Click {
                row: panel.y + 1,
                col: panel.x + panel.width - 7,
            },
        );
        assert_eq!(guidance, screen(&usage, (168, 80)));
        press(&mut usage, Key::Escape);
        open(&mut usage, discovery);
        assert_eq!(shown, screen(&usage, (168, 80)));
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with independently observed positive reads"]
    fn feature_cache_read_without_tokens() {
        check_cache_receipts("positive cache read without tokens", |row| {
            row.get("tokens").is_none() && row["cacheReadTokens"].as_f64().is_some_and(|n| n > 0.0)
        });
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with independently observed positive writes"]
    fn feature_cache_write_without_tokens() {
        check_cache_receipts("positive cache write without tokens", |row| {
            row.get("tokens").is_none() && row["cacheWriteTokens"].as_f64().is_some_and(|n| n > 0.0)
        });
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with measured zero and the other counter absent"]
    fn feature_cache_measured_zero_vs_absent() {
        check_cache_receipts("measured zero with the other cache counter absent", |row| {
            [
                ("cacheReadTokens", "cacheWriteTokens", "write"),
                ("cacheWriteTokens", "cacheReadTokens", "read"),
            ]
            .iter()
            .any(|&(zero, missing, other)| {
                row[zero].as_f64() == Some(0.0)
                    && row.get(missing).is_none()
                    && row["tokens"]["cache"][other]
                        .as_f64()
                        .is_none_or(|n| n == 0.0)
            })
        });
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with positive normalized cache tokens"]
    fn feature_cache_positive_ordinary_tokens() {
        check_cache_receipts("ordinary tokens with positive cache evidence", |row| {
            ["read", "write"].iter().any(|&key| {
                row["tokens"]["cache"][key]
                    .as_f64()
                    .is_some_and(|n| n > 0.0)
            })
        });
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with a normalized cache zero and no independent counter"]
    fn feature_cache_unreported_normalized_zero() {
        check_cache_receipts(
            "normalized cache zero without an independent field",
            |row| {
                [("read", "cacheReadTokens"), ("write", "cacheWriteTokens")]
                    .iter()
                    .any(|&(key, independent)| {
                        row.get(independent).is_none()
                            && row["tokens"]["cache"][key].as_f64() == Some(0.0)
                    })
            },
        );
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with a normalized positive and no independent counter"]
    fn feature_cache_positive_legacy_fallback() {
        check_cache_receipts(
            "positive normalized cache amount without its independent field",
            |row| {
                [("read", "cacheReadTokens"), ("write", "cacheWriteTokens")]
                    .iter()
                    .any(|&(key, independent)| {
                        row.get(independent).is_none()
                            && row["tokens"]["cache"][key]
                                .as_f64()
                                .is_some_and(|n| n > 0.0)
                    })
            },
        );
    }

    #[test]
    #[ignore = "requires YCODING_TEST_USAGE_DASHBOARD with no tokens or independent cache measurements"]
    fn feature_cache_missing_tokens_and_cache() {
        check_cache_receipts("no ordinary or independent token counts", |row| {
            ["tokens", "cacheReadTokens", "cacheWriteTokens"]
                .iter()
                .all(|&key| row.get(key).is_none())
        });
    }

    #[test]
    #[ignore = "requires real YCODING_TEST_USAGE_DASHBOARD and YCODING_TEST_EARLIER_DASHBOARD publications"]
    fn feature_publication_rejects_same_revision_with_older_as_of_and_recovers() {
        let fresh = published_dashboard("YCODING_TEST_USAGE_DASHBOARD");
        let earlier = published_dashboard("YCODING_TEST_EARLIER_DASHBOARD");
        assert_eq!(earlier["revision"], fresh["revision"]);
        let now = fresh["asOf"].as_f64().unwrap();
        assert!(earlier["asOf"].as_f64().unwrap() < now);
        let mut mixed = fresh.clone();
        mixed["features"] = earlier["features"].clone();

        let keys = Keymap::default();
        let size = crate::atelier::page_body((168, 48), PAGE_SKIP);
        let screen = |usage: &Usage| crate::testing::grid(&usage.frame(size, now, &keys)).rows();
        let spend = |usage: &Usage| {
            let rows = screen(usage);
            let card = rows
                .iter()
                .position(|row| row.contains("Total spend"))
                .unwrap();
            assert!(rows[card + 2].contains("estimate · not a bill"));
            rows[card + 1].clone()
        };
        let open_receipt = |usage: &mut Usage, dashboard: &Value| {
            let index = dashboard["features"]["rows"]
                .as_array()
                .unwrap()
                .iter()
                .position(|row| row["id"] == "service.harness")
                .expect("published Harness² guidance");
            usage.key(Key::Home, &keys);
            for _ in 0..index {
                usage.key(Key::Down, &keys);
            }
            assert!(usage.key(Key::Enter, &keys).unwrap().is_empty());
            let shown = screen(usage).join("\n");
            assert!(shown.contains("Evidence receipt") && shown.contains("service.harness"));
            assert!(shown.contains(&format!(
                "Updated {}",
                utc(dashboard["asOf"].as_f64().unwrap())
            )));
        };
        let update = |usage: &mut Usage, dashboard: &Value| {
            let mut reads = usage.event("session.usage.updated");
            assert!(matches!(
                reads.as_slice(),
                [Request::Dashboard { refresh: false, .. }]
            ));
            assert!(
                usage
                    .apply(Response {
                        request: reads.pop().unwrap(),
                        result: Ok(dashboard.clone()),
                    })
                    .is_empty()
            );
        };

        let (mut usage, mut reads) = Usage::open();
        usage.enable(&crate::settings::Settings::default());
        usage.key(Key::Enter, &keys);
        usage.apply(Response {
            request: reads.pop().unwrap(),
            result: Ok(earlier.clone()),
        });
        open_receipt(&mut usage, &earlier);
        update(&mut usage, &mixed);
        let rejected = screen(&usage).join("\n");
        assert!(
            rejected.contains("unavailable") && !usage.features.report_available(),
            "same accounting revision must not admit feature evidence from a different asOf"
        );
        for stale in ["service.harness", "Observations:", "Revision:"] {
            assert!(
                !rejected.contains(stale),
                "stale receipt still shows {stale}"
            );
        }
        if usage.dialog.is_some() {
            usage.key(Key::Escape, &keys);
        }
        assert!(
            screen(&usage)
                .join("\n")
                .contains("Feature evidence unavailable")
        );
        usage.key(Key::Enter, &keys);
        assert!(usage.dialog.is_none());
        usage.key(Key::Escape, &keys);
        assert!(!usage.failed && usage.summary.as_ref() == Some(&fresh["summary"]));
        assert_eq!(usage.as_of, Some(now));
        let independent_spend = spend(&usage);

        usage.key(Key::Enter, &keys);
        update(&mut usage, &fresh);
        open_receipt(&mut usage, &fresh);
        let recovered = screen(&usage);
        update(&mut usage, &fresh);
        assert!(
            screen(&usage) == recovered,
            "a repeated reply changed the receipt"
        );
        usage.key(Key::Escape, &keys);
        usage.key(Key::Escape, &keys);
        assert_eq!(spend(&usage), independent_spend);
    }

    #[test]
    fn feature_comparison_opens_in_place_without_a_second_read() {
        let keys = Keymap::default();
        let (mut usage, reads) = Usage::open();
        usage.enable(&crate::settings::Settings::default());
        assert!(matches!(
            reads.as_slice(),
            [Request::Dashboard { refresh: false, .. }]
        ));
        let now = crate::session::epoch_millis() as f64;
        let size = crate::atelier::page_body((80, 24), PAGE_SKIP);
        let overview = crate::testing::grid(&usage.frame(size, now, &keys)).rows();
        let (row, action) = row_of(&overview, "Features");
        let col = usize::from(column_of(action, "Features"));
        for open in [Key::Enter, Key::Click { col, row }] {
            assert!(usage.key(open, &keys).unwrap().is_empty());
            for screen in [(48, 24), (80, 24), (110, 40), (168, 48), (80, 24)] {
                let body = crate::atelier::page_body(screen, PAGE_SKIP);
                let mut frame = usage.frame(body, now, &keys);
                let dark = crate::testing::grid(&frame).rows();
                crate::theme::apply_light(&mut frame, crate::theme::DEFAULT);
                let light = crate::testing::grid(&frame).rows();
                assert_eq!(dark, light);
                let text = dark[PAGE_SKIP..].join("\n");
                for expected in ["FEATURE COMPARISON", "Loading feature evidence", "esc back"] {
                    assert!(text.contains(expected), "{screen:?}: {expected}\n{text}");
                }
                for absent in [
                    "$0",
                    "0 verified",
                    "0 observations",
                    "No observations",
                    "No retained usage",
                ] {
                    assert!(!text.contains(absent), "{screen:?}: {absent}\n{text}");
                }
            }
            assert!(usage.key(Key::Enter, &keys).unwrap().is_empty());
            assert!(usage.dialog.is_none());
            assert!(usage.key(Key::Escape, &keys).unwrap().is_empty());
            assert_eq!(
                crate::testing::grid(&usage.frame(size, now, &keys)).rows(),
                overview
            );
        }
        assert!(usage.key(Key::Escape, &keys).is_none());
    }

    #[test]
    fn feature_comparison_keeps_overview_state_and_tab_order() {
        let keys = Keymap::default();
        let (mut usage, _) = Usage::open();
        usage.enable(&crate::settings::Settings::default());
        let size = crate::atelier::page_body((80, 24), PAGE_SKIP);
        let now = crate::session::epoch_millis() as f64;
        usage.frame(size, now, &keys);
        usage.key(Key::Char('d'), &keys);
        let sort = usage.overview_sort;
        assert_eq!(sort, (Sort::Key, true));
        for key in [
            Key::Enter,
            Key::Char('c'),
            Key::Char('c'),
            Key::PageDown,
            Key::Home,
        ] {
            assert!(usage.key(key, &keys).unwrap().is_empty());
        }
        assert_eq!(usage.overview_sort, sort);
        assert!(usage.key(Key::Escape, &keys).unwrap().is_empty());
        assert_eq!(VIEWS[usage.view], "overview");
        assert!(
            usage
                .key(Key::BackTab, &keys)
                .unwrap()
                .iter()
                .any(|request| matches!(request, Request::Incidents { .. }))
        );
        assert_eq!(VIEWS[usage.view], "incidents");
        usage.key(Key::Tab, &keys);
        assert_eq!(VIEWS[usage.view], "overview");
        usage.key(Key::Enter, &keys);
        usage.key(Key::Right, &keys);
        assert_eq!(VIEWS[usage.view], "usage");
        let reads = usage.key(Key::Tab, &keys).unwrap();
        assert!(
            matches!(reads.as_slice(), [Request::Report { query, .. }] if query["group"] == "model")
        );
        usage.key(Key::Left, &keys);
        usage.key(Key::Left, &keys);
        assert_eq!(usage.overview_sort, sort);
        assert!(usage.key(Key::Escape, &keys).is_none());
    }

    #[test]
    fn feature_comparison_preserves_filter_focus_across_reconnect() {
        let keys = Keymap::default();
        let (mut usage, _) = Usage::open();
        usage.enable(&crate::settings::Settings::default());
        let now = crate::session::epoch_millis() as f64;
        let size = crate::atelier::page_body((110, 40), PAGE_SKIP);
        usage.frame(size, now, &keys);
        for key in [Key::Enter, Key::Char('f'), Key::Paste("provider".into())] {
            assert!(usage.key(key, &keys).unwrap().is_empty());
        }
        assert!(usage.configurable_dialog_open());
        let before = usage.frame(size, now, &keys);
        assert!(before.cursor.is_some());
        let reads = usage.reconnect();
        assert!(matches!(
            reads.as_slice(),
            [Request::Dashboard { refresh: false, .. }]
        ));
        assert!(usage.event("session.usage.updated").is_empty());
        let after = usage.frame(size, now, &keys);
        assert_eq!(after.cursor, before.cursor);
        let rows = crate::testing::grid(&after).rows();
        row_of(&rows, "provider");
        row_of(&rows, "Provider");
        assert!(usage.key(Key::Escape, &keys).unwrap().is_empty());
        assert!(!usage.configurable_dialog_open());
        row_of(
            &crate::testing::grid(&usage.frame(size, now, &keys)).rows(),
            "FEATURE COMPARISON",
        );
        assert!(usage.key(Key::Escape, &keys).unwrap().is_empty());
        assert!(usage.key(Key::Escape, &keys).is_none());
    }

    fn key(name: &str) -> Key {
        match name {
            "left" => Key::Left,
            "right" => Key::Right,
            "up" => Key::Up,
            "down" => Key::Down,
            "tab" => Key::Tab,
            "backtab" => Key::BackTab,
            "return" => Key::Enter,
            "end" => Key::End,
            "home" => Key::Home,
            "pagedown" => Key::PageDown,
            "ctrl+d" => Key::Ctrl('d'),
            other => match other
                .strip_prefix("click:")
                .and_then(|place| place.split_once(','))
            {
                Some((col, row)) => Key::Click {
                    col: col.parse().unwrap(),
                    row: row.parse().unwrap(),
                },
                None => Key::Char(other.chars().next().unwrap()),
            },
        }
    }

    fn strings(query: &Value) -> Value {
        Value::Object(
            query
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, value)| {
                    let text = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_owned);
                    (key.clone(), Value::String(text))
                })
                .collect(),
        )
    }

    fn recorded(request: &Request) -> Value {
        let (method, path, query) = match request {
            Request::Incidents { query, .. } => ("GET", "/api/incident/report", query),
            Request::Recent { query, .. } => ("GET", "/api/incident/recent", query),
            Request::Guidance {
                query, clear: true, ..
            } => ("DELETE", "/api/incident/guidance", query),
            Request::Guidance { query, .. } => ("GET", "/api/incident/guidance", query),
            other => return other.payload(),
        };
        json!({"method": method, "path": path, "query": strings(query)})
    }

    fn serve(
        name: &str,
        exchanges: &[Value],
        used: &mut [bool],
        usage: &mut Usage,
        mut pending: Vec<Request>,
    ) {
        while let Some(request) = pending.pop() {
            if matches!(request, Request::Chart { .. }) {
                continue;
            }
            let payload = recorded(&request);
            let incident = payload["path"].is_string();
            let Some(index) = (0..exchanges.len())
                .find(|index| !used[*index] && exchanges[*index]["request"] == payload)
            else {
                let recorded = exchanges
                    .iter()
                    .any(|exchange| exchange["request"]["path"].is_string());
                assert!(incident && !recorded, "{name}: Bun never sent {payload}");
                continue;
            };
            used[index] = true;
            let response = &exchanges[index]["response"];
            if response == "pending" {
                continue;
            }
            let result = if response["data"].is_object() {
                Ok(response["data"].clone())
            } else {
                Err(io::Error::other("HTTP 500"))
            };
            pending.extend(usage.apply(Response { request, result }));
        }
    }

    fn size_of(name: &str) -> (usize, usize) {
        name.rsplit('-')
            .next()
            .and_then(|size| size.split_once('x'))
            .map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap()))
            .unwrap()
    }

    fn rendered(name: &str) -> (Usage, Frame) {
        let script: Value = serde_json::from_str(&fixture(&format!("{name}.json"))).unwrap();
        let (width, height) = size_of(name);
        let keymap = Keymap::default();
        let now = number(&script["now"]);
        let exchanges = script["exchanges"].as_array().unwrap();
        let mut used = vec![false; exchanges.len()];
        let (mut usage, requests) = Usage::open();
        usage.table = !name.starts_with("usage-dashboard-");
        serve(name, exchanges, &mut used, &mut usage, requests);
        for key_name in script["keys"].as_array().unwrap() {
            usage.frame((width, height), now, &keymap);
            let mut input = key(key_name.as_str().unwrap());
            if let Key::Click { col, row } = input
                && (name.starts_with("usage-click-group-")
                    || name.starts_with("usage-click-range-"))
                && let Some(panel) = usage.dialog_panel((width, height), &keymap)
            {
                let recorded_top = (height as f64 / 4.0).round() as usize;
                input = Key::Click {
                    col,
                    row: panel.y + row.saturating_sub(recorded_top),
                };
            }
            let requests = usage.key(input, &keymap).unwrap();
            serve(name, exchanges, &mut used, &mut usage, requests);
        }
        let frame = usage.frame((width, height), now, &keymap);
        (usage, frame)
    }

    fn replay(name: &str) -> Option<String> {
        let (width, height) = size_of(name);
        let (_, frame) = rendered(name);
        let actual = encode(&frame, (0, 0, width, height));
        let expected = crate::testing::selection_fixture(&format!("{name}.panel"));
        compare(name, &expected, &actual)
    }

    fn row_of<'a>(rows: &'a [String], text: &str) -> (usize, &'a str) {
        rows.iter()
            .enumerate()
            .find(|(_, row)| row.contains(text))
            .map(|(at, row)| (at, row.as_str()))
            .unwrap_or_else(|| panic!("no row contains {text}:\n{}", rows.join("\n")))
    }

    fn column_of(row: &str, text: &str) -> u16 {
        let at = row.find(text).unwrap();
        u16::try_from(row[..at].chars().count()).unwrap()
    }

    fn rule_cells(grid: &crate::testing::Grid, y: usize, ink: Color) -> usize {
        let ink = crate::testing::rgb(ink);
        grid.row(y)
            .iter()
            .filter(|cell| cell.symbol() == "━" && cell.fg == ink)
            .count()
    }

    #[test]
    fn a_task_detail_reads_its_duration_as_finished_running_or_not_reported() {
        let text = |duration: Value| {
            let row = json!({"key":"task","label":"Verify","logical":1,"dimensions":{"sessionID":"ses_task"},"duration":duration});
            details_lines(&row, "task")
                .into_iter()
                .map(|(line, _)| line)
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(
            text(json!({"milliseconds":3_900_000,"running":false})).contains("Duration: 1h 5m")
        );
        assert!(
            text(json!({"milliseconds":65_000,"running":true}))
                .contains("Duration: 1m05s so far, running")
        );
        assert!(
            text(json!({"milliseconds":65_000,"running":false,"resumed":true}))
                .contains("Duration: 1m05s, resumed, includes idle time")
        );
        assert!(text(json!(null)).contains("Duration: not reported"));
    }

    #[test]
    fn a_task_detail_says_duration_is_not_reported_and_no_other_group_does() {
        let row = json!({"key":"task","label":"Verify","logical":1,"dimensions":{"sessionID":"ses_task"}});
        let text = |group| {
            details_lines(&row, group)
                .into_iter()
                .map(|(line, _)| line)
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(text("task").contains("Duration: not reported"));
        assert!(!text("session").contains("Duration"));
    }

    #[test]
    fn usage_overview_opens_on_a_metric_strip_and_metered_breakdown() {
        let (_, frame) = rendered("usage-overview-160x40");
        let grid = crate::testing::grid(&frame);
        let rows = grid.rows();
        assert!(
            rows[2].starts_with("   BACKEND ANALYTICS · RETAINED REQUEST HISTORY"),
            "{}",
            rows[2]
        );
        assert_eq!(grid[(3, 2)].fg, crate::testing::rgb(LABEL));
        let (strip, captions) = row_of(&rows, "Total spend");
        assert!(captions.contains("Recorded steps"), "{captions}");
        let spend = column_of(&rows[strip + 1], "$48.13");
        assert_eq!(spend, column_of(captions, "Total spend"));
        assert!(grid[(spend, u16::try_from(strip + 1).unwrap())].bold);
        let (_, figures) = row_of(&rows, "TOKENS");
        assert!(figures.contains("CACHE READ"), "{figures}");
        let (live, line) = row_of(&rows, "LIVE");
        assert!(live > strip + 2 && line.contains("2 active"), "{line}");
        let (models, heading) = row_of(&rows, "BREAKDOWN");
        assert!(models > live && heading.contains("───"), "{heading}");
        let bar = |model: &str| {
            let (at, _) = row_of(&rows[models..], model);
            rule_cells(&grid, models + at, INFO)
        };
        let opus = bar("anthropic/claude-opus-4-1 · selected effort high");
        let gpt = bar("openai/gpt-5.6");
        assert!(opus > gpt && gpt > 0, "{opus} {gpt}");
        assert_eq!(
            bar("ollama/qwen3-coder"),
            0,
            "an unpriced model meters nothing by cost"
        );
        let (footer, hints) = row_of(&rows, "←→ views");
        assert!(footer > models && hints.contains("esc back"), "{hints}");
        let key = column_of(hints, "←→ views");
        assert!(grid[(key, u16::try_from(footer).unwrap())].bold);

        let (usage, _) = rendered("usage-overview-80x24");
        let frame = usage.frame((70, 24), 1_800_000_000_000.0, &Keymap::default());
        let rows = crate::testing::grid(&frame).rows();
        let (_, captions) = row_of(&rows, "Total spend");
        assert!(captions.contains("Recorded steps"), "{captions}");
    }

    #[test]
    fn the_total_spend_card_says_it_is_an_estimate_and_not_a_bill() {
        for (name, size) in [
            ("usage-overview-160x40", None),
            ("usage-overview-80x24", Some((70, 24))),
        ] {
            let (usage, frame) = rendered(name);
            let frame = size.map_or(frame, |size| {
                usage.frame(size, 1_800_000_000_000.0, &Keymap::default())
            });
            let rows = crate::testing::grid(&frame).rows();
            let (strip, captions) = row_of(&rows, "Total spend");
            assert_eq!(
                column_of(&rows[strip + 2], "estimate · not a bill"),
                column_of(captions, "Total spend"),
                "{name}:\n{}",
                rows.join("\n")
            );
        }
    }

    #[test]
    fn usage_tables_band_the_selection_and_fit_one_line_rows_from_72_columns() {
        for name in ["usage-models-110x40", "usage-models-80x24"] {
            let (_, frame) = rendered(name);
            let grid = crate::testing::grid(&frame);
            let rows = grid.rows();
            let (y, row) = row_of(&rows, "anthropic/claude-opus-4-1");
            for value in ["1,000", "3.1M", "$41.50"] {
                assert!(row.contains(value), "{name}: {row}");
            }
            let at = u16::try_from(y).unwrap();
            assert_eq!(grid[(3, at)].symbol(), "▌", "{name}");
            assert_eq!(grid[(3, at)].fg, crate::testing::rgb(crate::chrome::ACTIVE));
            for x in 3..grid.width - 3 {
                let cell = &grid[(u16::try_from(x).unwrap(), at)];
                assert_eq!(
                    cell.bg,
                    crate::testing::rgb(crate::chrome::SELECTED),
                    "{name} at {x}"
                );
            }
            let (header, captions) = row_of(&rows, "TOKENS ▼");
            assert_eq!(header + 1, y, "{name}");
            let sorted = column_of(captions, "TOKENS ▼");
            let cell = &grid[(sorted, u16::try_from(header).unwrap())];
            assert!(cell.bold && cell.fg == crate::testing::rgb(INFO), "{name}");
            let (_, other) = row_of(&rows, "openai/gpt-5.6");
            assert!(
                other.contains("413.7K") && other.contains("$6.63"),
                "{other}"
            );
            let (_, total) = row_of(&rows, "TOTAL");
            assert!(
                total.contains("3,514,811 tokens") && total.contains("$48.13"),
                "{total}"
            );
        }
    }

    #[test]
    fn usage_meters_follow_the_reported_measure_and_quota_state() {
        let (_, frame) = rendered("usage-quota-110x40");
        let grid = crate::testing::grid(&frame);
        let rows = grid.rows();
        let five = row_of(&rows, "5 hours").0;
        assert!(rule_cells(&grid, five, SUCCESS) > 0, "{}", rows[five]);
        let weekly = row_of(&rows, "Weekly").0;
        assert!(rule_cells(&grid, weekly, ERROR) > 0, "{}", rows[weekly]);
        assert!(rows[weekly].contains('─'), "{}", rows[weekly]);

        let (_, frame) = rendered("usage-daily-160x40");
        let grid = crate::testing::grid(&frame);
        let rows = grid.rows();
        let bar = |label: &str| rule_cells(&grid, row_of(&rows, label).0, INFO);
        assert!(bar("anthropic/claude-opus-4-1") > bar("openai/gpt-5.6"));
        assert!(bar("openai/gpt-5.6") > bar("ollama/qwen3-coder"));

        let (_, frame) = rendered("usage-stats-110x40");
        let rows = crate::testing::grid(&frame).rows();
        let (_, legend) = row_of(&rows, "Less");
        assert!(legend.contains("· ▂ ▄ ▆ █ More"), "{legend}");
    }

    #[test]
    fn review_tui_reconnect_replaces_interrupted_dashboard_and_rejects_old_reply() {
        let (mut usage, mut pending) = Usage::open();
        usage.table = true;
        assert!(usage.event("session.usage.updated").is_empty());
        let mut replacements = usage.reconnect();
        assert_eq!(replacements.len(), 1);
        let replacement = replacements.pop().unwrap();
        usage.apply(Response {
            request: pending.pop().unwrap(),
            result: Ok(json!({"status":"ready","summary":{"logical":7}})),
        });
        assert!(usage.summary.is_none());
        let follow = usage.apply(Response {
            request: replacement,
            result: Ok(json!({"status":"ready","summary":{"logical":8}})),
        });
        assert!(follow.is_empty());
        assert_eq!(usage.summary.as_ref().unwrap()["logical"], 8);
        assert!(!usage.loading && !usage.refreshing && !usage.summary_loading);
        let old = usage.select_view(2).pop().unwrap();
        let mut replacements = usage.reconnect();
        assert_eq!(replacements.len(), 2);
        let report = replacements.pop().unwrap();
        assert_eq!(report.payload(), old.payload());
        usage.apply(Response {
            request: old,
            result: Err(io::Error::other("retired")),
        });
        assert!(usage.report.loading && !usage.report.failed);
        usage.apply(Response {
            request: report,
            result: Ok(json!({"status":"ready", "breakdown":{"rows":[{"key":"current"}]}})),
        });
        assert_eq!(usage.selected.as_deref(), Some("current"));
        assert!(!usage.report.loading);
    }

    #[test]
    fn review_tui_unmounted_stats_cannot_continue_paging() {
        let (mut usage, _) = Usage::open();
        usage.table = true;
        let stats = VIEWS.iter().position(|name| *name == "stats").unwrap();
        let request = usage.select_view(stats).pop().unwrap();
        usage.select_view(0);
        let follow = usage.apply(Response {
            request,
            result: Ok(json!({
                "status":"ready", "revision":"r1", "daily":{"rows":[{"key":"day"}],"nextOffset":1},
                "monthly":{"rows":[]}, "breakdown":{"rowCount":1}
            })),
        });
        assert!(
            follow.is_empty(),
            "a closed Stats tab must not request the next page"
        );
        assert!(usage.paging.is_none());
        let request = usage.select_view(2).pop().unwrap();
        usage.select_view(1);
        usage.apply(Response {
            request,
            result: Ok(json!({"status":"ready","breakdown":{"rows":[{"key":"item"}]}})),
        });
        assert!(usage.report.report.is_none() && usage.selected.is_none());
    }

    #[test]
    fn review_tui_overfull_report_next_page_starts_at_first_omitted_row() {
        let (mut usage, _) = Usage::open();
        usage.table = true;
        usage.view = 2;
        for offset in [0, PAGE_SIZE] {
            usage.page = Some((usage.view, offset));
            let request = usage.load_report().unwrap();
            let rows = (offset..offset + PAGE_SIZE + 7)
                .map(|n| json!({"key":n.to_string()}))
                .collect::<Vec<_>>();
            usage.apply(Response { request, result: Ok(json!({"status":"ready", "breakdown":{"rows":rows,"rowCount":offset+PAGE_SIZE+7}})) });
            let Some(Request::Report { query, .. }) = usage.report_key(Key::Char(']')) else {
                panic!("truncated rows must remain reachable");
            };
            assert_eq!(query["offset"], offset + PAGE_SIZE);
        }
    }

    fn open_quota() -> (Usage, Request) {
        let (mut usage, reads) = Usage::open();
        usage.enable(&crate::settings::Settings::default());
        assert!(usage.open_destination("quota").is_empty());
        assert_eq!(usage.destination(), "quota");
        (usage, dashboard_read(reads, false))
    }

    fn dashboard_read(mut reads: Vec<Request>, manual: bool) -> Request {
        assert!(matches!(
            reads.as_slice(),
            [Request::Dashboard { refresh, .. }] if *refresh == manual
        ));
        reads.pop().unwrap()
    }

    fn dashboard_reply(request: Request, data: Value) -> Response {
        Response {
            request,
            result: Ok(data),
        }
    }

    fn spend_read(mut reads: Vec<Request>, attempt: u8) -> Request {
        assert!(matches!(
            reads.as_slice(),
            [Request::Chart { surface: 1, days: 28, attempt: actual, .. }] if *actual == attempt
        ));
        reads.pop().unwrap()
    }

    fn quota_text(usage: &mut Usage, size: (usize, usize)) -> String {
        let keys = Keymap::default();
        let body = crate::atelier::page_body(size, PAGE_SKIP);
        let mut shown = String::new();
        for _ in 0..12 {
            let frame = usage.frame(body, 1_790_000_000_000.0, &keys);
            let page = crate::testing::grid(&frame).rows()[PAGE_SKIP..].join("\n");
            shown.push_str(&page);
            if !page.contains("more lines · PgUp PgDn scroll") {
                assert!(usage.key(Key::Home, &keys).unwrap().is_empty());
                return shown;
            }
            shown.push('\n');
            assert!(usage.key(Key::PageDown, &keys).unwrap().is_empty());
        }
        panic!("quota view never reached its last line at {size:?}");
    }

    fn quota_data(name: &str) -> Value {
        let mut script: Value = serde_json::from_str(&fixture(name)).unwrap();
        assert_eq!(script["exchanges"].as_array().unwrap().len(), 1);
        let exchange = &mut script["exchanges"][0];
        assert_eq!(exchange["request"], json!({}));
        let mut data = exchange["response"]["data"].take();
        if data["quota"]["status"] == "ready" {
            data["quota"]["forecast"]["localScope"] = json!("backend");
        }
        data
    }

    fn assert_quota_pending(shown: &str, state: &str) {
        assert!(
            shown.contains("PROVIDER QUOTAS") && shown.contains(state),
            "{shown}"
        );
        let premature = [
            "unavailable",
            "not available",
            "No provider quotas",
            "No recorded consumption",
            "No recorded cost",
            "chart could not be loaded",
            "SPEND · LAST",
            "$0.00",
        ];
        let wrong = shown
            .lines()
            .filter(|line| premature.iter().any(|part| line.contains(*part)))
            .collect::<Vec<_>>();
        assert!(
            wrong.is_empty(),
            "{state} showed terminal results: {wrong:?}"
        );
        let (_, rates) = shown
            .split_once("RECORDED CONSUMPTION")
            .expect("recorded rates section");
        assert!(
            rates
                .lines()
                .skip(1)
                .any(|line| line.trim_start().starts_with("Loading")
                    || line.trim_start().starts_with("Preparing")),
            "{shown}"
        );
    }

    #[test]
    fn quota_publication_first_paint_is_pending() {
        let (mut usage, _pending) = open_quota();
        for size in [(168, 48), (80, 24), (168, 48)] {
            assert_quota_pending(&quota_text(&mut usage, size), "Loading quotas");
        }
    }

    #[test]
    fn quota_publication_preparing_dashboard_is_not_empty() {
        for data in [
            json!({"status":"preparing"}),
            json!({"status":"preparing","quota":{"status":"preparing"}}),
        ] {
            let (mut usage, request) = open_quota();
            assert!(quota_text(&mut usage, (168, 48)).contains("Loading quotas"));
            let reads = usage.apply(dashboard_reply(request, data));
            let _chart = spend_read(reads, 0);
            assert_quota_pending(&quota_text(&mut usage, (168, 48)), "Preparing usage");
        }
    }

    #[test]
    fn quota_publication_spend_settles_while_providers_prepare() {
        let (mut usage, request) = open_quota();
        let mut data = quota_data("usage-quota-preparing-110x40.json");
        let reads = usage.apply(dashboard_reply(request, data.clone()));
        let request = spend_read(reads, 0);
        assert_quota_pending(&quota_text(&mut usage, (168, 48)), "Preparing quotas");
        let payload = request.payload();
        let waiting = usage.apply(dashboard_reply(request, data.clone()));
        let chart = spend_read(waiting, 1);
        assert_eq!(chart.payload(), payload);
        assert_quota_pending(&quota_text(&mut usage, (80, 24)), "Preparing quotas");
        data["breakdown"] = json!({
            "group":"day", "rowCount":0, "rows":[], "total":{
                "logical":0, "physical":0, "helpers":0, "continued":0, "fallback":0,
                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}
            }
        });
        assert!(usage.apply(dashboard_reply(chart, data)).is_empty());
        let shown = quota_text(&mut usage, (168, 48));
        for expected in [
            "SPEND · LAST 4 WEEKS",
            "No recorded cost",
            "Preparing quotas",
            "Preparing recorded consumption",
        ] {
            assert!(shown.contains(expected), "{expected}: {shown}");
        }
        assert!(
            !shown.contains("unavailable") && !shown.contains("$0.00"),
            "{shown}"
        );
    }

    #[test]
    fn quota_publication_distinguishes_missing_and_empty_populations() {
        let missing = quota_data("usage-quota-empty-110x40.json");
        assert!(missing["quota"]["forecast"].get("quotas").is_none());
        let mut empty = missing.clone();
        empty["quota"]["forecast"]["quotas"] = json!([]);
        let mut no_rates = empty.clone();
        let forecast = no_rates["quota"]["forecast"].as_object_mut().unwrap();
        assert_eq!(forecast.remove("localRates"), Some(json!([])));
        let mut neither = no_rates.clone();
        let forecast = neither["quota"]["forecast"].as_object_mut().unwrap();
        assert_eq!(forecast.remove("quotas"), Some(json!([])));
        for (data, missing_forecasts, missing_rates) in [
            (missing, true, false),
            (empty, false, false),
            (no_rates, false, true),
            (neither, true, true),
        ] {
            let (mut usage, request) = open_quota();
            let reads = usage.apply(dashboard_reply(request, data));
            let _chart = spend_read(reads, 0);
            let shown = quota_text(&mut usage, (168, 48));
            assert!(
                shown.contains("No provider quotas are reported."),
                "{shown}"
            );
            assert_eq!(
                shown.contains("Quota forecasts unavailable"),
                missing_forecasts,
                "{shown}"
            );
            assert_eq!(
                shown.contains("Recorded consumption unavailable"),
                missing_rates,
                "{shown}"
            );
            assert_eq!(
                shown.contains("No recorded consumption"),
                !missing_rates,
                "{shown}"
            );
            assert!(
                !shown.contains("Loading quotas")
                    && !shown.contains("chart could not be loaded")
                    && !shown.contains("No recorded cost"),
                "{shown}"
            );
        }
    }

    #[test]
    fn quota_publication_failures_do_not_claim_an_empty_result() {
        for (data, message, rates) in [
            (
                "usage-quota-failed-110x40.json",
                "Provider quotas could not be loaded.",
                "Recorded consumption unavailable",
            ),
            (
                "usage-quota-error-110x40.json",
                "Provider quota lookup failed",
                "Recorded consumption not available",
            ),
        ] {
            let (mut usage, request) = open_quota();
            assert!(quota_text(&mut usage, (168, 48)).contains("Loading quotas"));
            let reads = usage.apply(dashboard_reply(request, quota_data(data)));
            let _chart = spend_read(reads, 0);
            let shown = quota_text(&mut usage, (168, 48));
            assert!(shown.contains(message) && shown.contains(rates), "{shown}");
            for wrong in [
                "No provider quotas",
                "No recorded consumption",
                "Loading quotas",
                "chart could not be loaded",
            ] {
                assert!(!shown.contains(wrong), "{wrong}: {shown}");
            }
        }
    }

    #[test]
    fn quota_publication_refresh_keeps_the_last_paired_values() {
        let (mut usage, request) = open_quota();
        let data = quota_data("usage-quota-110x40.json");
        let reads = usage.apply(dashboard_reply(request, data.clone()));
        let _chart = spend_read(reads, 0);
        let check = |usage: &mut Usage, freshness: &str| {
            let shown = quota_text(usage, (168, 48));
            for value in [
                freshness,
                "42.5% used",
                "Quota burn 3.5 percentage points/hour",
                "Recorded consumption 1234.5 tokens/min",
            ] {
                assert!(shown.contains(value), "{value}: {shown}");
            }
            assert!(
                !shown.contains("Recorded consumption unavailable"),
                "{shown}"
            );
        };
        check(&mut usage, "OpenAI · work · live");
        let refresh = usage.key(Key::Char('r'), &Keymap::default()).unwrap();
        let request = dashboard_read(refresh, true);
        check(&mut usage, "OpenAI · work");
        let result = Err(io::Error::other("offline"));
        assert!(usage.apply(Response { request, result }).is_empty());
        check(&mut usage, "OpenAI · work · stale");
        let retry = dashboard_read(usage.event("session.usage.updated"), false);
        assert!(usage.apply(dashboard_reply(retry, data)).is_empty());
        check(&mut usage, "OpenAI · work · live");
    }

    #[test]
    fn quota_publication_preparing_refresh_keeps_known_rates_until_replaced() {
        let (mut usage, request) = open_quota();
        let mut data = quota_data("usage-quota-110x40.json");
        let _chart = spend_read(usage.apply(dashboard_reply(request, data.clone())), 0);
        let known = "Recorded consumption 1234.5 tokens/min";
        assert!(quota_text(&mut usage, (168, 48)).contains(known));
        let mut preparing = data.clone();
        preparing["quota"] = json!({"status":"preparing"});
        let request = dashboard_read(usage.event("session.usage.updated"), false);
        assert!(usage.apply(dashboard_reply(request, preparing)).is_empty());
        let stale = quota_text(&mut usage, (168, 48));
        for value in [
            "OpenAI · work · stale",
            "Quota burn 3.5 percentage points/hour",
            known,
        ] {
            assert!(stale.contains(value), "{value}: {stale}");
        }
        data["revision"] = json!("rev-2");
        let forecast = data["quota"]["forecast"].as_object_mut().unwrap();
        assert!(forecast.remove("localRates").is_some());
        let request = dashboard_read(usage.event("session.usage.updated"), false);
        assert!(usage.apply(dashboard_reply(request, data)).is_empty());
        let next = quota_text(&mut usage, (168, 48));
        assert!(
            next.contains("OpenAI · work · live")
                && next.contains("Recorded consumption unavailable"),
            "{next}"
        );
        assert!(
            !next.contains(known) && !next.contains("No recorded consumption"),
            "{next}"
        );
    }

    #[test]
    fn quota_publication_new_accounting_never_reuses_old_local_rates() {
        let (mut usage, request) = open_quota();
        let mut data = quota_data("usage-quota-110x40.json");
        let _chart = spend_read(usage.apply(dashboard_reply(request, data.clone())), 0);
        let known = "Recorded consumption 1234.5 tokens/min";
        assert!(quota_text(&mut usage, (168, 48)).contains(known));
        data["revision"] = json!("rev-2");
        data["quota"] = json!({"status":"preparing"});
        let request = dashboard_read(usage.event("session.usage.updated"), false);
        assert!(usage.apply(dashboard_reply(request, data)).is_empty());
        let shown = quota_text(&mut usage, (168, 48));
        assert!(shown.contains("OpenAI · work · stale"), "{shown}");
        assert!(shown.contains("Preparing recorded consumption"), "{shown}");
        assert!(!shown.contains(known), "{shown}");
    }

    #[test]
    fn quota_publication_provider_windows_do_not_wait_for_accounting() {
        let mut quota = quota_data("usage-quota-110x40.json")["quota"].take();
        let forecast = quota["forecast"].as_object_mut().unwrap();
        assert!(forecast.remove("localRates").is_some());
        for result in [
            json!({"status":"preparing", "quota":quota}),
            json!({"status":"error", "message":"Synthetic preparation failed", "quota":quota}),
        ] {
            let (mut usage, request) = open_quota();
            assert!(quota_text(&mut usage, (168, 48)).contains("Loading quotas"));
            let _chart = spend_read(usage.apply(dashboard_reply(request, result)), 0);
            let shown = quota_text(&mut usage, (168, 48));
            for expected in [
                "OpenAI · work",
                "42.5% used",
                "Quota burn 3.5 percentage points/hour",
                "RECORDED CONSUMPTION",
            ] {
                assert!(shown.contains(expected), "{expected}: {shown}");
            }
            for wrong in [
                "No provider quotas",
                "No recorded consumption",
                "tok/min",
                "tokens/min",
            ] {
                assert!(!shown.contains(wrong), "{wrong}: {shown}");
            }
        }
    }

    #[test]
    fn quota_publication_cold_start_invalid_request_error_shows_type_and_message() {
        let payload = crate::wire::encode(json!({
            "_tag": "InvalidRequestError",
            "message": "Usage is not prepared yet"
        }));
        let error = crate::wire::read_error(
            "usage.dashboard",
            ycoding_client::Error::Server {
                type_name: "ycoding.v5.InvalidRequestError".into(),
                payload,
            },
        );
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let expected = error.to_string();

        // Quota tab: shows type and message, never Loading, Preparing, or settled absence.
        let (mut usage, request) = open_quota();
        assert!(quota_text(&mut usage, (168, 48)).contains("Loading quotas"));
        let reads = usage.apply(Response {
            request,
            result: Err(io::Error::new(error.kind(), expected.clone())),
        });
        assert!(matches!(reads.as_slice(), [Request::Chart { .. }]));
        for size in [(168, 48), (80, 24)] {
            let shown = quota_text(&mut usage, size);
            let compact = shown
                .lines()
                .map(str::trim)
                .fold(String::new(), |mut acc, line| {
                    if !acc.is_empty() && !acc.ends_with('.') && !line.is_empty() {
                        acc.push(' ');
                    }
                    acc.push_str(line);
                    acc
                });
            assert!(
                compact.contains("ycoding.v5.InvalidRequestError")
                    && compact.contains("Usage is not prepared yet"),
                "{size:?}:\n{shown}"
            );
            for wrong in [
                "Loading quotas",
                "Preparing quotas",
                "Preparing usage",
                "Loading recorded consumption",
                "Preparing recorded consumption",
                "No provider quotas",
                "No recorded consumption",
                "Quota forecasts unavailable",
                "Recorded consumption unavailable",
                "No recorded cost",
            ] {
                assert!(!shown.contains(wrong), "{wrong} at {size:?}:\n{shown}");
            }
        }
        // Subsequent successful empty reply transitions cleanly to settled absence.
        let empty = quota_data("usage-quota-empty-110x40.json");
        let retry = dashboard_read(usage.key(Key::Char('r'), &Keymap::default()).unwrap(), true);
        assert!(usage.apply(dashboard_reply(retry, empty)).is_empty());
        let settled = quota_text(&mut usage, (168, 48));
        assert!(
            settled.contains("No provider quotas are reported.")
                && settled.contains("No recorded consumption"),
            "{settled}"
        );
        assert!(!settled.contains("InvalidRequestError"), "{settled}");

        // Overview tab: cold-start error shows type and message, never Loading or empty.
        let (mut overview, mut pending) = Usage::open();
        overview.table = true;
        let request = pending.pop().unwrap();
        let reads = overview.apply(Response {
            request,
            result: Err(io::Error::new(error.kind(), expected.clone())),
        });
        assert!(reads.is_empty());
        for size in [(168, 48), (80, 24)] {
            let frame = overview.frame(size, 0.0, &Keymap::default());
            let shown = crate::testing::grid(&frame).rows().join("\n");
            let compact = shown
                .lines()
                .map(str::trim)
                .fold(String::new(), |mut acc, line| {
                    if !acc.is_empty() && !acc.ends_with('.') && !line.is_empty() {
                        acc.push(' ');
                    }
                    acc.push_str(line);
                    acc
                });
            assert!(
                shown.contains("Usage unavailable")
                    && compact.contains("ycoding.v5.InvalidRequestError")
                    && compact.contains("Usage is not prepared yet"),
                "{size:?}:\n{shown}"
            );
            for wrong in ["Loading usage", "Preparing usage", "No retained usage yet"] {
                assert!(!shown.contains(wrong), "{wrong} at {size:?}:\n{shown}");
            }
        }
    }

    #[test]
    fn quota_publication_loading_then_empty_then_chart_matches_atlas_chronology() {
        let (mut usage, request) = open_quota();
        let first = quota_text(&mut usage, (168, 48));
        assert_quota_pending(&first, "Loading quotas");
        assert!(first.contains("Loading recorded consumption..."), "{first}");

        let mut empty = quota_data("usage-quota-empty-110x40.json");
        empty["quota"]["forecast"]["quotas"] = json!([]);
        let reads = usage.apply(dashboard_reply(request, empty));
        let chart = spend_read(reads, 0);
        let middle = quota_text(&mut usage, (168, 48));
        for expected in [
            "No provider quotas are reported.",
            "No recorded consumption",
        ] {
            assert!(middle.contains(expected), "{expected}: {middle}");
        }
        for wrong in [
            "Loading quotas",
            "SPEND · LAST 4 WEEKS",
            "No recorded cost",
            "unavailable",
        ] {
            assert!(!middle.contains(wrong), "{wrong}: {middle}");
        }

        let chart_reply = json!({
            "status": "ready",
            "breakdown": {
                "group": "day",
                "rowCount": 0,
                "rows": [],
                "total": {
                    "logical": 0, "physical": 0, "helpers": 0, "continued": 0, "fallback": 0,
                    "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}}
                }
            }
        });
        assert!(usage.apply(dashboard_reply(chart, chart_reply)).is_empty());
        let final_text = quota_text(&mut usage, (168, 48));
        for expected in [
            "No provider quotas are reported.",
            "No recorded consumption",
            "SPEND · LAST 4 WEEKS",
            "No recorded cost",
            "days: UTC",
        ] {
            assert!(final_text.contains(expected), "{expected}: {final_text}");
        }
        for wrong in ["Loading quotas", "unavailable", "$0.00"] {
            assert!(!final_text.contains(wrong), "{wrong}: {final_text}");
        }
    }

    #[test]
    fn usage_not_ready_kind_unavailable_shows_preparing_not_error_or_absence() {
        let payload = crate::wire::encode(json!({
            "_tag": "InvalidRequestError",
            "message": "Usage has not been published yet",
            "kind": "unavailable"
        }));
        let error = crate::wire::read_error(
            "usage.dashboard",
            ycoding_client::Error::Server {
                type_name: "ycoding.v5.InvalidRequestError".into(),
                payload,
            },
        );
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let expected = error.to_string();

        // Quota tab: stays preparing, never failure or settled absence.
        let (mut usage, request) = open_quota();
        assert!(quota_text(&mut usage, (168, 48)).contains("Loading quotas"));
        let reads = usage.apply(Response {
            request,
            result: Err(io::Error::new(error.kind(), expected.clone())),
        });
        assert!(matches!(reads.as_slice(), [Request::Chart { .. }]));
        for size in [(168, 48), (80, 24)] {
            let shown = quota_text(&mut usage, size);
            assert!(
                shown.contains("Preparing quotas")
                    && shown.contains("Preparing recorded consumption..."),
                "{size:?}:\n{shown}"
            );
            for wrong in [
                "Quotas unavailable",
                "No provider quotas",
                "No recorded consumption",
                "Quota forecasts unavailable",
                "Recorded consumption unavailable",
                "InvalidRequestError",
                "Usage has not been published yet",
            ] {
                assert!(!shown.contains(wrong), "{wrong} at {size:?}:\n{shown}");
            }
        }
        // Overview tab: stays preparing, never failure or settled absence.
        let (mut overview, mut pending) = Usage::open();
        overview.table = true;
        let request = pending.pop().unwrap();
        assert!(
            overview
                .apply(Response {
                    request,
                    result: Err(io::Error::new(error.kind(), expected.clone())),
                })
                .is_empty()
        );
        for size in [(168, 48), (80, 24)] {
            let frame = overview.frame(size, 0.0, &Keymap::default());
            let shown = crate::testing::grid(&frame).rows().join("\n");
            assert!(shown.contains("Preparing usage"), "{size:?}:\n{shown}");
            for wrong in [
                "Usage unavailable",
                "No retained usage yet",
                "InvalidRequestError",
                "Usage has not been published yet",
            ] {
                assert!(!shown.contains(wrong), "{wrong} at {size:?}:\n{shown}");
            }
        }
        // Report tab: returns true to reschedule and stays preparing, not failed.
        let (mut report, _) = Usage::open();
        report.table = true;
        report.view = 2;
        assert!(report.settle_report(Err(io::Error::new(error.kind(), expected.clone()))));
        assert!(report.report.preparing);
        assert!(!report.report.failed);
        // Stats tab: returns None and stays preparing so caller reschedules, not failed.
        let (mut stats, _) = Usage::open();
        stats.table = true;
        stats.view = 1;
        assert!(
            stats
                .settle_stats(json!({}), None, Err(io::Error::new(error.kind(), expected)))
                .is_none()
        );
        assert!(stats.report.preparing);
        assert!(!stats.report.failed);
    }

    #[test]
    fn review_tui_failed_refresh_shows_stale_quota_and_paired_forecast() {
        for result in [
            Ok(json!({"status":"error"})),
            Ok(json!({"status":"ready","quota":{"status":"error","message":"Unavailable"}})),
            Err(io::Error::other("offline")),
        ] {
            let (mut usage, _) = rendered("usage-quota-110x40");
            let request = usage.refresh(true, false).unwrap();
            usage.apply(Response { request, result });
            let frame = usage.frame((110, 40), usage.now(), &Keymap::default());
            let rows = crate::testing::grid(&frame).rows();
            row_of(&rows, "OpenAI · work · stale");
            row_of(&rows, "Quota burn 3.5 percentage points/hour");
        }
    }

    #[test]
    fn stream_performance_usage_bounds_pages_and_rejects_unmounted_results() {
        let (_, mut pending) = Usage::open();
        let (mut usage, _) = Usage::open();
        usage.table = true;
        usage.apply(Response {
            request: pending.pop().unwrap(),
            result: Ok(json!({"status":"ready", "summary":{"logical":7}})),
        });
        assert!(usage.summary.is_none());
        usage.view = 2;
        let request = usage.load_report().unwrap();
        let rows = (0..PAGE_SIZE + 7)
            .map(|i| json!({"key":format!("item-{i}")}))
            .collect::<Vec<_>>();
        usage.apply(Response {
            request,
            result: Ok(json!({"status":"ready", "breakdown":{"rows":rows,"rowCount":PAGE_SIZE+7}})),
        });
        let page = usage.report.report.as_ref().unwrap();
        assert_eq!(page["rows"].as_array().unwrap().len(), PAGE_SIZE);
        assert_eq!(page["rowCount"], PAGE_SIZE + 7);
    }

    #[test]
    fn stream_performance_usage_keeps_matching_report_until_replacement() {
        let (mut usage, _) = rendered("usage-daily-160x40");
        let selected = usage.selected.clone();
        assert!(selected.is_some());
        let request = usage.load_report().unwrap();
        usage.apply(Response {
            request,
            result: Ok(json!({"status":"preparing"})),
        });
        assert_eq!(usage.selected, selected);
        let frame = usage.frame((160, 40), usage.now(), &Keymap::default());
        let rows = crate::testing::grid(&frame).rows();
        row_of(&rows, "Updating · showing the last totals");
        row_of(&rows, "anthropic/claude-opus-4-1");
        usage.filters[0] = Some("other".into());
        let request = usage.load_report().unwrap();
        assert!(usage.report.report.is_some());
        assert!(usage.selected.is_none());
        let follow = usage.apply(Response {
            request,
            result: Ok(json!({"status":"ready"})),
        });
        assert!(matches!(follow.as_slice(), [Request::Report { .. }]));
        assert!(!usage.report.failed);
        let frame = usage.frame((160, 40), usage.now(), &Keymap::default());
        row_of(
            &crate::testing::grid(&frame).rows(),
            "Updating · showing the last totals",
        );
    }

    #[test]
    fn stream_performance_usage_keeps_quota_with_its_forecast_on_refresh_error() {
        let (mut usage, _) = rendered("usage-quota-110x40");
        let forecast = usage.forecast.clone();
        assert!(!usage.snapshots.is_empty());
        let request = usage.refresh(true, false).unwrap();
        usage.apply(Response {
            request,
            result: Ok(json!({"status":"error"})),
        });
        assert!(!usage.snapshots.is_empty());
        assert_eq!(usage.forecast, forecast);
        let frame = usage.frame((110, 40), usage.now(), &Keymap::default());
        let rows = crate::testing::grid(&frame).rows();
        row_of(&rows, "Some provider usage could not be refreshed.");
        row_of(&rows, "5 hours");
    }

    #[test]
    fn usage_states_read_as_notices_and_titled_empty_regions() {
        let keymap = Keymap::default();
        let (mut usage, _) = Usage::open();
        usage.table = true;
        let grid = crate::testing::grid(&usage.frame((110, 40), 0.0, &keymap));
        let rows = grid.rows();
        let (title, _) = row_of(&rows, "Loading usage");
        assert!(grid[(3, u16::try_from(title).unwrap())].bold);
        assert!(rows[title + 1].contains("Loading YCoding backend usage..."));

        usage.view = 2;
        usage.report.report = Some(json!({"rows": [], "total": {}}));
        usage.report.loading = true;
        usage.report.failed = true;
        usage.report.stale = true;
        let grid = crate::testing::grid(&usage.frame((110, 40), 0.0, &keymap));
        let rows = grid.rows();
        for (text, ink) in [
            ("Updating · showing the last totals", WARNING),
            ("Refresh failed · showing stale data", ERROR),
        ] {
            let (y, row) = row_of(&rows, text);
            assert_eq!(column_of(row, "▌"), 3, "{row}");
            assert_eq!(
                grid[(3, u16::try_from(y).unwrap())].fg,
                crate::testing::rgb(ink)
            );
            assert!((6..8).contains(&y), "{y}");
        }
    }

    #[test]
    fn a_failed_refresh_shows_how_old_the_last_good_usage_is() {
        let keymap = Keymap::default();
        let (mut usage, _) = Usage::open();
        usage.table = true;
        usage.view = 2;
        usage.settle_report(Ok(json!({
            "status": "ready", "asOf": 1_000.0, "breakdown": {"rows": [], "total": {}}
        })));
        usage.report.loading = true;
        usage.report.stale = true;
        usage.report_failed();
        let rows = crate::testing::grid(&usage.frame((110, 40), 181_000.0, &keymap)).rows();
        row_of(&rows, "Refresh failed · showing data from 3m ago");
    }

    #[test]
    fn usage_paints_only_theme_tokens() {
        for name in fixture_names("usage-", ".json") {
            let (usage, frame) = rendered(&name);
            if usage.dialog.is_some() {
                continue;
            }
            for line in &frame.lines {
                for (style, text) in &line.spans {
                    for color in [style.foreground_color, style.background_color]
                        .into_iter()
                        .flatten()
                    {
                        assert_ne!(
                            crate::theme::daylight(color),
                            color,
                            "{name}: {text:?} uses a colour no theme remaps"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn usage_report_retains_known_subtotals_and_unpriced_counts() {
        let row = |label: &str, cost: Option<f64>, priced: u64, missing: u64| {
            json!({
                "label":label,"logical":priced+missing,"usageReportedRequests":priced,
                "cost":cost,"costCoverage":{"pricedRequests":priced,"unpricedRequests":missing}
            })
        };
        let mixed = row("Hydrogen", Some(438.37), 1, 1);
        let unknown = row("Unknown", None, 0, 1);
        let free = row("Free", Some(0.0), 1, 0);
        assert_eq!(table_cost(&mixed), "$438.37 recorded");
        assert_eq!(table_cost(&unknown), "Not priced");
        assert_eq!(table_cost(&free), "$0.00");
        assert_eq!(table_cost(&row("Empty", None, 0, 0)), "");
        assert!(
            details_lines(&mixed, "model")
                .iter()
                .any(|(line, _)| line == "1 of 2 requests priced")
        );
        let (mut usage, _) = Usage::open();
        usage.table = true;
        usage.view = 2;
        usage.report.report =
            Some(json!({"rows":[mixed,unknown,free],"total":row("All",Some(438.37),2,2)}));
        for width in [70, 105] {
            let frame = usage.frame((width, 34), 1_800_000_000_000.0, &Keymap::default());
            let text = crate::testing::grid(&frame).rows().join("\n");
            assert_eq!(text.matches("$438.37 recorded").count(), 2, "{text}");
            assert_eq!(text.matches("Not priced").count(), 1, "{text}");
            assert_eq!(text.matches("$0.00").count(), 1, "{text}");
            assert!(text.contains("2 of 4 requests priced"), "{text}");
        }
    }

    #[test]
    fn usage_report_distinguishes_unknown_partial_and_explicit_zero() {
        let row = |reported, cost| {
            serde_json::json!({
                "logical": 2, "usageReportedRequests": reported, "cost": cost,
                "costCoverage": { "unpricedRequests": if reported == 2 { 0 } else { 2 } },
            })
        };
        assert_eq!(super::token_total(&row(0, None), super::format_number), "");
        assert_eq!(super::cost_label(&row(0, None)), "Not priced");
        assert_eq!(
            super::token_total(&row(1, None), super::format_number),
            "≥0"
        );
        assert_eq!(
            super::token_total(&row(2, Some(0.0)), super::format_number),
            "0"
        );
    }

    #[test]
    fn usage_report_renders_token_coverage_without_filling_missing_usage() {
        let (mut usage, _) = Usage::open();
        usage.table = true;
        usage.view = 2;
        usage.report.report = Some(json!({"rows":[
            {"label":"No sample","logical":1,"usageReportedRequests":0,"tokens":{"input":0}},
            {"label":"One sample","logical":2,"usageReportedRequests":1,"tokens":{"input":12}},
            {"label":"Measured zero","logical":1,"usageReportedRequests":1,"tokens":{"input":0}},
            {"label":"Older record","logical":1,"tokens":{"input":18},"cacheReadReported":true}
        ],"total":{"logical":5,"tokens":{"input":30},"usageReportedRequests":2}}));
        let frame = usage.frame((70, 34), 1_800_000_000_000.0, &Keymap::default());
        let text = encode(&frame, (0, 0, 70, 34));
        for expected in [
            "≥12 tokens",
            "0 tokens",
            "18 tokens",
            "Token counts from 2 of 5",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
        assert!(text.contains("no token counts"), "{text}");

        let frame = usage.frame((105, 34), 1_800_000_000_000.0, &Keymap::default());
        let rows = crate::testing::grid(&frame).rows();
        let tokens = |label: &str| {
            let (_, row) = row_of(&rows, label);
            row.split_whitespace()
                .rfind(|word| !word.chars().all(|glyph| matches!(glyph, '━' | '─')))
                .unwrap()
                .to_owned()
        };
        assert_eq!(tokens("No sample"), "counts");
        assert_eq!(tokens("One sample"), "≥12");
        assert_eq!(tokens("Measured zero"), "0");
        assert_eq!(tokens("Older record"), "18");
        assert!(
            row_of(&rows, "TOTAL")
                .1
                .contains("Token counts from 2 of 5")
        );
    }

    #[test]
    fn usage_details_exclude_only_reported_reasoning_from_output() {
        let lines = details_lines(
            &json!({"tokens":{"input":1,"output":18,"reasoning":2,"cache":{"read":0,"write":0}}}),
            "model",
        );
        assert!(
            lines
                .iter()
                .any(|(line, _)| line.contains("Output (excluding reported reasoning) 18"))
        );
        assert!(lines.iter().any(|(line, _)| line == "Reported reasoning 2"));
    }

    #[test]
    fn usage_dashboard_reads_the_native_machine_scope() {
        let location = Location {
            directory: "/checkout".into(),
            workspace_id: None,
        };
        for request in [
            Request::Dashboard {
                token: 1,
                refresh: false,
            },
            Request::Report {
                token: 1,
                query: json!({}),
                wait: Wait {
                    time: Duration::ZERO,
                    ticket: Weak::new(),
                },
            },
            Request::Stats {
                token: 1,
                query: json!({}),
                offset: None,
                wait: Wait {
                    time: Duration::ZERO,
                    ticket: Weak::new(),
                },
            },
        ] {
            let (name, scope) = operation_scope(&request, &location);
            assert_eq!(name, "usage.dashboard");
            assert!(matches!(scope, Scope::Machine));
            let descriptor = ycoding_protocol::OPERATIONS
                .iter()
                .find(|operation| operation.diagnostic_name == name)
                .unwrap();
            assert_eq!(
                descriptor.scope,
                ycoding_protocol::v5::ScopeKind::Machine as i32
            );
        }
    }

    #[test]
    fn usage_renders_a_paired_forecast_without_requiring_the_summary_timestamp() {
        let (mut usage, _) = Usage::open();
        usage.table = true;
        usage.view = 1;
        let now = 600_001.0;
        let quota = json!({
            "status": "ready", "providers": [{
                "providerID": "fixture", "profile": "Team", "label": "Fixture",
                "status": "available", "updatedAt": now,
                "windows": [{"id":"week", "unit":"percent", "label":"Weekly", "used":40}]
            }], "forecast": {"asOf": now, "quotas": [{
                "providerID":"fixture", "profile":"Team", "windowID":"week", "unit":"percent",
                "updatedAt":600_000, "state":"estimated", "evidence":"medium", "ratePerHour":10
            }]}
        });
        usage.settle_dashboard(false, Ok(json!({"status":"ready", "quota":quota})));
        let frame = || usage.frame((110, 40), now, &Keymap::default());
        assert!(encode(&frame(), (0, 0, 110, 40)).contains("Quota burn 10 percentage points/hour"));
    }

    #[test]
    fn long_usage_pages_reach_their_last_line_at_80_by_24_and_say_more_is_below() {
        for (name, expected) in [
            (
                "usage-incidents-80x24",
                &["DETAIL", "Counts are exact", "Range:", "previous", "next"][..],
            ),
            ("usage-stats-80x40", &["HIGHLIGHTS", "Longest streak"][..]),
        ] {
            let (mut usage, _) = rendered(name);
            let mut seen = String::new();
            for step in 0..20 {
                let shown = crate::testing::grid(&usage.frame((80, 24), 0.0, &Keymap::default()))
                    .rows()
                    .join("\n");
                seen.push_str(&shown);
                if !shown.contains("more lines") {
                    break;
                }
                assert!(step < 19, "{name} never reached the end:\n{shown}");
                usage.key(Key::PageDown, &Keymap::default());
            }
            let footnote: &[&str] = if name.contains("incidents") {
                &["model fallbacks", "ESCALATED/REJECTED", "reviews"]
            } else {
                &[]
            };
            for text in expected.iter().chain(footnote) {
                assert!(seen.contains(text), "{name} {text}:\n{seen}");
            }
        }
    }

    #[test]
    fn a_clear_is_confirmed_only_while_its_prompt_is_on_screen() {
        let (mut usage, _) = rendered("usage-incidents-80x24");
        let keys = Keymap::default();
        let shown = |usage: &Usage| {
            crate::testing::grid(&usage.frame((80, 24), 0.0, &Keymap::default()))
                .rows()
                .join("\n")
        };
        shown(&usage);
        assert!(
            usage
                .key(Key::Ctrl('d'), &keys)
                .unwrap_or_default()
                .is_empty()
        );
        assert!(
            usage
                .key(Key::Ctrl('d'), &keys)
                .unwrap_or_default()
                .is_empty(),
            "an unseen prompt cleared guidance"
        );
        let text = shown(&usage);
        assert!(
            text.contains("Press ctrl+d again to clear guidance for anthropic/claude-opus-4-1"),
            "{text}"
        );
        assert_eq!(
            usage.key(Key::Ctrl('d'), &keys).unwrap_or_default().len(),
            1
        );
    }

    #[test]
    fn a_failed_quota_lookup_reads_under_the_quota_heading() {
        let (usage, _) = rendered("usage-quota-error-110x40");
        let text = crate::testing::grid(&usage.frame((110, 40), 0.0, &Keymap::default()))
            .rows()
            .join("\n");
        let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part}:\n{text}"));
        assert!(
            at("PROVIDER QUOTAS") < at("Provider quota lookup failed"),
            "{text}"
        );
        assert!(
            at("Provider quota lookup failed") < at("RECORDED CONSUMPTION"),
            "{text}"
        );
    }

    #[test]
    fn a_long_quota_page_says_more_is_below_and_reaches_it() {
        let (mut usage, _) = rendered("usage-quota-details-110x40");
        let keys = Keymap::default();
        let shown = |usage: &Usage| {
            crate::testing::grid(&usage.frame((110, 40), 0.0, &Keymap::default()))
                .rows()
                .join("\n")
        };
        let mut seen = shown(&usage);
        assert!(seen.contains("more lines · PgUp PgDn scroll"), "{seen}");
        for _ in 0..20 {
            usage.key(Key::PageDown, &keys);
            seen.push_str(&shown(&usage));
        }
        for text in ["more above", "Refresh quotas", "RECORDED CONSUMPTION"] {
            assert!(seen.contains(text), "{text}:\n{seen}");
        }
    }

    #[test]
    fn usage_route_cells_match_the_bun_oracle() {
        let names = fixture_names("usage-", ".json");
        let failures = names
            .iter()
            .filter_map(|name| replay(name))
            .collect::<Vec<_>>();
        assert!(
            failures.is_empty(),
            "{} of {} usage fixtures differ:\n{}",
            failures.len(),
            names.len(),
            failures.join("\n")
        );
    }

    fn dialog_option(usage: &Usage, label: &str, keymap: &Keymap) -> Key {
        let panel = usage.dialog_panel(usage.size.get(), keymap).unwrap();
        let row = panel
            .lines
            .iter()
            .position(|line| line.text.contains(label))
            .unwrap();
        Key::Click {
            col: panel.x + 6,
            row: panel.y + row,
        }
    }

    /// The screen cell of a Usage body cell under the page chrome.
    fn on_screen(click: Key, size: (usize, usize)) -> Key {
        let Key::Click { col, row } = click else {
            return click;
        };
        let row = (0..size.1)
            .find(|screen| crate::atelier::page_row(*screen, size, PAGE_SKIP) == Some(row))
            .unwrap();
        Key::Click { col, row }
    }

    #[test]
    fn mouse_leaves_the_route_and_drives_dialogs() {
        let keymap = Keymap::default();
        let (mut usage, _) = Usage::open();
        usage.table = true;
        usage.frame((110, 40), 0.0, &keymap);
        assert!(
            usage
                .key(Key::Click { col: 50, row: 20 }, &keymap)
                .is_some()
        );
        assert!(
            usage
                .key(Key::Click { col: 100, row: 1 }, &keymap)
                .is_none()
        );
        usage.key(Key::Right, &keymap);
        usage.key(Key::Right, &keymap);
        usage.frame((110, 40), 0.0, &keymap);
        usage.key(Key::Char('f'), &keymap);
        let top = usage.dialog_panel((110, 40), &keymap).unwrap().y;
        assert!(
            usage
                .key(
                    Key::Click {
                        col: 20,
                        row: top + 1
                    },
                    &keymap
                )
                .unwrap()
                .is_empty()
        );
        assert!(usage.dialog.is_some());
        assert!(
            usage
                .key(Key::Click { col: 100, row: 1 }, &keymap)
                .is_some()
        );
        assert!(usage.dialog.is_none());
        usage.key(Key::Char('f'), &keymap);
        let click = dialog_option(&usage, "Last 7 days", &keymap);
        let requests = usage.key(click, &keymap).unwrap();
        assert!(usage.dialog.is_none());
        assert_eq!(usage.range.label(), "Last 7 days");
        assert!(
            matches!(requests.as_slice(), [Request::Report { query, .. }] if query["from"].is_number())
        );
        usage.key(Key::Char('b'), &keymap);
        usage.frame((110, 40), 0.0, &keymap);
        let click = dialog_option(&usage, "Provider / profile / model", &keymap);
        let requests = usage.key(click, &keymap).unwrap();
        assert!(usage.dialog.is_none());
        assert!(
            matches!(requests.as_slice(), [Request::Report { query, .. }] if query["group"] == "provider-profile-model")
        );
        usage.key(Key::Char('b'), &keymap);
        assert!(
            usage
                .key(Key::Click { col: 0, row: 0 }, &keymap)
                .unwrap()
                .is_empty()
        );
        assert!(usage.dialog.is_none());
    }

    #[test]
    fn leader_shift_u_opens_usage_through_the_app() {
        use crate::{
            launch::Selection,
            session::{App, Modal},
        };
        let size = (110, 40);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        assert!(app.usage(Key::Ctrl('x'), size).is_none());
        assert!(matches!(app.modal, Modal::None));
        let requests = app.usage(Key::Char('U'), size).expect("⌃x ⇧u opens usage");
        let script: Value = serde_json::from_str(&fixture("usage-overview-110x40.json")).unwrap();
        let exchanges = script["exchanges"].as_array().unwrap();
        let mut used = vec![false; exchanges.len()];
        let Modal::Usage(usage) = &mut app.modal else {
            panic!("usage modal is not open");
        };
        serve("app", exchanges, &mut used, usage, requests);
        let actual = encode(&crate::view::frame(&app, size), (0, 0, 110, 40));
        if let Some(failure) = crate::testing::shell::check("screen-usage-overview-110x40", &actual)
        {
            panic!("{failure}");
        }
        let requests = app
            .usage(on_screen(Key::Click { col: 33, row: 4 }, size), size)
            .expect("a usage click stays in the route");
        assert!(matches!(
            requests.as_slice(),
            [Request::Report { query, .. }] if query["group"] == "model"
        ));
        assert!(matches!(&app.modal, Modal::Usage(usage) if VIEWS[usage.view] == "models"));
        assert!(app.usage(Key::Escape, size).is_none());
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn usage_text_dialogs_honor_prompt_submit_without_remapping_the_range_picker() {
        use crate::{launch::Selection, session::App, settings::Settings};
        let size = (110, 40);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(Settings::with(
            json!({"keybinds":{"dialog.prompt.submit":"f8"}}),
        ));
        app.usage(Key::Ctrl('x'), size);
        assert!(app.usage(Key::Char('U'), size).is_some());
        app.usage(Key::Right, size);
        app.usage(Key::Right, size);

        let submit = Key::Function(8, false);
        let frame_contains = |app: &App, text| {
            crate::view::frame(app, size)
                .lines
                .iter()
                .any(|line| line.text.contains(text))
        };
        app.usage(Key::Char('p'), size);
        for character in "openai".chars() {
            app.usage(Key::Char(character), size);
        }
        assert!(frame_contains(&app, "f8 confirm"));
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        assert!(frame_contains(&app, "f8 confirm"));
        let requests = app.usage(submit.clone(), size).unwrap();
        assert!(
            matches!(requests.as_slice(), [Request::Report { query, .. }] if query["providerID"] == "openai")
        );
        assert!(!frame_contains(&app, "f8 confirm"));

        app.usage(Key::Char('f'), size);
        app.usage(Key::Up, size);
        assert!(frame_contains(&app, "Custom UTC range"));
        assert!(app.usage(submit.clone(), size).unwrap().is_empty());
        assert!(frame_contains(&app, "Custom UTC range"));
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        assert!(frame_contains(&app, "Date range (UTC)"));
        assert!(frame_contains(&app, "f8 confirm"));
        for character in "2025-01-01..2025-01-03".chars() {
            app.usage(Key::Char(character), size);
        }
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        let requests = app.usage(submit, size).unwrap();
        assert!(
            matches!(requests.as_slice(), [Request::Report { query, .. }]
            if query["from"].as_i64() == Some(1_735_689_600_000)
                && query["to"].as_i64() == Some(1_735_862_400_000)
                && query["providerID"] == "openai")
        );
        assert!(!frame_contains(&app, "f8 confirm"));
    }

    #[test]
    fn usage_filter_and_date_prompts_confirm_with_their_own_leader_override() {
        use crate::{launch::Selection, session::App, settings::Settings};
        let size = (110, 40);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(Settings::with(
            json!({"keybinds":{"dialog.prompt.submit":"<leader>g"}}),
        ));
        app.usage(Key::Ctrl('x'), size);
        assert!(app.usage(Key::Char('U'), size).is_some());
        app.usage(Key::Right, size);
        app.usage(Key::Right, size);

        let confirm = |app: &mut App| {
            assert!(app.usage(Key::Ctrl('x'), size).unwrap().is_empty());
            app.usage(Key::Char('g'), size).unwrap()
        };
        app.usage(Key::Char('p'), size);
        assert!(
            crate::view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("⌃x g confirm"))
        );
        app.usage(Key::Paste("openai".into()), size);
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        assert!(app.usage(Key::Ctrl('x'), size).unwrap().is_empty());
        assert!(app.usage(Key::Char('r'), size).unwrap().is_empty());
        assert!(matches!(confirm(&mut app).as_slice(),
            [Request::Report { query, .. }] if query["providerID"] == "openai"));

        app.usage(Key::Char('f'), size);
        app.usage(Key::Up, size);
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        app.usage(Key::Paste("2025-01-01..2025-01-03".into()), size);
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        assert!(matches!(confirm(&mut app).as_slice(),
            [Request::Report { query, .. }] if query["providerID"] == "openai"
                && query["from"].as_i64() == Some(1_735_689_600_000)
                && query["to"].as_i64() == Some(1_735_862_400_000)));
    }

    #[test]
    fn usage_group_dialog_honors_shared_selection_bindings_and_mouse() {
        use crate::{
            launch::Selection,
            session::{App, Modal},
            settings::Settings,
        };
        let size = (110, 40);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(Settings::with(json!({"keybinds":{
            "dialog.select.next": "f8",
            "dialog.select.submit": "f9",
        }})));
        app.usage(Key::Ctrl('x'), size);
        assert!(app.usage(Key::Char('U'), size).is_some());
        app.usage(Key::Right, size);
        app.usage(Key::Right, size);

        crate::view::frame(&app, size);
        assert!(app.usage(Key::Char('b'), size).unwrap().is_empty());
        assert!(app.usage(Key::Down, size).unwrap().is_empty());
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        assert!(app.usage(Key::Function(8, false), size).unwrap().is_empty());
        assert!(
            matches!(app.usage(Key::Function(9, false), size).unwrap().as_slice(),
            [Request::Report { query, .. }] if query["group"] == "provider")
        );

        assert!(app.usage(Key::Char('b'), size).unwrap().is_empty());
        crate::view::frame(&app, size);
        let Modal::Usage(usage) = &app.modal else {
            panic!("expected Usage")
        };
        let click = on_screen(
            dialog_option(usage, "Model (recorded selection)", &app.keymap),
            size,
        );
        assert!(matches!(app.usage(click, size).unwrap().as_slice(),
            [Request::Report { query, .. }] if query["group"] == "model"));
    }

    #[test]
    fn usage_range_picker_honors_shared_selection_bindings_and_keeps_pointer_submit() {
        use crate::{
            launch::Selection,
            session::{App, Modal},
            settings::Settings,
        };
        let size = (110, 40);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(Settings::with(json!({"keybinds":{
            "dialog.select.next": "f8",
            "dialog.select.submit": "f9",
            "dialog.select.page_up": "f10",
        }})));
        app.usage(Key::Ctrl('x'), size);
        assert!(app.usage(Key::Char('U'), size).is_some());
        app.usage(Key::Right, size);
        app.usage(Key::Right, size);
        crate::view::frame(&app, size);

        app.usage(Key::Char('f'), size);
        assert!(app.usage(Key::Down, size).unwrap().is_empty());
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        assert!(app.usage(Key::Function(8, false), size).unwrap().is_empty());
        assert!(
            matches!(app.usage(Key::Function(9, false), size).unwrap().as_slice(),
            [Request::Report { query, .. }] if query["from"].is_number())
        );

        app.usage(Key::Char('f'), size);
        assert!(
            app.usage(Key::Function(10, false), size)
                .unwrap()
                .is_empty()
        );
        assert!(app.usage(Key::Function(9, false), size).unwrap().is_empty());
        assert!(
            crate::view::frame(&app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("Date range (UTC)"))
        );
        app.usage(Key::Escape, size);

        app.usage(Key::Char('f'), size);
        let Modal::Usage(usage) = &app.modal else {
            panic!("expected Usage")
        };
        let click = on_screen(
            dialog_option(usage, "All retained history", &app.keymap),
            size,
        );
        assert!(matches!(app.usage(click, size).unwrap().as_slice(),
            [Request::Report { query, .. }] if query["from"].is_null()));
    }

    #[test]
    fn usage_group_and_range_consume_only_their_mapped_leader_actions() {
        use crate::{
            launch::Selection,
            session::{App, Modal},
            settings::Settings,
        };
        let size = (110, 40);
        let mut app = App::new(
            Location {
                directory: "/repo".into(),
                workspace_id: None,
            },
            Selection::Home,
        );
        app.apply_settings(Settings::with(json!({"keybinds":{
            "dialog.select.next":"<leader>j",
            "dialog.select.submit":"<leader>g"
        }})));
        app.usage(Key::Ctrl('x'), size);
        assert!(app.usage(Key::Char('U'), size).is_some());
        app.usage(Key::Right, size);
        app.usage(Key::Right, size);

        let chord = |app: &mut App, key| {
            assert!(app.usage(Key::Ctrl('x'), size).unwrap().is_empty());
            app.usage(Key::Char(key), size).unwrap()
        };
        assert!(app.usage(Key::Char('b'), size).unwrap().is_empty());
        assert!(app.usage(Key::Down, size).unwrap().is_empty());
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        assert!(chord(&mut app, 'q').is_empty());
        assert!(chord(&mut app, 'j').is_empty());
        assert!(matches!(chord(&mut app, 'g').as_slice(),
            [Request::Report { query, .. }] if query["group"] == "provider"));

        assert!(app.usage(Key::Char('f'), size).unwrap().is_empty());
        assert!(app.usage(Key::Enter, size).unwrap().is_empty());
        assert!(chord(&mut app, 'j').is_empty());
        assert!(matches!(chord(&mut app, 'g').as_slice(),
            [Request::Report { query, .. }] if query["from"].is_number()));

        app.usage(Key::Char('f'), size);
        crate::view::frame(&app, size);
        let Modal::Usage(usage) = &app.modal else {
            panic!("expected Usage")
        };
        let click = on_screen(
            dialog_option(usage, "All retained history", &app.keymap),
            size,
        );
        app.usage(Key::Ctrl('x'), size);
        assert!(matches!(app.usage(click, size).unwrap().as_slice(),
            [Request::Report { query, .. }] if query["from"].is_null()));
    }

    #[test]
    fn javascript_number_formatting_rounds_like_the_bun_client() {
        assert_eq!(to_fixed(6.625, 2), "6.63");
        assert_eq!(to_fixed(48.125, 2), "48.13");
        assert_eq!(compact_number(3_514_811.0), "3.5M");
        assert_eq!(compact_number(413_654.0), "413.7K");
        assert_eq!(format_number(2_345_678.0), "2,345,678");
        assert_eq!(format_fraction(42.25, 1), "42.3");
        assert_eq!(money(1234.5), "$1,234.50");
        assert_eq!(iso(1_790_000_000_000.0), "2026-09-21T14:13:20.000Z");
    }

    #[test]
    fn usage_supports_today_and_four_week_presets_with_period_stepping() {
        let now = 1_790_000_000_000.0;
        let (mut usage, _) = Usage::open();
        usage.table = true;
        usage.now.set(now);
        usage.view = 2;

        let seven = usage.select_range(2);
        assert_eq!(usage.range.label(), "Last 7 days");
        let Some(Request::Report { query: q0, .. }) = seven.first() else {
            panic!("expected report request for Last 7 days");
        };
        let from0 = q0["from"].as_i64().unwrap();
        let to0 = q0["to"].as_i64().unwrap();
        assert_eq!(to0 - from0, (7.0 * DAY) as i64);

        let Some(Request::Report { query: q1, .. }) = usage.report_key(Key::Char('<')) else {
            panic!("expected report request when stepping backward");
        };
        assert_eq!(usage.period_offset, 1);
        assert_eq!(q1["from"].as_i64().unwrap(), from0 - (7.0 * DAY) as i64);
        assert_eq!(q1["to"].as_i64().unwrap(), to0 - (7.0 * DAY) as i64);
        assert!(usage.kicker().1.contains("−1 period"));

        let Some(Request::Report { query: q_back, .. }) = usage.report_key(Key::Char('>')) else {
            panic!("expected report request when stepping forward");
        };
        assert_eq!(usage.period_offset, 0);
        assert_eq!(q_back["from"].as_i64().unwrap(), from0);
        assert!(usage.report_key(Key::Char('>')).is_none());

        let today = usage.select_range(1);
        assert_eq!(usage.range.label(), "Today");
        let Some(Request::Report { query: q_day, .. }) = today.first() else {
            panic!("expected report request for Today");
        };
        assert_eq!(
            q_day["to"].as_i64().unwrap() - q_day["from"].as_i64().unwrap(),
            DAY as i64
        );

        let four_weeks = usage.select_range(3);
        assert_eq!(usage.range.label(), "Last 4 weeks");
        let Some(Request::Report { query: q_4w, .. }) = four_weeks.first() else {
            panic!("expected report request for Last 4 weeks");
        };
        assert_eq!(
            q_4w["to"].as_i64().unwrap() - q_4w["from"].as_i64().unwrap(),
            (28.0 * DAY) as i64
        );

        let _ = usage.report_key(Key::Char('<'));
        assert_eq!(usage.period_offset, 1);
        let _ = usage.select_range(0);
        assert_eq!(usage.range.label(), "All retained history");
        assert_eq!(usage.period_offset, 0);
        assert!(usage.report_key(Key::Char('<')).is_none());
    }

    #[test]
    fn a_partly_reported_cache_read_keeps_its_lower_bound_in_the_total_row() {
        let name = "usage-overview-160x40";
        let mut script: Value = serde_json::from_str(&fixture(&format!("{name}.json"))).unwrap();
        let summary = &mut script["exchanges"][0]["response"]["data"]["summary"];
        summary["cacheReadReported"] = json!(false);
        summary["cacheWriteReported"] = json!(false);
        summary["tokens"]["cache"]["write"] = json!(0);
        let now = number(&script["now"]);
        let exchanges = script["exchanges"].as_array().unwrap();
        let mut used = vec![false; exchanges.len()];
        let (mut usage, requests) = Usage::open();
        usage.table = true;
        serve(name, exchanges, &mut used, &mut usage, requests);
        let frame = usage.frame((160, 40), now, &Keymap::default());
        let rows = crate::testing::grid(&frame).rows();
        let total = rows
            .iter()
            .find(|row| row.contains("Total") && !row.contains("Total spend"))
            .unwrap();
        assert!(total.contains("\u{2265}987,654/—"), "{total}");
    }

    fn report_reads(requests: impl IntoIterator<Item = Request>) -> Vec<Request> {
        requests
            .into_iter()
            .filter(|request| matches!(request, Request::Report { .. } | Request::Stats { .. }))
            .collect()
    }

    fn ready_again(usage: &Usage, request: Request) -> Response {
        Response {
            request,
            result: Ok(json!({"status":"ready","breakdown":usage.report.report.clone()})),
        }
    }

    #[test]
    fn an_open_report_follows_usage_events_and_keeps_the_view() {
        let (mut usage, _) = rendered("usage-daily-160x40");
        usage.filters[0] = Some("anthropic".into());
        let filtered = usage.load_report().unwrap();
        let mut response = ready_again(&usage, filtered);
        response.result.as_mut().unwrap()["breakdown"]["marker"] = json!(1);
        usage.apply(response);
        usage.report_key(Key::Down);
        usage.report_scroll.set(1);
        let selected = usage.selected.clone();
        assert!(selected.is_some());
        let query = usage.report_query(usage.view);

        let mut reads = report_reads(usage.event("session.usage.updated"));
        assert_eq!(reads.len(), 1, "an open report must follow usage events");
        let read = reads.pop().unwrap();
        assert_eq!(read.payload()["breakdown"], query);
        assert_eq!(usage.selected, selected);
        assert_eq!(usage.report_scroll.get(), 1);
        let frame = usage.frame((160, 40), usage.now(), &Keymap::default());
        row_of(
            &crate::testing::grid(&frame).rows(),
            "Updating · showing the last totals",
        );

        let mut response = ready_again(&usage, read);
        response.result.as_mut().unwrap()["breakdown"]["marker"] = json!(2);
        usage.apply(response);
        assert_eq!(usage.report.report.as_ref().unwrap()["marker"], 2);
        assert_eq!(usage.selected, selected);
        assert_eq!(usage.filters[0].as_deref(), Some("anthropic"));

        usage.select_view(0);
        assert!(report_reads(usage.event("session.usage.updated")).is_empty());
    }

    #[test]
    fn events_during_a_report_read_cause_exactly_one_more_read_after_it() {
        let (mut usage, _) = rendered("usage-daily-160x40");
        let read = usage.load_report().unwrap();
        for _ in 0..3 {
            assert!(report_reads(usage.event("session.usage.updated")).is_empty());
        }
        let response = ready_again(&usage, read);
        let mut follow = report_reads(usage.apply(response));
        assert_eq!(
            follow.len(),
            1,
            "events that arrive during a read must be read after it"
        );
        for _ in 0..3 {
            assert!(report_reads(usage.event("session.usage.updated")).is_empty());
        }
        let response = ready_again(&usage, follow.pop().unwrap());
        assert!(report_reads(usage.apply(response)).is_empty());
    }

    #[test]
    fn an_event_between_statistics_pages_is_read_after_the_last_page() {
        let (mut usage, _) = Usage::open();
        usage.table = true;
        let stats = VIEWS.iter().position(|name| *name == "stats").unwrap();
        let request = report_reads(usage.select_view(stats)).pop().unwrap();
        let mut page = report_reads(usage.apply(Response {
            request,
            result: Ok(json!({
                "status":"ready", "revision":"r1", "daily":{"rows":[{"key":"a"}],"nextOffset":1},
                "monthly":{"rows":[]}, "breakdown":{"rowCount":1}
            })),
        }));
        assert_eq!(page.len(), 1);
        assert!(report_reads(usage.event("session.usage.updated")).is_empty());
        let follow = report_reads(usage.apply(Response {
            request: page.pop().unwrap(),
            result: Ok(json!({"status":"ready", "revision":"r1", "daily":{"rows":[{"key":"b"}]}})),
        }));
        assert_eq!(
            follow.len(),
            1,
            "an event between pages must be read after the last page"
        );
    }

    #[test]
    fn grok_model_identity_avoids_repeated_provider_prefix() {
        assert_eq!(
            model_identity(&json!({"providerID":"grok","id":"grok-4.7","variant":"medium"})),
            "Grok 4.7 · selected effort medium"
        );
        assert_eq!(
            model_identity(&json!({"providerID":"grok","id":"grok-4.20","profile":"work"})),
            "Grok 4.20 · profile work"
        );
        assert_eq!(
            model_identity(&json!({"providerID":"openai","id":"gpt-5.5","variant":"high"})),
            "openai/gpt-5.5 · selected effort high"
        );
    }

    #[test]
    fn a_rebuilding_dashboard_says_so_in_the_words_of_the_machine() {
        let (mut usage, _) = Usage::open();
        let request = usage.refresh(true, false).unwrap();
        usage.apply(Response {
            request,
            result: Ok(
                json!({"status":"preparing","notice":"Usage is being rebuilt. Nothing was lost."}),
            ),
        });
        let frame = usage.frame((160, 40), usage.now(), &Keymap::default());
        row_of(
            &crate::testing::grid(&frame).rows(),
            "Usage is being rebuilt. Nothing was lost.",
        );
    }

    #[test]
    fn a_preparing_report_is_asked_again_until_it_is_ready() {
        let preparing = || -> io::Result<Value> { Ok(json!({"status":"preparing"})) };
        let (mut usage, _) = Usage::open();
        usage.table = true;
        let stats = VIEWS.iter().position(|name| *name == "stats").unwrap();
        let request = report_reads(usage.select_view(stats)).pop().unwrap();
        let again = report_reads(usage.apply(Response {
            request,
            result: preparing(),
        }));
        assert_eq!(again.len(), 1, "preparing statistics must be asked again");

        let (mut usage, _) = rendered("usage-daily-160x40");
        let mut read = usage.load_report().unwrap();
        for attempt in 0..40 {
            let mut again = report_reads(usage.apply(Response {
                request: read,
                result: preparing(),
            }));
            assert_eq!(
                again.len(),
                1,
                "preparing was given up after {attempt} reads"
            );
            assert!(!usage.report.failed);
            read = again.pop().unwrap();
        }
        let response = ready_again(&usage, read);
        usage.apply(response);
        assert!(!usage.report.preparing && !usage.report.loading);
    }

    #[compio::test]
    async fn an_automatic_report_read_is_spaced_and_never_sent_once_usage_is_closed() {
        let (mut usage, _) = rendered("usage-daily-160x40");
        let asked = usage.load_report().unwrap();
        let Request::Report { wait, .. } = &asked else {
            panic!("the daily view reads a report");
        };
        assert!(wait.time.is_zero());
        let response = ready_again(&usage, asked);
        usage.apply(response);

        let read = report_reads(usage.event("session.usage.updated"))
            .pop()
            .unwrap();
        let Request::Report { wait, .. } = &read else {
            panic!("the daily view reads a report");
        };
        assert!(wait.time > Duration::from_secs(1) && wait.time <= REPORT_SPACING);
        assert!(usage.owns(&Response {
            request: read,
            result: Err(io::Error::other("unread")),
        }));

        let request = usage.load_report().unwrap();
        let response = ready_again(&usage, request);
        usage.apply(response);
        let read = report_reads(usage.event("session.usage.updated"))
            .pop()
            .unwrap();
        drop(usage);
        assert!(!due(&read).await);
    }

    #[test]
    fn prompt_rows_read_as_the_asked_text_or_their_number_never_the_id() {
        let mut usage = Usage::open().0;
        usage.hold(
            Some("ses_a"),
            &[json!({"type":"user","id":"msg_one","text":"Fix the build"})],
        );
        let mut rows = [
            json!({"label":"msg_one","dimensions":{"anchor":{"sessionID":"ses_a","inputID":"msg_one"}}}),
            json!({"label":"msg_two","dimensions":{"anchor":{"sessionID":"ses_b","inputID":"msg_two"}}}),
            json!({"label":"Unattributed","dimensions":{}}),
        ];
        usage.name_prompts(&mut rows);
        let labels = rows.map(|row| row["label"].as_str().unwrap().to_owned());
        assert_eq!(labels, ["Fix the build", "Prompt 2", "Unattributed"]);
    }
}
