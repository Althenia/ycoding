use crate::style::{Attribute, Color, ContentStyle};
use crate::{
    dialog::{FOCUSED, FOCUSED_TEXT, PANEL, Panel, Select, SelectOption},
    keymap::{DIALOG_PROMPT_SUBMIT, Keymap, SelectAction},
    terminal::{Editor, Frame, Ink, Key, Line, cell_width},
    wire,
};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    io,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;
use ycoding_client::usage::{Coverage, coverage};
use ycoding_client::{Client, Location, Scope};

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

const CHROME: Color = rgb(0x0f, 0x11, 0x15);
const BACKGROUND: Color = rgb(0x15, 0x18, 0x1d);
const OFFSET: Color = rgb(0x1d, 0x21, 0x28);
const PLAIN: Color = rgb(0xff, 0xff, 0xff);
const TEXT: Color = rgb(0xf2, 0xf4, 0xf7);
const SUBDUED: Color = rgb(0x98, 0xa2, 0xb3);
const BORDER: Color = rgb(0x3b, 0x42, 0x4d);
const LABEL: Color = rgb(0x6f, 0x78, 0x85);
const INFO: Color = rgb(0x79, 0xb8, 0xff);
const INFO_SUBDUED: Color = rgb(0x5d, 0x8e, 0xc2);
const SUCCESS: Color = rgb(0x67, 0xd7, 0xa4);
const SUCCESS_SUBDUED: Color = rgb(0x4f, 0xa8, 0x84);
const WARNING: Color = rgb(0xf0, 0xbe, 0x62);
const WARNING_SUBDUED: Color = rgb(0xb4, 0x8f, 0x4a);
const ERROR: Color = rgb(0xef, 0x7d, 0x84);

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
const RANGES: [&str; 4] = [
    "All retained history",
    "Last 7 days",
    "Last 30 days",
    "Custom UTC range",
];
const RANGE_ERROR: &str = "Enter valid From..To UTC dates (YYYY-MM-DD..YYYY-MM-DD).";
const PAGE_SIZE: usize = 100;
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
const EVENTS: [&str; 6] = [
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
    },
    Stats {
        token: u64,
        query: Value,
        offset: Option<u64>,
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
        }
    }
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
}

#[derive(Clone, Copy)]
enum Tag {
    Header,
    Details,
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
    detail_scroll: Cell<usize>,
    detail_viewport: Cell<usize>,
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
            detail_scroll: Cell::new(0),
            detail_viewport: Cell::new(0),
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

enum Range {
    All,
    Last(usize),
    Custom { from: f64, to: f64, label: String },
}

impl Range {
    fn index(&self) -> usize {
        match self {
            Self::All => 0,
            Self::Last(7) => 1,
            Self::Last(_) => 2,
            Self::Custom { .. } => 3,
        }
    }

    fn label(&self) -> String {
        match self {
            Self::All => RANGES[0].into(),
            Self::Last(days) => format!("Last {days} days"),
            Self::Custom { label, .. } => label.clone(),
        }
    }

    fn bounds(&self, now: f64) -> Option<(f64, f64)> {
        match self {
            Self::All => None,
            Self::Last(days) => {
                let tomorrow = (now / DAY).floor() * DAY + DAY;
                Some((tomorrow - *days as f64 * DAY, tomorrow))
            }
            Self::Custom { from, to, .. } => Some((*from, *to)),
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
}

pub(crate) struct Usage {
    view: usize,
    summary: Option<Value>,
    live: Option<Value>,
    live_as_of: f64,
    snapshots: Vec<Value>,
    forecast: Option<Value>,
    refreshing: bool,
    summary_loading: bool,
    preparing: bool,
    backfilling: bool,
    quota_preparing: bool,
    quota_error: Option<String>,
    failed: bool,
    live_failed: bool,
    loading: bool,
    queued: bool,
    dashboard_token: u64,
    overview_sort: (Sort, bool),
    details: bool,
    scroll: Cell<usize>,
    sorting: Option<(usize, Sort, bool)>,
    page: Option<(usize, usize)>,
    grouping: Option<(usize, &'static str)>,
    filters: [Option<String>; 4],
    range: Range,
    range_error: Option<String>,
    dialog: Option<Dialog>,
    dialog_leader: Option<Instant>,
    selected: Option<String>,
    report: Report,
    report_token: u64,
    report_scroll: Cell<usize>,
    paging: Option<Paging>,
    incidents: Option<Incidents>,
    serial: u64,
    hits: RefCell<Vec<(usize, usize, usize, Click)>>,
    size: Cell<(usize, usize)>,
    now: Cell<f64>,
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
    let name = VIEWS[view];
    name[..1].to_uppercase() + &name[1..]
}

impl Usage {
    pub(crate) fn open() -> (Self, Vec<Request>) {
        let mut usage = Self {
            view: 0,
            summary: None,
            live: None,
            live_as_of: -1.0,
            snapshots: Vec::new(),
            forecast: None,
            refreshing: true,
            summary_loading: true,
            preparing: false,
            backfilling: false,
            quota_preparing: false,
            quota_error: None,
            failed: false,
            live_failed: false,
            loading: false,
            queued: false,
            dashboard_token: 0,
            overview_sort: (Sort::Cost, false),
            details: false,
            scroll: Cell::new(0),
            sorting: None,
            page: None,
            grouping: None,
            filters: Default::default(),
            range: Range::All,
            range_error: None,
            dialog: None,
            dialog_leader: None,
            selected: None,
            report: Report::default(),
            report_token: 0,
            report_scroll: Cell::new(0),
            paging: None,
            incidents: None,
            serial: 0,
            hits: RefCell::new(Vec::new()),
            size: Cell::new((0, 0)),
            now: Cell::new(0.0),
        };
        let request = usage.refresh(false, false);
        (usage, request.into_iter().collect())
    }

    fn refresh(&mut self, force: bool, quiet: bool) -> Option<Request> {
        if quiet && self.loading {
            self.queued = true;
            return None;
        }
        self.loading = true;
        self.dashboard_token += 1;
        if !quiet {
            self.refreshing = true;
            self.summary_loading = true;
            self.failed = false;
        }
        Some(Request::Dashboard {
            token: self.dashboard_token * 2 + u64::from(quiet),
            refresh: force,
        })
    }

    pub(crate) fn event(&mut self, kind: &str) -> Option<Request> {
        EVENTS
            .contains(&kind)
            .then(|| self.refresh(false, true))
            .flatten()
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
        let bounds = if stats {
            let (from, today) = stats_start(self.now());
            Some((from, today + DAY))
        } else {
            self.range.bounds(self.now())
        };
        if let Some((from, to)) = bounds {
            query["from"] = json!(from as i64);
            query["to"] = json!(to as i64);
        }
        query
    }

    fn load_report(&mut self) -> Option<Request> {
        let view = self.report_view().filter(|_| self.reports_mounted())?;
        let query = self.report_query(view);
        let key = json!([VIEWS[view], query]).to_string();
        self.report_token += 1;
        if self.report.key == key && self.report.report.is_some() {
            self.report.loading = true;
            self.report.failed = false;
            self.report.stale = true;
            self.report.preparing = false;
        } else {
            self.report = Report {
                key,
                loading: true,
                ..Report::default()
            };
            self.selected = None;
        }
        self.paging = None;
        if VIEWS[view] == "stats" {
            return Some(Request::Stats {
                token: self.report_token,
                query,
                offset: None,
            });
        }
        Some(Request::Report {
            token: self.report_token,
            query,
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
                if std::mem::take(&mut self.queued) {
                    return self.refresh(false, true).into_iter().collect();
                }
                Vec::new()
            }
            Request::Report { token, .. } => {
                if token == self.report_token {
                    self.settle_report(response.result);
                }
                Vec::new()
            }
            Request::Stats {
                token,
                query,
                offset,
            } => {
                if token != self.report_token {
                    return Vec::new();
                }
                self.settle_stats(query, offset.is_none(), response.result)
                    .into_iter()
                    .collect()
            }
            Request::Incidents { token, .. } => self.settle_incidents(token, response.result),
            Request::Recent { token, .. } => {
                if let Some(state) = &mut self.incidents
                    && state.detail_token == token
                {
                    state.recent = match response.result {
                        Ok(value) => Load::Ready(value["items"].clone()),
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
        first: bool,
        result: io::Result<Value>,
    ) -> Option<Request> {
        let info = match result {
            Ok(info) if info["status"] == "preparing" => {
                self.report_preparing();
                return None;
            }
            Ok(info) if info["status"] == "ready" && info["daily"].is_object() => info,
            _ => {
                self.report_failed();
                return None;
            }
        };
        let daily = &info["daily"];
        let rows = daily["rows"].as_array().cloned().unwrap_or_default();
        if first {
            if !info["monthly"].is_object() || !info["breakdown"].is_object() {
                self.report_failed();
                return None;
            }
            self.paging = Some(Paging {
                head: daily.clone(),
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
            if info["revision"] != paging.revision {
                self.report_preparing();
                return None;
            }
            paging.rows.extend(rows);
        }
        if let Some(offset) = daily["nextOffset"].as_u64() {
            return Some(Request::Stats {
                token: self.report_token,
                query,
                offset: Some(offset),
            });
        }
        let paging = self.paging.take()?;
        let mut report = paging.head;
        report["rows"] = Value::Array(paging.rows);
        if let Some(object) = report.as_object_mut() {
            object.remove("nextOffset");
        }
        self.settle_report(Ok(json!({"status": "ready", "breakdown": report})));
        self.report.stats = Some((paging.favorite, paging.sessions));
        None
    }

    fn report_preparing(&mut self) {
        self.paging = None;
        self.report = Report {
            key: std::mem::take(&mut self.report.key),
            preparing: true,
            ..Report::default()
        };
        self.selected = None;
    }

    fn report_failed(&mut self) {
        self.paging = None;
        self.report.loading = false;
        self.report.failed = true;
        self.report.stale = self.report.report.is_some();
        self.report.preparing = false;
    }

    fn settle_dashboard(&mut self, quiet: bool, result: io::Result<Value>) {
        let info = match result {
            Ok(info) => info,
            Err(_) => {
                if quiet {
                    self.live_failed = true;
                } else {
                    self.preparing = false;
                    self.backfilling = false;
                    self.quota_preparing = false;
                    self.quota_error = None;
                    self.summary_loading = false;
                    self.refreshing = false;
                    self.failed = true;
                }
                return;
            }
        };
        if info["status"] == "preparing" {
            if quiet && self.summary.is_some() {
                return;
            }
            self.backfilling = false;
            self.snapshots.clear();
            self.summary = None;
            self.forecast = None;
            self.quota_preparing = false;
            self.quota_error = None;
            self.preparing = true;
            return;
        }
        self.preparing = false;
        self.summary_loading = false;
        self.live_failed = false;
        if info["status"] != "ready" {
            self.backfilling = false;
            self.snapshots.clear();
            self.summary = None;
            self.forecast = None;
            self.quota_preparing = false;
            self.quota_error = None;
            self.refreshing = false;
            self.failed = true;
            return;
        }
        self.failed = false;
        self.summary = Some(info["summary"].clone());
        self.backfilling = info["backfilling"] == true;
        self.quota_error = None;
        let as_of = info["live"]["asOf"].as_f64().unwrap_or(0.0);
        if as_of >= self.live_as_of {
            self.live_as_of = as_of;
            self.live = Some(info["live"].clone());
        }
        self.refreshing = false;
        let quota = &info["quota"];
        self.snapshots.clear();
        self.forecast = None;
        self.quota_preparing = quota["status"] == "preparing";
        if quota["status"] == "error" {
            self.quota_error = Some(wire::field(quota, "message").unwrap_or("").to_owned());
        } else if quota["status"] == "ready" {
            self.snapshots = quota["providers"].as_array().cloned().unwrap_or_default();
            self.forecast = Some(quota["forecast"].clone());
        }
    }

    fn settle_report(&mut self, result: io::Result<Value>) {
        let report = match result {
            Ok(info) if info["status"] == "preparing" => {
                self.report_preparing();
                return;
            }
            Ok(info) if info["status"] == "ready" && info["breakdown"].is_object() => {
                info["breakdown"].clone()
            }
            _ => {
                self.report_failed();
                return;
            }
        };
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
            key if self.incidents.is_some() => requests.extend(self.incident_key(key)),
            key if self.table_view().is_some() => requests.extend(self.report_key(key)),
            key if self.report_view().is_none() => self.simple_key(key),
            _ => {}
        }
        Some(requests)
    }

    fn click(&mut self, col: usize, row: usize, keymap: &Keymap) -> Option<Vec<Request>> {
        if let Some(panel) = self.dialog_panel(self.size.get(), keymap) {
            return Some(self.dialog_click(panel, col, row));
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
        }
    }

    fn dialog_click(&mut self, panel: Panel, col: usize, row: usize) -> Vec<Request> {
        let inside = (panel.x..panel.x + panel.width).contains(&col)
            && (panel.y..panel.y + panel.lines.len()).contains(&row);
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
                let list = crate::dialog::View::new(&options, &select.filter.text(), &[]);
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

    fn select_view(&mut self, view: usize) -> Vec<Request> {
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
            self.sorting = None;
            self.page = None;
            self.grouping = None;
            self.filters = Default::default();
            self.range = Range::All;
            self.range_error = None;
            self.selected = None;
            self.report = Report::default();
            self.paging = None;
        }
        requests.extend(self.load_report());
        requests
    }

    fn simple_key(&mut self, key: Key) {
        let content = self.simple_rows().0.len();
        let viewport = self.simple_viewport();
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
        let page = self.report_viewport().0.max(1);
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
                self.open_details();
                None
            }
            Key::Char('f') => {
                self.dialog = Some(Dialog::Range(self.range.index()));
                None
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
            Dialog::Group(mut select) => {
                let options = self.group_options();
                let list = crate::dialog::View::new(&options, &select.filter.text(), &[]);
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
        [Range::All, Range::Last(7), Range::Last(30)]
            .into_iter()
            .nth(selected)
            .map(|range| self.change_range(range))
            .unwrap_or_default()
    }

    fn change_range(&mut self, range: Range) -> Vec<Request> {
        if let Some(state) = &mut self.incidents {
            state.range = range;
            state.range_error = None;
            state.offset = 0;
            return self.load_incidents(true);
        }
        let Some(view) = self.table_view() else {
            return Vec::new();
        };
        self.range = range;
        self.range_error = None;
        self.page = Some((view, 0));
        self.load_report().into_iter().collect()
    }

    fn select_group(&mut self, index: usize) -> Vec<Request> {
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
                status: false,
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
        let list = crate::dialog::View::new(&options, "", &[]);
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

    fn next_serial(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }

    fn load_incidents(&mut self, force: bool) -> Vec<Request> {
        let now = self.now();
        let token = self.next_serial();
        let Some(state) = &mut self.incidents else {
            return Vec::new();
        };
        let mut query = json!({"group": state.group, "offset": state.offset, "limit": PAGE_SIZE});
        if let Some((from, to)) = state.range.bounds(now) {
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
        let detail = self.next_serial();
        let clear = self.next_serial();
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
            Ok(report) if report["rows"].is_array() => report,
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
        let page = state.detail_viewport.get().max(1);
        let scroll = state.detail_scroll.get();
        let offset = state.offset;
        let next = state.next_offset();
        let range = state.range.index();
        match key {
            Key::PageUp => state.detail_scroll.set(scroll.saturating_sub(page)),
            Key::PageDown => state.detail_scroll.set(scroll + page),
            Key::Char('[') => return self.incident_page(offset.saturating_sub(PAGE_SIZE)),
            Key::Char(']') => {
                return next
                    .map(|next| self.incident_page(next))
                    .unwrap_or_default();
            }
            Key::Char('b') => self.open_group(),
            Key::Char('f') => self.dialog = Some(Dialog::Range(range)),
            Key::Ctrl('r') => return self.reload_incidents(),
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
        let token = self.next_serial();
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
        if !state.confirming {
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
        let title = match dialog {
            Dialog::Group(select) => {
                let options = self.group_options();
                let list = crate::dialog::View::new(&options, &select.filter.text(), &[]);
                let title = if self.incidents.is_some() {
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
            Dialog::Range(_) => "Usage range",
            Dialog::Filter(field, _) => FILTERS[*field].2,
            Dialog::Custom(_) => "Date range (UTC)",
        };
        rows.push(vec![
            (3, bold(title, TEXT), None),
            (panel.saturating_sub(7), span("esc", SUBDUED), None),
        ]);
        let search = || {
            vec![
                (6, span("S", FOCUSED_TEXT), Some(FOCUSED)),
                (7, span("earch", SUBDUED), None),
            ]
        };
        let mut cursor = None;
        let option = |rows: &mut Vec<Vec<(usize, Span, Option<Color>)>>,
                      title: &str,
                      active: bool,
                      current: bool| {
            let fg = if active {
                FOCUSED_TEXT
            } else if current {
                INFO
            } else {
                TEXT
            };
            let mut row = vec![(6, styled(title, fg, active), None)];
            if current {
                row.push((3, span("●", fg), None));
            }
            if active {
                row.push((0, span("", fg), Some(FOCUSED)));
            }
            rows.push(row);
        };
        match dialog {
            Dialog::Range(selected) => {
                let (_, first, visible) = Self::range_panel_window(size, *selected);
                for (index, label) in RANGES.iter().enumerate().skip(first).take(visible) {
                    option(
                        &mut rows,
                        label,
                        index == *selected,
                        index == self.range.index(),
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
                        span("From is inclusive; To is exclusive.", PLAIN),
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
                    rows.push(vec![(6, span(&value.text(), TEXT), None)]);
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
            Dialog::Group(_) | Dialog::Details { .. } => {}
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

    pub(crate) fn frame(&self, size: (usize, usize), now: f64, keymap: &Keymap) -> Frame {
        self.size.set(size);
        self.now.set(now);
        self.hits.borrow_mut().clear();
        let (width, height) = size;
        let mut canvas = Canvas::new(width, height);
        if width == 0 || height == 0 {
            return canvas.frame();
        }
        for y in 0..height.min(3) {
            canvas.fill(y, CHROME);
        }
        canvas.draw(3, 1, width, &[span("▌▐", SUCCESS), span(" Usage", PLAIN)]);
        let actions = "r refresh  escape back";
        canvas.draw(
            width.saturating_sub(3 + cell_width(actions)),
            1,
            width,
            &[span(actions, INFO)],
        );
        let right = width.saturating_sub(3);
        self.hit(
            1,
            right.saturating_sub(22),
            right.saturating_sub(13),
            Click::Refresh,
        );
        self.hit(1, right.saturating_sub(11), right, Click::Back);
        let (footer, footer_lines) = self.footer(width);
        let footer_top = height.saturating_sub(footer.max(3));
        for y in 3..footer_top {
            canvas.fill(y, BACKGROUND);
        }
        for y in footer_top..height {
            canvas.fill(y, CHROME);
        }
        for (y, line) in footer_lines.iter().enumerate() {
            canvas.place(footer_top + (footer.max(3) - footer) / 2 + y, line);
        }
        self.navigation(&mut canvas);
        let mut top = 6;
        if self.backfilling && VIEWS[self.view] != "incidents" {
            canvas.draw(
                3,
                top,
                width - 3,
                &[span("Loading older usage. Totals are partial.", WARNING)],
            );
            top += 1;
        }
        let bottom = footer_top.max(top);
        if self.report_view().is_none() {
            self.draw_simple(&mut canvas, top, bottom);
        } else if self.table_view().is_some() {
            self.draw_report(&mut canvas, top, bottom);
        } else if self.incidents.is_some() {
            self.draw_incidents(&mut canvas, top, bottom, height);
        } else {
            self.draw_stats(&mut canvas, top, bottom);
        }
        let mut frame = canvas.frame();
        if let Some(panel) = self.dialog_panel(size, keymap) {
            crate::dialog::overlay(&mut frame, panel);
        }
        frame
    }

    fn footer(&self, width: usize) -> (usize, Vec<Vec<Glyph>>) {
        let left = match VIEWS[self.view] {
            "incidents" => "Retained model incidents · backend-wide",
            _ if self.report_view().is_some() => "Retained analytics · not a bill",
            "overview" => "Backend analytics · retained request history",
            _ => "Provider-reported quota windows",
        };
        let right = format!(
            "←→/Tab views · ↑↓ {} · r refresh · escape back",
            if self.report_view().is_some() {
                "select"
            } else {
                "scroll"
            }
        );
        let rows = flex_row(
            &[
                glyphs(&[span(left, SUBDUED)]),
                glyphs(&[span(&right, SUBDUED)]),
            ],
            1,
            width.saturating_sub(6),
        )
        .0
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
        let mut x = 3;
        for (index, view) in (start..VIEWS.len().min(start + count)).enumerate() {
            if index > 0 {
                canvas.draw(x, 4, canvas.width - 3, &[span("│", BORDER)]);
                x += 1;
            }
            let label = view_label(view);
            let offset = NAV_CELL.saturating_sub(label.len()) / 2;
            let style = if view == self.view {
                bold(&label, INFO)
            } else {
                span(&label, SUBDUED)
            };
            canvas.draw(
                x + offset,
                4,
                (x + NAV_CELL).min(canvas.width - 3),
                &[style],
            );
            self.hit(4, x, x + NAV_CELL, Click::View(view));
            x += NAV_CELL;
        }
    }

    fn simple_viewport(&self) -> usize {
        let (width, height) = self.size.get();
        let mut top = 6;
        if self.backfilling {
            top += 1;
        }
        height
            .saturating_sub(self.footer(width).0.max(3))
            .saturating_sub(top)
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

    fn draw_simple(&self, canvas: &mut Canvas, top: usize, bottom: usize) {
        let (rows, tags) = self.simple_rows();
        let viewport = bottom - top;
        let scroll = self.scroll.get().min(rows.len().saturating_sub(viewport));
        for (index, row) in rows.iter().skip(scroll).take(viewport).enumerate() {
            let mut line = vec![Glyph::blank(); 3];
            line.extend(row.iter().cloned());
            line.truncate(canvas.width - 3);
            canvas.place(top + index, &line);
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
                Tag::Header => {
                    let name = overview_name(canvas.width);
                    let mut x = 3;
                    for (index, (sort, width)) in [
                        (Sort::Key, name + 1),
                        (Sort::Steps, 7),
                        (Sort::Input, 11),
                        (Sort::Output, 14),
                        (Sort::Reasoning, 10),
                        (Sort::CacheRead, 17),
                        (Sort::Cost, 16),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let width = width + usize::from(index > 0);
                        self.hit(y, x, x + width, Click::Key(Key::Char(sort.bind())));
                        x += width;
                    }
                }
            }
        }
        if rows.len() > viewport && viewport > 0 {
            let column = canvas.width - 4;
            for y in top..bottom {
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
        let overview = self.view == 0;
        if self.view <= 1 && self.preparing {
            blocks.push(Block::text(&[span("Preparing usage...", WARNING)]));
        }
        if overview && !self.preparing && self.summary_loading && self.summary.is_some() {
            blocks.push(Block::text(&[span(
                "Refreshing YCoding backend usage · showing previous data",
                WARNING,
            )]));
        }
        if overview && self.failed && self.summary.is_some() {
            blocks.push(Block::text(&[span(
                "YCoding backend usage refresh failed · showing stale data",
                ERROR,
            )]));
        }
        if self.view == 1 && self.failed {
            blocks.push(Block::text(&[span(
                "Some provider usage could not be refreshed.",
                WARNING,
            )]));
        }
        let width = self.size.get().0;
        if overview && let Some(live) = &self.live {
            self.live_blocks(live, width, &mut blocks);
        }
        if overview && let Some(summary) = &self.summary {
            self.overview_blocks(summary, width, &mut blocks);
        }
        if self.view == 1 {
            self.quota_blocks(width.saturating_sub(7).max(1), &mut blocks);
        }
        if overview && self.summary.is_none() {
            let text = if self.failed {
                "YCoding backend usage could not be loaded."
            } else if self.preparing {
                "Preparing usage..."
            } else if self.summary_loading {
                "Loading YCoding backend usage..."
            } else {
                "No retained usage is reported across the YCoding backend."
            };
            blocks.push(Block::text(&[span(text, SUBDUED)]));
        }
        let mut rows = Vec::new();
        let mut tags = Vec::new();
        for block in blocks {
            block.layout(measure, draw, &mut rows, &mut tags);
        }
        rows.push(Vec::new());
        (rows, tags)
    }

    fn live_blocks(&self, live: &Value, width: usize, blocks: &mut Vec<Block>) {
        let rule = "─".repeat(width.saturating_sub(6).clamp(1, 96));
        blocks.push(Block::Blank);
        blocks.push(Block::text(&[span("LIVE · YCODING BACKEND", SUBDUED)]));
        blocks.push(Block::text(&[span(&rule, BORDER)]));
        if self.live_failed {
            blocks.push(Block::text(&[span(
                "Live updates paused · refresh to resume",
                WARNING,
            )]));
        }
        let active = number(&live["active"]);
        let mut line = vec![
            span(
                &format!("{} active", format_number(active)),
                if active > 0.0 { SUCCESS } else { SUBDUED },
            ),
            span(" · ", SUBDUED),
            span(
                &format!("{} streaming", format_number(number(&live["streaming"]))),
                PLAIN,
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
        let keep = width.saturating_sub(20).clamp(1, 60);
        let points = &history[history.len().saturating_sub(keep)..];
        if points
            .iter()
            .any(|point| point["outputTokensPerSecond"].is_number())
        {
            let values = points
                .iter()
                .map(|point| number(&point["outputTokensPerSecond"]))
                .collect::<Vec<_>>();
            line.push(span(&format!(" {}", speed_trend(&values)), SUBDUED));
        }
        blocks.push(Block::text(&line));
        for entry in live["models"].as_array().into_iter().flatten() {
            let rate = entry["outputTokensPerSecond"]
                .as_f64()
                .map(|rate| format!(" · {}", tokens_per_second(rate)))
                .unwrap_or_default();
            let text = format!(
                "  {} · {} active · {} streaming{rate}",
                model_identity(&entry["model"]),
                js_number(number(&entry["active"])),
                js_number(number(&entry["streaming"])),
            );
            blocks.push(Block::text(&[span(
                &truncate(&text, width.saturating_sub(6).max(1)),
                SUBDUED,
            )]));
        }
    }

    fn overview_blocks(&self, summary: &Value, width: usize, blocks: &mut Vec<Block>) {
        let mut items = vec![OverviewItem::summary(summary)];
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
        items.extend(models);
        let name = overview_name(width);
        let fits = width.saturating_sub(7).max(1) >= 20 + OVERVIEW_RESERVED;
        blocks.push(Block::Blank);
        blocks.push(Block::text(&[span(
            "RETAINED MODEL BREAKDOWN · YCODING BACKEND",
            SUBDUED,
        )]));
        blocks.push(Block::text(&[span(
            &"─".repeat(width.saturating_sub(6).clamp(1, 96)),
            BORDER,
        )]));
        if fits {
            let columns = [
                (Sort::Key, "MODEL", name + 1),
                (Sort::Steps, "STEPS", 7),
                (Sort::Input, "INPUT", 11),
                (Sort::Output, "OUTPUT", 14),
                (Sort::Reasoning, "REASONING", 10),
                (Sort::CacheRead, "CACHE R/W", 17),
                (Sort::Cost, "COST", 16),
            ];
            let mut header = String::new();
            for (index, (key, label, width)) in columns.into_iter().enumerate() {
                let mut column = String::new();
                if index > 0 {
                    column.push('\u{a0}');
                    column.push_str(&pad_start(label, width - 1));
                } else {
                    column.push_str(&pad_end(label, width - 1));
                }
                column.push(if key == sort {
                    if ascending { '▲' } else { '▼' }
                } else {
                    '\u{a0}'
                });
                header.extend(column.chars().take(width + usize::from(index > 0)));
            }
            blocks.push(Block::Tagged(
                Tag::Header,
                glyphs(&[span(&header, SUBDUED)]),
            ));
        }
        for (index, item) in items.iter().enumerate() {
            let identity = if index == 0 { "Total" } else { &item.model };
            let color = if index == 0 { INFO } else { TEXT };
            if !fits {
                blocks.push(Block::Blank);
                let spent = if item.spent.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", item.spent)
                };
                blocks.push(Block::text(&[span(
                    &format!(
                        "{identity} · {} in · {} out{spent}",
                        item.input, item.output
                    ),
                    color,
                )]));
                blocks.push(Block::text(&[span(
                    &format!(
                        " steps {} · reasoning {} · cache {}/{}",
                        item.steps, item.reasoning, item.cache_read, item.cache_write
                    ),
                    SUBDUED,
                )]));
                continue;
            }
            blocks.push(Block::text(&[
                span(&pad_end(&truncate(identity, name), name), color),
                span(" ", PLAIN),
                span(&pad_start(&item.steps, 7), PLAIN),
                span(" ", PLAIN),
                span(&pad_start(&item.input, 11), SUCCESS),
                span(" ", PLAIN),
                span(&pad_start(&item.output, 14), WARNING_SUBDUED),
                span(" ", PLAIN),
                span(&pad_start(&item.reasoning, 10), LABEL),
                span(" ", PLAIN),
                span(
                    &pad_start(&format!("{}/{}", item.cache_read, item.cache_write), 17),
                    INFO,
                ),
                span(" ", PLAIN),
                span(&pad_start(&item.spent, 16), SUCCESS_SUBDUED),
            ]));
        }
    }

    fn quota_blocks(&self, width: usize, blocks: &mut Vec<Block>) {
        let now = self.now();
        let link = if self.details {
            "Hide details · d"
        } else {
            "Details · d"
        };
        blocks.push(Block::Tagged(Tag::Details, glyphs(&[span(link, INFO)])));
        let forecast = if self.failed {
            None
        } else {
            self.forecast.as_ref()
        };
        let quotas = forecast.and_then(|forecast| forecast["quotas"].as_array());
        if !self.quota_preparing && self.quota_error.is_none() && quotas.is_none() {
            blocks.push(Block::text(&[span("Quota forecasts unavailable", SUBDUED)]));
        }
        let as_of = forecast.and_then(|forecast| forecast["asOf"].as_f64());
        let snapshots = visible_snapshots(&self.snapshots);
        for &snapshot in &snapshots {
            self.quota_section(snapshot, quotas, as_of.unwrap_or(now), blocks);
        }
        if let Some(message) = &self.quota_error {
            blocks.push(Block::text(&[span(message, ERROR)]));
        } else if self.quota_preparing {
            blocks.push(Block::text(&[span(
                "Preparing recorded consumption...",
                SUBDUED,
            )]));
        } else {
            self.recorded(
                forecast.and_then(|forecast| forecast["localRates"].as_array()),
                width,
                blocks,
            );
        }
        if self.quota_error.is_none() && snapshots.is_empty() {
            let text = if self.quota_preparing {
                "Preparing provider quotas..."
            } else if self.refreshing {
                "Loading provider quotas..."
            } else if self.failed {
                "Provider quotas could not be loaded."
            } else {
                "No provider quotas are reported."
            };
            blocks.push(Block::text(&[span(text, SUBDUED)]));
        }
    }

    fn quota_section(
        &self,
        snapshot: &Value,
        quotas: Option<&Vec<Value>>,
        as_of: f64,
        blocks: &mut Vec<Block>,
    ) {
        let now = self.now();
        let status = wire::field(snapshot, "status").unwrap_or("");
        let fresh = if matches!(status, "available" | "stale") {
            freshness(snapshot, now)
        } else {
            status.to_owned()
        };
        let profile = wire::field(snapshot, "profile")
            .map(|profile| format!(" · {profile}"))
            .unwrap_or_default();
        blocks.push(Block::text(&[span(
            &format!(
                "{}{profile} · {fresh}",
                wire::field(snapshot, "label").unwrap_or("")
            ),
            INFO,
        )]));
        if self.details {
            blocks.push(Block::text(&[span(
                &format!(
                    " Source {} · Stability {}",
                    humanize(wire::field(snapshot, "source").unwrap_or("")),
                    humanize(wire::field(snapshot, "stability").unwrap_or(""))
                ),
                SUBDUED,
            )]));
        }
        let windows = snapshot["windows"].as_array().map_or(&[][..], |v| v);
        let mut previous: Option<&Value> = None;
        for window in windows {
            let group = &window["group"];
            if group.is_string() && previous.is_none_or(|previous| previous["group"] != *group) {
                blocks.push(Block::text(&[span(
                    &format!(" {}", group.as_str().unwrap_or("")),
                    LABEL,
                )]));
            }
            previous = Some(window);
            let ratio = quota_ratio(window);
            let reset = window["resetAt"].as_f64();
            let deadline = relative_deadline(reset, now);
            let color = match ratio {
                Some(ratio) if ratio >= 90.0 => ERROR,
                Some(ratio) if ratio >= 70.0 => WARNING,
                _ => SUCCESS,
            };
            let bar = ratio
                .and_then(progress_bar)
                .map(|bar| format!("{bar} "))
                .unwrap_or_default();
            let deadline = deadline
                .map(|text| format!(" · {text}"))
                .unwrap_or_default();
            blocks.push(Block::text(&[
                span(
                    &format!(" {} ", wire::field(window, "label").unwrap_or("")),
                    PLAIN,
                ),
                span(&bar, color),
                span(&format!("{}{deadline}", window_value(window)), PLAIN),
            ]));
            let matching = quotas.and_then(|quotas| {
                ycoding_client::quota::dashboard_forecast(&self.snapshots, quotas, snapshot, window)
            });
            match matching {
                Some(quota) if self.details => {
                    for line in forecast_lines(quota, now, as_of) {
                        blocks.push(Block::text(&[span(&line, SUBDUED)]));
                    }
                }
                Some(quota) => {
                    let (text, tone) = forecast_summary(quota, now, as_of);
                    let mut line = vec![span(&text, tone)];
                    if quota["pace"].is_object() {
                        let (pace, tone) = pace_summary(&quota["pace"], now, as_of);
                        line.push(span(&format!(" · Pace: {pace}"), tone));
                    }
                    blocks.push(Block::text(&line));
                }
                None => {
                    let reason = if self.failed {
                        "lookup failed"
                    } else if quotas.is_none() {
                        "Not loaded"
                    } else {
                        "No matching quota observation"
                    };
                    blocks.push(Block::text(&[span(
                        &format!("Forecast unavailable · {reason}"),
                        SUBDUED,
                    )]));
                }
            }
            blocks.push(Block::Blank);
        }
        if let Some(message) = wire::field(snapshot, "message") {
            blocks.push(Block::text(&[span(&format!(" {message}"), SUBDUED)]));
        } else if windows.is_empty() {
            blocks.push(Block::text(&[span(
                " Quota information is not reported.",
                SUBDUED,
            )]));
        }
        blocks.push(Block::Blank);
    }

    fn recorded(&self, rates: Option<&Vec<Value>>, width: usize, blocks: &mut Vec<Block>) {
        blocks.push(Block::text(&[span("Recorded consumption · Backend", INFO)]));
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
                blocks.push(Block::text(&[span(&row.0, SUBDUED)]));
                let mut line = vec![span(&measures, SUBDUED)];
                line.extend(tail);
                blocks.push(Block::text(&line));
            } else {
                let mut line = vec![span(
                    &format!("{}{measures}", pad_end(&row.0, identity.max(0) as usize)),
                    SUBDUED,
                )];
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

    fn report_viewport(&self) -> (usize, bool) {
        let (width, height) = self.size.get();
        let narrow = width.saturating_sub(6) < 144;
        let mut top = 6 + usize::from(self.backfilling);
        let bottom = height.saturating_sub(self.footer(width).0.max(3));
        if self.range_error.is_some() {
            top += 1;
        }
        if self.report.preparing {
            top += 1;
        }
        if self.report.loading && self.report.report.is_some() {
            top += 1;
        }
        if self.report.failed {
            top += 1;
        }
        let fixed = 5
            + usize::from(!narrow)
            + usize::from(self.table_view().map(|view| self.group_of(view)) == Some("task"))
            + self.scope_lines(width).len()
            + self.sort_rows(width).len();
        let rows = bottom.saturating_sub(top + fixed).max(1);
        (if narrow { rows / 2 } else { rows }, narrow)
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
        let text = format!(
            "Scope: All sessions · Range: {} · Sort: {} {} · {page}",
            self.range.label(),
            sort.label(),
            if ascending { "ascending" } else { "descending" }
        );
        wrap(
            &glyphs(&[span(&text, SUBDUED)]),
            width.saturating_sub(6).max(1),
        )
    }

    fn draw_report(&self, canvas: &mut Canvas, top: usize, bottom: usize) {
        let Some(view) = self.table_view() else {
            return;
        };
        let width = canvas.width;
        let inner = width.saturating_sub(6).max(1);
        let narrow = inner < 144;
        let mut y = top;
        let line = |canvas: &mut Canvas, y: &mut usize, spans: &[Span]| {
            for row in wrap(&glyphs(spans), inner) {
                if *y < bottom {
                    let mut cells = vec![Glyph::blank(); 3];
                    cells.extend(row);
                    canvas.place(*y, &cells);
                }
                *y += 1;
            }
        };
        if let Some(error) = &self.range_error {
            line(canvas, &mut y, &[span(error, ERROR)]);
        }
        if self.report.preparing {
            line(canvas, &mut y, &[span("Preparing usage...", WARNING)]);
        }
        if self.report.loading && self.report.report.is_some() {
            line(
                canvas,
                &mut y,
                &[span("Refreshing · showing previous data", WARNING)],
            );
        }
        if self.report.failed {
            let text = if self.report.stale {
                "Refresh failed · showing stale data"
            } else {
                "Usage report could not be loaded."
            };
            line(canvas, &mut y, &[span(text, ERROR)]);
        }
        if self.report.report.is_none() && self.report.loading {
            line(canvas, &mut y, &[span("Loading usage...", SUBDUED)]);
        }
        let Some(report) = &self.report.report else {
            return;
        };
        let group = self.group_of(view);
        let (sort, ascending) = self.sort_of(view);
        line(
            canvas,
            &mut y,
            &[bold(
                &format!(
                    "{} · All sessions · Group {group}{}",
                    view_label(view),
                    self.filters[3]
                        .as_ref()
                        .map(|effort| format!(" · selected effort {effort}"))
                        .unwrap_or_default()
                ),
                TEXT,
            )],
        );
        if !narrow {
            line(
                canvas,
                &mut y,
                &[span(
                    "b group · p provider · l profile · m model · e selected effort",
                    SUBDUED,
                )],
            );
        }
        if group == "task" {
            line(
                canvas,
                &mut y,
                &[span(
                    "Inclusive task rows overlap; do not add them for a family total.",
                    SUBDUED,
                )],
            );
        }
        line(canvas, &mut y, &[span(&"─".repeat(inner.min(96)), BORDER)]);
        let date = matches!(VIEWS[view], "daily" | "hourly" | "monthly");
        let heading = if date { "DATE" } else { "NAME" };
        let indicator = if ascending { "▲" } else { "▼" };
        let geometry = Geometry::new(width);
        if narrow {
            let current = match sort {
                Sort::Key => heading.to_owned(),
                Sort::Tokens => "TOTAL".into(),
                Sort::CacheRead => "CACHE READ".into(),
                Sort::CacheWrite => "CACHE WRITE".into(),
                other => other.wire().to_uppercase(),
            };
            line(
                canvas,
                &mut y,
                &[span(
                    &format!("{heading} · STEPS / TOTAL TOKENS / COST · {current} {indicator}"),
                    SUBDUED,
                )],
            );
        } else {
            let mut columns = vec![
                (Some(Sort::Key), heading, geometry.name),
                (Some(Sort::Steps), "STEPS", 7),
                (Some(Sort::Input), "INPUT", 8),
                (Some(Sort::Output), "OUTPUT", 8),
                (Some(Sort::Reasoning), "REASON", 8),
                (Some(Sort::CacheRead), "CACHE READ", 11),
                (Some(Sort::CacheWrite), "CACHE WRITE", 11),
                (Some(Sort::Tokens), "TOTAL", 9),
                (Some(Sort::Cost), "COST", 14),
            ];
            if geometry.timing {
                for label in [
                    "FIRST P50",
                    "FIRST P95",
                    "TOTAL P50",
                    "TOTAL P95",
                    "MEAN TOK/S",
                    "AGG TOK/S",
                    "ERR RATE",
                ] {
                    columns.push((None, label, 11));
                }
            }
            let mut header = String::new();
            let mut x = 3;
            for (index, (key, label, width)) in columns.into_iter().enumerate() {
                if let Some(key) = key {
                    let span = width + usize::from(index > 0);
                    self.hit(y, x, x + span, Click::Key(Key::Char(key.bind())));
                }
                x += width + usize::from(index > 0);
                if index > 0 {
                    header.push('\u{a0}');
                }
                let label = match key {
                    Some(key) if key == sort => format!("{label} {indicator}"),
                    _ => label.to_owned(),
                };
                header.push_str(&if key == Some(Sort::Key) {
                    pad_end(&label, width)
                } else {
                    pad_start(&label, width)
                });
            }
            line(canvas, &mut y, &[span(&header, PLAIN)]);
        }
        let footer_lines = 2 + self.scope_lines(width).len() + self.sort_rows(width).len();
        let area_bottom = bottom.saturating_sub(footer_lines).max(y + 1);
        let rows = report["rows"].as_array().map_or(&[][..], |v| v);
        let per = if narrow { 2 } else { 1 };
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
        for (index, row) in rows.iter().enumerate() {
            let chosen = selected == Some(index);
            let label = report_label(row, group);
            let mark = if chosen { ">" } else { " " };
            let name_color = if chosen { INFO } else { TEXT };
            let lines = if narrow {
                let mut second = vec![span(
                    &format!("  {} steps", format_number(number(&row["logical"]))),
                    PLAIN,
                )];
                let tokens = token_total(row, compact_number);
                if !tokens.is_empty() {
                    second.push(span(" · ", SUBDUED));
                    second.push(span(&format!("{tokens} tokens"), INFO));
                } else if let Some(note) = coverage(row).and_then(Coverage::note) {
                    second.push(span(" · ", SUBDUED));
                    second.push(span(&note, SUBDUED));
                }
                let cost = table_cost(row);
                if !cost.is_empty() {
                    second.push(span(" · ", SUBDUED));
                    second.push(span(&cost, SUCCESS));
                }
                vec![
                    vec![styled(
                        &format!(
                            "{mark} {}",
                            truncate(&label, inner.saturating_sub(2).max(1))
                        ),
                        name_color,
                        chosen,
                    )],
                    second,
                ]
            } else {
                let tokens = &row["tokens"];
                let token = |value: &Value| token_subtotal(row, value, compact_number);
                let mut cells = vec![
                    styled(
                        &pad_end(
                            &format!("{mark} {}", truncate(&label, geometry.name - 2)),
                            geometry.name,
                        ),
                        name_color,
                        chosen,
                    ),
                    styled(" ", PLAIN, chosen),
                    styled(
                        &pad_start(&compact_number(number(&row["logical"])), 7),
                        PLAIN,
                        chosen,
                    ),
                    styled(" ", PLAIN, chosen),
                    styled(&pad_start(&token(&tokens["input"]), 8), SUCCESS, chosen),
                    styled(" ", PLAIN, chosen),
                    styled(
                        &pad_start(&token(&tokens["output"]), 8),
                        WARNING_SUBDUED,
                        chosen,
                    ),
                    styled(" ", PLAIN, chosen),
                    styled(&pad_start(&token(&tokens["reasoning"]), 8), LABEL, chosen),
                    styled(" ", PLAIN, chosen),
                    styled(
                        &pad_start(&cache_read(row, compact_number), 11),
                        INFO,
                        chosen,
                    ),
                    styled(" ", PLAIN, chosen),
                    styled(
                        &pad_start(&token(&tokens["cache"]["write"]), 11),
                        INFO_SUBDUED,
                        chosen,
                    ),
                    styled(" ", PLAIN, chosen),
                    styled(
                        &pad_start(&token_total(row, compact_number), 9),
                        TEXT,
                        chosen,
                    ),
                    styled(" ", PLAIN, chosen),
                    styled(&pad_start(&table_cost(row), 14), SUCCESS_SUBDUED, chosen),
                ];
                if geometry.timing {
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
                    for value in [
                        latency("firstOutputP50Ms"),
                        latency("firstOutputP95Ms"),
                        latency("totalP50Ms"),
                        latency("totalP95Ms"),
                        rate("meanTokensPerSecond"),
                        rate("outputTokensPerSecond"),
                        error_rate(row),
                    ] {
                        cells.push(styled(" ", PLAIN, chosen));
                        cells.push(styled(&pad_start(&value, 11), SUBDUED, chosen));
                    }
                }
                vec![cells]
            };
            for (offset, spans) in lines.iter().enumerate() {
                let Some(target) = (index * per + offset)
                    .checked_sub(scroll)
                    .filter(|line| *line < viewport)
                    .map(|line| y + line)
                else {
                    continue;
                };
                if chosen {
                    canvas.fill_span(3, width - 3, target, OFFSET);
                }
                if let Some(key) = wire::field(row, "key") {
                    self.hit(target, 3, width - 3, Click::Row(key.to_owned()));
                }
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
        let mut y = area_bottom;
        let total = &report["total"];
        let tokens = token_total(total, format_number);
        let mut parts = vec![
            "Total".to_owned(),
            format!("{} steps", format_number(number(&total["logical"]))),
        ];
        if !tokens.is_empty() {
            parts.push(format!("{tokens} tokens"));
        }
        parts.extend(coverage(total).and_then(Coverage::note));
        let cost = cost_label(total);
        if !cost.is_empty() {
            parts.push(cost);
        }
        line(canvas, &mut y, &[bold(&parts.join(" · "), PLAIN)]);
        let legend = if narrow {
            "b group · p provider · l profile · m model · e effort · retained analytics"
        } else {
            LEGEND
        };
        line(canvas, &mut y, &[span(&truncate(legend, inner), SUBDUED)]);
        for row in self.scope_lines(width) {
            if y < bottom {
                let mut cells = vec![Glyph::blank(); 3];
                cells.extend(row);
                canvas.place(y, &cells);
            }
            y += 1;
        }
        let (rows, places) = self.sort_items(width);
        for (item, (left, size)) in places.into_iter().enumerate() {
            let key = match item {
                0 => 'd',
                2 => 't',
                4 => 'c',
                6 => 'f',
                8 => '[',
                10 => ']',
                _ => continue,
            };
            self.hit(y, 3 + left, 3 + left + size, Click::Key(Key::Char(key)));
        }
        for row in rows {
            if y < bottom {
                let mut cells = vec![Glyph::blank(); 3];
                cells.extend(row);
                canvas.place(y, &cells);
            }
            y += 1;
        }
    }

    fn sort_rows(&self, width: usize) -> Vec<Vec<Glyph>> {
        self.sort_items(width).0
    }

    fn sort_items(&self, width: usize) -> (Vec<Vec<Glyph>>, Vec<(usize, usize)>) {
        let (Some(view), Some(report)) = (self.table_view(), &self.report.report) else {
            return (Vec::new(), Vec::new());
        };
        let next = if report["nextOffset"].is_number() {
            TEXT
        } else {
            SUBDUED
        };
        let previous = if self.offset_of(view) > 0 {
            TEXT
        } else {
            SUBDUED
        };
        let items = [
            span("d date/name", SUBDUED),
            span(" · ", SUBDUED),
            span("t tokens", SUBDUED),
            span(" · ", SUBDUED),
            span("c cost", SUBDUED),
            span(" · ", SUBDUED),
            span("f range", SUBDUED),
            span(" · Enter details", SUBDUED),
            span("[ previous ]", previous),
            span(" ", PLAIN),
            span("[ next ]", next),
        ]
        .iter()
        .map(|item| glyphs(std::slice::from_ref(item)))
        .collect::<Vec<_>>();
        flex_row(&items, 8, width.saturating_sub(6))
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
        let line = |canvas: &mut Canvas, y: &mut usize, cells: Vec<Glyph>| {
            for row in wrap(&cells, inner) {
                if *y < bottom {
                    let mut line = vec![Glyph::blank(); 3];
                    line.extend(row);
                    canvas.place(*y, &line);
                }
                *y += 1;
            }
        };
        line(
            canvas,
            &mut y,
            glyphs(&[bold(&format!("Activity graph · last {weeks} weeks"), INFO)]),
        );
        if self.report.preparing {
            line(
                canvas,
                &mut y,
                glyphs(&[span("Preparing usage...", WARNING)]),
            );
        }
        if self.report.loading && self.report.report.is_none() {
            line(
                canvas,
                &mut y,
                glyphs(&[span("Loading daily usage...", SUBDUED)]),
            );
        }
        if self.report.failed {
            let text = if self.report.stale {
                "Refresh failed · showing stale data"
            } else {
                "Activity graph could not be loaded."
            };
            line(canvas, &mut y, glyphs(&[span(text, ERROR)]));
        }
        let Some(report) = &self.report.report else {
            return;
        };
        let rows = report["rows"].as_array().map_or(&[][..], |rows| rows);
        let by_day = |day: &str| {
            rows.iter()
                .rev()
                .find(|row| wire::field(row, "key").is_some_and(|key| key.get(..10) == Some(day)))
        };
        let (start, today) = stats_start(self.now());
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
        y += 1;
        line(
            canvas,
            &mut y,
            glyphs(&[span(&format!("    {months}"), SUBDUED)]),
        );
        for (index, label) in WEEKDAYS.iter().enumerate() {
            let mut spans = vec![span(&format!("{label} "), SUBDUED)];
            for week in 0..weeks {
                let time = graph + (week * 7 + index) as f64 * DAY;
                spans.push(if time > today {
                    span(&" ".repeat(cell), PALETTE[0])
                } else {
                    span(&"█".repeat(cell), PALETTE[level(by_day(&iso(time)[..10]))])
                });
            }
            line(canvas, &mut y, glyphs(&spans));
        }
        let mut legend = vec![span("Less ", SUBDUED)];
        for color in PALETTE {
            legend.push(span(&format!("{} ", "█".repeat(cell)), color));
        }
        legend.push(span("More · shade = tokens per UTC day", SUBDUED));
        line(canvas, &mut y, glyphs(&legend));
        y += 1;
        line(canvas, &mut y, glyphs(&[bold("Stats", INFO)]));
        y += 2;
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
        let total = &report["total"];
        let columns = [
            [
                (
                    "Favorite model",
                    favorite.unwrap_or("No usage yet".into()),
                    SUCCESS,
                ),
                ("Sessions", format_number(sessions), INFO),
                ("Current streak", day_count(current), INFO),
                (
                    "Active days",
                    format!(
                        "{}/{}",
                        format_number(active.iter().filter(|value| **value).count() as f64),
                        format_number(days as f64)
                    ),
                    INFO,
                ),
            ],
            [
                (
                    "Total tokens",
                    if coverage(total) == Some(Coverage::Unreported) {
                        "No measurements".into()
                    } else {
                        token_total(total, compact_number)
                    },
                    INFO,
                ),
                ("Total cost", table_cost(total), WARNING),
                ("Longest streak", day_count(longest), INFO),
                ("Busiest day", busiest, INFO),
            ],
        ];
        let half = inner / 2;
        let mut height = 0;
        for (column, stats) in columns.iter().enumerate() {
            let mut at = y;
            for (label, value, color) in stats {
                let cells = glyphs(&[span(&format!("{label}: "), SUBDUED), span(value, *color)]);
                for row in wrap(&cells, half.max(1)) {
                    if at < bottom {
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
        let inner = width.saturating_sub(6).max(1);
        let mut y = top;
        let line = |canvas: &mut Canvas, y: &mut usize, cells: Vec<Glyph>| {
            for row in wrap(&cells, inner) {
                if *y < bottom {
                    let mut line = vec![Glyph::blank(); 3];
                    line.extend(row);
                    canvas.place(*y, &line);
                }
                *y += 1;
            }
        };
        if let Some(error) = &state.range_error {
            line(canvas, &mut y, glyphs(&[span(error, ERROR)]));
        }
        if state.report.loading && state.report.report.is_some() {
            line(
                canvas,
                &mut y,
                glyphs(&[span("Refreshing · showing previous data", WARNING)]),
            );
        }
        if state.report.failed {
            let text = if state.report.stale {
                "Refresh failed · showing stale data · ctrl+r retry"
            } else {
                "Incident report could not be loaded. ctrl+r retry"
            };
            line(canvas, &mut y, glyphs(&[span(text, ERROR)]));
        }
        if state.report.report.is_none() && state.report.loading {
            line(
                canvas,
                &mut y,
                glyphs(&[span("Loading incidents...", SUBDUED)]),
            );
        }
        let Some(report) = &state.report.report else {
            return;
        };
        let group = state.group;
        line(
            canvas,
            &mut y,
            glyphs(&[bold(
                &format!("Incidents · All sessions · Group {group}"),
                TEXT,
            )]),
        );
        line(
            canvas,
            &mut y,
            glyphs(&[span(
                "b group · f range · ctrl+r refresh · ctrl+d clear guidance · [ ] page",
                SUBDUED,
            )]),
        );
        let rule = || glyphs(&[span(&"─".repeat(inner.min(96)), BORDER)]);
        line(canvas, &mut y, rule());
        let rows = state.rows();
        let count = |value: &Value| format_number(number(value));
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
                &format!(
                    "Scope: All sessions · Range: {} · {page}",
                    state.range.label()
                ),
                SUBDUED,
            )]),
            inner,
        );
        let previous = if state.offset > 0 { TEXT } else { SUBDUED };
        let next = if state.next_offset().is_some() {
            TEXT
        } else {
            SUBDUED
        };
        let (pager, places) = flex_row(
            &[
                glyphs(&[span("b group · f range · ctrl+r refresh", SUBDUED)]),
                glyphs(&[span("[ previous ]", previous)]),
                glyphs(&[span(" ", PLAIN)]),
                glyphs(&[span("[ next ]", next)]),
            ],
            1,
            inner,
        );
        let footer = 1 + scope.len() + pager.len();
        if rows.is_empty() {
            line(
                canvas,
                &mut y,
                glyphs(&[span("No incidents recorded in this range.", SUBDUED)]),
            );
        } else {
            let available = inner;
            let name = available.saturating_sub(50).max(22);
            let fits = available >= 72;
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
                        SUBDUED,
                    )]),
                );
            }
            let per = if fits { 1 } else { 2 };
            let viewport = (rows.len() * per).min((height.saturating_sub(22) / 2).max(3));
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
                let mark = if chosen { ">" } else { " " };
                let lines = if fits {
                    vec![vec![
                        styled(
                            &pad_end(&format!("{mark} {}", truncate(&label, name - 2)), name),
                            if chosen { INFO } else { TEXT },
                            chosen,
                        ),
                        styled(" ", PLAIN, chosen),
                        styled(
                            &pad_start(&count(&row["fallbacks"]), 10),
                            WARNING_SUBDUED,
                            chosen,
                        ),
                        styled(" ", PLAIN, chosen),
                        styled(&pad_start(&count(&row["escalated"]), 10), INFO, chosen),
                        styled(" ", PLAIN, chosen),
                        styled(&pad_start(&count(&row["rejected"]), 10), ERROR, chosen),
                        styled(" ", PLAIN, chosen),
                        styled(&pad_start(&utc(number(&row["last"])), 16), SUBDUED, chosen),
                    ]]
                } else {
                    vec![
                        vec![styled(
                            &format!(
                                "{mark} {}",
                                truncate(&label, inner.saturating_sub(2).max(1))
                            ),
                            if chosen { INFO } else { TEXT },
                            chosen,
                        )],
                        vec![span(
                            &format!(
                                "  {} fallbacks · {} escalated · {} rejected · last {}",
                                count(&row["fallbacks"]),
                                count(&row["escalated"]),
                                count(&row["rejected"]),
                                utc(number(&row["last"]))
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
                        .filter(|target| *target < bottom)
                    else {
                        continue;
                    };
                    if chosen {
                        canvas.fill_span(3, width - 3, target, OFFSET);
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
            y += viewport;
            line(canvas, &mut y, rule());
            let detail_bottom = bottom.saturating_sub(footer).max(y + 4);
            let detail = self.incident_detail(state, inner);
            let room = detail_bottom - y;
            let scroll = state
                .detail_scroll
                .get()
                .min(detail.len().saturating_sub(room));
            state.detail_scroll.set(scroll);
            state.detail_viewport.set(room);
            for (index, row) in detail.into_iter().skip(scroll).take(room).enumerate() {
                if y + index < bottom {
                    let mut cells = vec![Glyph::blank(); 3];
                    cells.extend(row);
                    canvas.place(y + index, &cells);
                }
            }
            y = detail_bottom;
        }
        line(
            canvas,
            &mut y,
            glyphs(&[span(
                &truncate(
                    "Counts are exact retained incidents · LAST and recent times are UTC · FALLBACKS model fallbacks · ESCALATED/REJECTED guardrail reviews",
                    inner,
                ),
                SUBDUED,
            )]),
        );
        for row in scope {
            line(canvas, &mut y, row);
        }
        for (item, (left, size)) in places.into_iter().enumerate() {
            let key = match item {
                1 => '[',
                3 => ']',
                _ => continue,
            };
            self.hit(y, 3 + left, 3 + left + size, Click::Key(Key::Char(key)));
        }
        for row in pager {
            if y < bottom {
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
        let mut lines: Vec<Vec<Glyph>> = Vec::new();
        let mut push = |spans: &[Span]| lines.extend(wrap(&glyphs(spans), inner));
        push(&[bold(&incident_label(row, state.group), INFO)]);
        push(&[span("Guidance", LABEL)]);
        match &state.guidance {
            Load::Loading => push(&[span("Loading guidance...", SUBDUED)]),
            Load::Failed => push(&[span("Guidance could not be loaded · ctrl+r retry", ERROR)]),
            Load::Ready(guidance) => {
                match wire::field(guidance, "text") {
                    Some(text) => push(&[span(text, PLAIN)]),
                    None => push(&[span("No guidance for this model", SUBDUED)]),
                }
                if let Some(cleared) = guidance["clearedAt"].as_f64() {
                    push(&[span(&format!("Cleared {} UTC", utc(cleared)), SUBDUED)]);
                }
                if guidance["enabled"] == false {
                    push(&[span(
                        "Guidance disabled · this Location's capabilities turn model guidance off",
                        WARNING,
                    )]);
                }
            }
        }
        if state.confirming {
            push(&[span(
                &format!(
                    "Press ctrl+d again to clear guidance for {}/{}",
                    wire::field(row, "providerID").unwrap_or(""),
                    wire::field(row, "modelID").unwrap_or("")
                ),
                WARNING,
            )]);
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
        let items = match &state.recent {
            Load::Ready(items) => items.as_array().map(Vec::as_slice),
            _ => None,
        };
        let count = items
            .map(|items| format!(" · {}", items.len()))
            .unwrap_or_default();
        push(&[span(&format!("Recent incidents{count}"), LABEL)]);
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
                &glyphs(&[span(&truncate(&incident_line(item), inner), TEXT)]),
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
            &[span("Page Up/Page Down scroll · Escape close", SUBDUED)],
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

const OVERVIEW_RESERVED: usize = 7 + 11 + 14 + 10 + 17 + 16 + 6;
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const PALETTE: [Color; 5] = [
    rgb(0x15, 0x18, 0x1d),
    rgb(0x00, 0x30, 0x0f),
    rgb(0x29, 0x63, 0x36),
    rgb(0x53, 0x9c, 0x61),
    rgb(0x7f, 0xd8, 0x8f),
];

fn overview_name(width: usize) -> usize {
    width
        .saturating_sub(7)
        .max(1)
        .saturating_sub(OVERVIEW_RESERVED)
        .max(20)
}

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

fn incident_line(item: &Value) -> String {
    let kind = match wire::field(item, "kind") {
        Some("fallback") => "fallback",
        Some("guardrail-escalated") => "escalated",
        Some("guardrail-rejected") => "rejected",
        _ => "",
    };
    let mut parts = vec![
        utc(number(&item["time"])),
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
            PLAIN,
        ),
        (
            format!(
                "Helpers {} · continued {} · fallback {}",
                format_number(number(&row["helpers"])),
                format_number(number(&row["continued"])),
                format_number(number(&row["fallback"]))
            ),
            PLAIN,
        ),
    ];
    let usage = coverage(row);
    if let Some(note) = usage.and_then(Coverage::note) {
        lines.push((note, SUBDUED));
    }
    if usage != Some(Coverage::Unreported) {
        let token = |value: &Value| token_subtotal(row, value, format_number);
        let read = cache_read(row, format_number);
        let write = token(&tokens["cache"]["write"]);
        lines.extend([
            (
                format!(
                    "Input {} · Output (excluding reported reasoning) {}",
                    token(&tokens["input"]),
                    token(&tokens["output"])
                ),
                PLAIN,
            ),
            (
                format!("Reported reasoning {}", token(&tokens["reasoning"])),
                PLAIN,
            ),
            (
                if read.is_empty() {
                    format!("Cache write {write}")
                } else {
                    format!("Cache read {read} · write {write}")
                },
                PLAIN,
            ),
        ]);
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
    lines.extend(optional.into_iter().flatten().map(|line| (line, PLAIN)));
    lines.extend(
        measured_speed_lines(speed)
            .into_iter()
            .map(|line| (line, SUBDUED)),
    );
    let coverage = &row["costCoverage"];
    if coverage.is_object() {
        lines.push((
            format!(
                "{} priced · {} unpriced",
                js_number(number(&coverage["pricedRequests"])),
                js_number(number(&coverage["unpricedRequests"]))
            ),
            PLAIN,
        ));
    }
    if let Some(variant) = wire::field(&row["model"], "variant") {
        lines.push((format!("Selected effort {variant}"), PLAIN));
    }
    if let Some(state) = row["dimensions"].get("profileState") {
        lines.push((
            if state == "provider-default" {
                "Provider default at request time"
            } else {
                "Recorded profile"
            }
            .to_owned(),
            PLAIN,
        ));
    }
    if row["cacheReadReported"] != true {
        lines.push((
            "≥ marks a lower bound: the provider did not report every cache read.".to_owned(),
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
        " · incomplete coverage".to_owned()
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

struct Geometry {
    name: usize,
    timing: bool,
}

impl Geometry {
    fn new(width: usize) -> Self {
        let available = width.saturating_sub(6).max(1);
        let primary = 7 + 8 + 8 + 8 + 11 + 11 + 9 + 14 + 8;
        let timing = available >= 60 + primary + 7 * 12;
        let reserved = primary + if timing { 7 * 12 } else { 0 };
        Self {
            name: available.saturating_sub(reserved).max(22),
            timing,
        }
    }
}

fn flex_row(
    items: &[Vec<Glyph>],
    spacer: usize,
    available: usize,
) -> (Vec<Vec<Glyph>>, Vec<(usize, usize)>) {
    let bases = items
        .iter()
        .map(|item| item.len() as f64)
        .collect::<Vec<_>>();
    let total = bases.iter().sum::<f64>();
    let overflow = (total - available as f64).max(0.0);
    let mut position = 0.0;
    let mut placed = Vec::new();
    for (index, (item, base)) in items.iter().zip(&bases).enumerate() {
        if index == spacer && overflow == 0.0 {
            position += available as f64 - total;
        }
        let size = base - overflow * base / total.max(1.0);
        placed.push((position.floor() as usize, size, item));
        position += size;
    }
    let height = placed
        .iter()
        .map(|(_, size, item)| wrap(item, size.floor() as usize).len())
        .max()
        .unwrap_or(1);
    let mut rows = vec![vec![Glyph::blank(); available]; height];
    let places = placed
        .iter()
        .map(|(left, size, _)| (*left, size.floor() as usize))
        .collect();
    for (left, size, item) in placed {
        for (row, line) in rows.iter_mut().zip(wrap(item, size.ceil() as usize)) {
            for (offset, glyph) in line.into_iter().enumerate() {
                if let Some(cell) = row.get_mut(left + offset)
                    && (glyph.text != " " || cell.text == " ")
                {
                    *cell = glyph;
                }
            }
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
        Self::new(" ", PLAIN, false)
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
    fn build(model: String, steps: f64, tokens: &Value, reported: bool, cost: &Value) -> Self {
        let input = number(&tokens["input"]);
        let output = number(&tokens["output"]);
        let reasoning = number(&tokens["reasoning"]);
        let read = number(&tokens["cache"]["read"]);
        let write = number(&tokens["cache"]["write"]);
        Self {
            model,
            steps: format_number(steps),
            input: format_number(input),
            output: format_number(output),
            reasoning: format_number(reasoning),
            cache_read: if reported {
                format_number(read)
            } else {
                String::new()
            },
            cache_write: format_number(write),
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
            &summary["tokens"],
            summary["cacheReadReported"] == true,
            &summary["cost"],
        )
    }

    fn model(spend: &Value) -> Self {
        Self::build(
            model_identity(&spend["model"]),
            number(&spend["requests"]),
            &spend["tokens"],
            spend["cacheReadReported"] == true,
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

fn token_total(value: &Value, format: fn(f64) -> String) -> String {
    let total = known_tokens(value);
    match coverage(value) {
        Some(Coverage::Unreported) => String::new(),
        Some(Coverage::Partial { .. }) => format!("≥{}", format(total)),
        Some(Coverage::Complete) if total == 0.0 => format(total),
        _ if value["cacheReadReported"] == true => format(total),
        _ if total > 0.0 => format!("≥{}", format(total)),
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

fn cache_read(value: &Value, format: fn(f64) -> String) -> String {
    if coverage(value) == Some(Coverage::Unreported) {
        return String::new();
    }
    let read = &value["tokens"]["cache"]["read"];
    if value["cacheReadReported"] == true {
        token_subtotal(value, read, format)
    } else if number(read) > 0.0 {
        format!("≥{}", format(number(read)))
    } else {
        String::new()
    }
}

fn table_cost(value: &Value) -> String {
    if value["usageReportedRequests"].is_number()
        && value["costCoverage"]["unpricedRequests"]
            .as_u64()
            .unwrap_or(0)
            > 0
    {
        return "Incomplete".into();
    }
    match value["cost"].as_f64() {
        None => String::new(),
        Some(cost) if cost >= 100_000.0 => format!("${}", compact_number(cost)),
        Some(cost) => format!("${}", to_fixed(cost, 2)),
    }
}

fn cost_label(value: &Value) -> String {
    let cost = value["cost"].as_f64();
    let coverage = &value["costCoverage"];
    if !coverage.is_object() {
        return cost
            .map(|cost| format!("${}", to_fixed(cost, 2)))
            .unwrap_or_default();
    }
    if value["usageReportedRequests"].is_number()
        && coverage["unpricedRequests"].as_u64().unwrap_or(0) > 0
    {
        return format!("{} · incomplete", money(cost.unwrap_or_default()));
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
    label.to_owned()
}

fn model_identity(model: &Value) -> String {
    let mut text = format!(
        "{}/{}",
        wire::field(model, "providerID").unwrap_or(""),
        wire::field(model, "id").unwrap_or("")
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

fn progress_bar(percent: f64) -> Option<String> {
    if !percent.is_finite() {
        return None;
    }
    let filled = ((percent.clamp(0.0, 100.0) / 100.0 * 10.0).round() as usize).min(10);
    Some(format!("{}{}", "█".repeat(filled), "░".repeat(10 - filled)))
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
        return used.map_or("Not reported".into(), |used| {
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
            _ => "Not reported".into(),
        };
    }
    if let Some(remaining) = remaining {
        return format!("{} remaining", intl(remaining));
    }
    let unit = if unit == "count" { "used" } else { unit };
    match (used, limit) {
        (Some(used), Some(limit)) => format!("{} / {} {unit}", intl(used), intl(limit)),
        (Some(used), None) => format!("{} {unit}", intl(used)),
        _ => "Not reported".into(),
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
            "insufficient" => "Forecast unavailable",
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
    cost.push(format!(
        "{} priced / {} unpriced",
        js_number(number(&rate["coverage"]["pricedRequests"])),
        js_number(number(&rate["coverage"]["unpricedRequests"]))
    ));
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
    use crate::testing::{compare, compare_relocated_dialog, encode, fixture, fixture_names};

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

    fn replay(name: &str) -> Option<String> {
        let script: Value = serde_json::from_str(&fixture(&format!("{name}.json"))).unwrap();
        let (width, height) = name
            .rsplit('-')
            .next()
            .and_then(|size| size.split_once('x'))
            .map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap()))
            .unwrap();
        let keymap = Keymap::default();
        let now = number(&script["now"]);
        let exchanges = script["exchanges"].as_array().unwrap();
        let mut used = vec![false; exchanges.len()];
        let (mut usage, requests) = Usage::open();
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
        let actual = encode(
            &usage.frame((width, height), now, &keymap),
            (0, 0, width, height),
        );
        let expected = fixture(&format!("{name}.panel"));
        if usage.dialog.is_some() {
            compare_relocated_dialog(name, &expected, &actual)
        } else {
            compare(name, &expected, &actual)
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
        assert_eq!(super::cost_label(&row(0, None)), "$0.00 · incomplete");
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
        usage.view = 2;
        usage.report.report = Some(json!({"rows":[
            {"label":"No sample","logical":1,"usageReportedRequests":0,"tokens":{"input":0}},
            {"label":"One sample","logical":2,"usageReportedRequests":1,"tokens":{"input":12}},
            {"label":"Measured zero","logical":1,"usageReportedRequests":1,"tokens":{"input":0}},
            {"label":"Older record","logical":1,"tokens":{"input":18},"cacheReadReported":true}
        ],"total":{"logical":5,"tokens":{"input":30},"usageReportedRequests":2}}));
        let frame = usage.frame((105, 34), 1_800_000_000_000.0, &Keymap::default());
        let text = encode(&frame, (0, 0, 105, 34));
        for expected in [
            "≥12 tokens",
            "0 tokens",
            "18 tokens",
            "2/5 requests reported",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
        assert!(text.contains("Token usage unreported"), "{text}");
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
            },
            Request::Stats {
                token: 1,
                query: json!({}),
                offset: None,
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

    #[test]
    fn mouse_leaves_the_route_and_drives_dialogs() {
        let keymap = Keymap::default();
        let (mut usage, _) = Usage::open();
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
        if let Some(failure) = compare(
            "usage-overview-110x40",
            &fixture("usage-overview-110x40.panel"),
            &actual,
        ) {
            panic!("{failure}");
        }
        let requests = app
            .usage(Key::Click { col: 33, row: 4 }, size)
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
        let click = dialog_option(usage, "Model (recorded selection)", &app.keymap);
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
        let click = dialog_option(usage, "All retained history", &app.keymap);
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
        let click = dialog_option(usage, "All retained history", &app.keymap);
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
}
