//! Requests and presentation for the native Desktop Usage route.

use std::sync::Arc;

use ycoding_client::usage::{Coverage, cache_hit, coverage};
use ycoding_client::wording::{self, NO_RECORDED_COST, NOT_PRICED, PriceCoverage};

use serde_json::{Value, json};
use ycoding_schema::{DomainDecode as _, DomainEncode as _, feature_value, usage_reports};

use crate::{
    ui::{AtRevision, Read},
    workspace::{Lease, Source, Workspace, WorkspaceError, field, location_request, machine},
};

const DAY: u64 = 86_400_000;
const SORTS: [&str; 9] = [
    "key",
    "steps",
    "input",
    "output",
    "reasoning",
    "cacheRead",
    "cacheWrite",
    "tokens",
    "cost",
];
const GROUPS: [&str; 11] = [
    "model",
    "provider",
    "provider-profile-model",
    "provider-model",
    "model-id",
    "profile",
    "session",
    "project",
    "agent",
    "prompt",
    "task",
];
const FILTER_KEYS: [&str; 4] = ["providerID", "profile", "modelID", "selectedEffort"];
pub const FILTER_LABELS: [&str; 4] = [
    "Provider",
    "Recorded profile",
    "Model ID",
    "Selected effort",
];

#[cfg(any(target_os = "macos", test))]
pub(crate) fn retained_row_target(
    index: usize,
    count: usize,
    page: usize,
    key: &str,
) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let at = match key {
        "up" => index.saturating_sub(1),
        "down" => index.saturating_add(1),
        "home" => 0,
        "end" => last,
        "pageup" => index.saturating_sub(page.max(1)),
        "pagedown" => index.saturating_add(page.max(1)),
        _ => return None,
    };
    Some(at.min(last))
}

fn cycle(values: &[&'static str], current: &str) -> &'static str {
    values[values
        .iter()
        .position(|value| *value == current)
        .map_or(0, |index| (index + 1) % values.len())]
}

fn utc_date(label: &str) -> Option<u64> {
    let (year, rest) = label.split_once('-')?;
    let (month, day) = rest.split_once('-')?;
    if year.len() != 4
        || month.len() != 2
        || day.len() != 2
        || ![year, month, day]
            .iter()
            .all(|value| value.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    let year = year.parse::<i64>().ok()?;
    let month = month.parse::<i64>().ok()?;
    let day = day.parse::<i64>().ok()?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let max_day = match month {
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };
    if !(1..=max_day).contains(&day) {
        return None;
    }
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    u64::try_from(era * 146_097 + day_of_era - 719_468)
        .ok()
        .map(|days| days * DAY)
}

fn date_key(timestamp: u64) -> String {
    date_from_day((timestamp / DAY) as i64)
}

fn date_from_day(day: i64) -> String {
    let day = day + 719_468;
    let era = day / 146_097;
    let day_of_era = day - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_of_year = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_of_year + 2) / 5 + 1;
    let month = month_of_year + if month_of_year < 10 { 3 } else { -9 };
    let year = era * 400 + year_of_era + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[derive(Clone, Debug)]
pub struct Zone {
    utc: bool,
    name: Option<String>,
    offset: fn(i64) -> i64,
}

impl PartialEq for Zone {
    fn eq(&self, other: &Self) -> bool {
        self.utc == other.utc && self.name == other.name
    }
}

impl Eq for Zone {}

impl Default for Zone {
    fn default() -> Self {
        if cfg!(test) {
            return Self {
                utc: true,
                name: None,
                offset: |_| 0,
            };
        }
        Self {
            utc: false,
            name: zone_name(),
            offset: local_offset,
        }
    }
}

impl Zone {
    fn wall(&self, ms: u64) -> u64 {
        ms.saturating_add_signed((self.offset)(ms as i64) * 1_000)
    }

    fn day(&self, ms: u64) -> u64 {
        self.wall(ms) / DAY
    }

    fn start(&self, day: u64) -> u64 {
        let naive = day.saturating_mul(DAY);
        let shift = |at: u64| (self.offset)(at as i64) * 1_000;
        let early = naive.saturating_add_signed(-shift(naive.saturating_sub(DAY)));
        let late = naive.saturating_add_signed(-shift(naive.saturating_add(DAY)));
        match (self.day(early) == day, self.day(late) == day) {
            (true, true) => early.min(late),
            (true, false) => early,
            (false, true) => late,
            (false, false) => early.max(late),
        }
    }

    fn wire(&self, now: u64) -> Option<String> {
        (!self.utc).then(|| {
            self.name
                .clone()
                .unwrap_or_else(|| offset_label((self.offset)(now as i64)))
        })
    }

    fn suffix(&self) -> &'static str {
        if self.utc { " UTC" } else { "" }
    }

    pub(crate) fn label(&self) -> String {
        match &self.name {
            _ if self.utc => "UTC".into(),
            Some(name) => name.clone(),
            None => "Local time".into(),
        }
    }

    fn stamp(&self, timestamp: u64) -> String {
        let wall = self.wall(timestamp);
        let seconds = wall / 1000 % 86400;
        format!(
            "{} {:02}:{:02}:{:02}{}",
            date_key(wall),
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            self.suffix()
        )
    }
}

fn local_offset(ms: i64) -> i64 {
    let time = ms.div_euclid(1000) as libc::time_t;
    let mut tm = unsafe { std::mem::zeroed::<libc::tm>() };
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff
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

fn local_timestamp(timestamp: u64) -> String {
    Zone::default().stamp(timestamp)
}

pub(crate) fn utc_timestamp(timestamp: u64) -> String {
    let day = date_key(timestamp);
    let seconds = timestamp / 1000 % 86400;
    format!(
        "{day} {:02}:{:02}:{:02} UTC",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

fn parse_range(value: &str) -> Option<(u64, u64)> {
    let (from, to) = value.split_once("..")?;
    let (from, to) = (utc_date(from.trim())?, utc_date(to.trim())?);
    (from < to).then_some((from, to))
}

const INCIDENT_PAGE_SIZE: u64 = 50;
const REPORT_PAGE_SIZE: usize = 100;
const PROVIDER_PAGE_SIZE: usize = 200;
const OVERVIEW_MODELS: usize = 8;
const INCIDENT_RANGE_ERROR: &str = "Enter valid UTC timestamps with From before Through.";

pub(crate) fn incident_bounds(
    from: &str,
    through: &str,
) -> Result<(Option<u64>, Option<u64>), &'static str> {
    fn bound(value: &str) -> Result<Option<u64>, &'static str> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(None);
        }
        let parse = || {
            let (day, time) = value.split_once('T')?;
            let time = time.strip_suffix('Z')?;
            let (clock, fraction) = time.split_once('.').unwrap_or((time, ""));
            let parts: Vec<_> = clock.split(':').collect();
            if !(2..=3).contains(&parts.len())
                || parts
                    .iter()
                    .any(|part| part.len() != 2 || !part.bytes().all(|b| b.is_ascii_digit()))
                || fraction.len() > 3
                || (time.contains('.') && (parts.len() != 3 || fraction.is_empty()))
                || !fraction.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let hours = parts[0].parse::<u64>().ok()?;
            let minutes = parts[1].parse::<u64>().ok()?;
            let seconds = parts
                .get(2)
                .map_or(Some(0), |part| part.parse::<u64>().ok())?;
            if hours > 23 || minutes > 59 || seconds > 59 {
                return None;
            }
            let millis = if fraction.is_empty() {
                0
            } else {
                fraction.parse::<u64>().ok()? * 10_u64.pow((3 - fraction.len()) as u32)
            };
            Some(utc_date(day)? + hours * 3_600_000 + minutes * 60_000 + seconds * 1_000 + millis)
        };
        parse().map(Some).ok_or(INCIDENT_RANGE_ERROR)
    }
    let from = bound(from)?;
    let through = bound(through)?;
    if matches!((from, through), (Some(from), Some(through)) if from >= through) {
        return Err(INCIDENT_RANGE_ERROR);
    }
    Ok((from, through))
}

fn offset_label(offset: i64) -> String {
    let minutes = offset / 60;
    format!(
        "{}{:02}:{:02}",
        if minutes < 0 { '-' } else { '+' },
        minutes.abs() / 60,
        minutes.abs() % 60
    )
}

pub(crate) fn utc_iso_timestamp(timestamp: u64) -> String {
    iso_timestamp(timestamp, 0)
}

fn iso_timestamp(timestamp: u64, offset: i64) -> String {
    let wall = (timestamp / 1000) as i64 + offset;
    let day = date_from_day(wall.div_euclid(86_400));
    let seconds = wall.rem_euclid(86_400);
    let suffix = if offset == 0 {
        "Z".into()
    } else {
        offset_label(offset)
    };
    format!(
        "{day}T{:02}:{:02}:{:02}.{:03}{suffix}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        timestamp % 1000
    )
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum View {
    #[default]
    Overview,
    Usage,
    Models,
    Daily,
    Hourly,
    Monthly,
    Sessions,
    Projects,
    Stats,
    Agents,
    Prompts,
    Tasks,
    Incidents,
}

impl View {
    pub const ALL: [Self; 13] = [
        Self::Overview,
        Self::Usage,
        Self::Models,
        Self::Daily,
        Self::Hourly,
        Self::Monthly,
        Self::Sessions,
        Self::Projects,
        Self::Stats,
        Self::Agents,
        Self::Prompts,
        Self::Tasks,
        Self::Incidents,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Usage => "Usage",
            Self::Models => "Models",
            Self::Daily => "Daily",
            Self::Hourly => "Hourly",
            Self::Monthly => "Monthly",
            Self::Sessions => "Sessions",
            Self::Projects => "Projects",
            Self::Stats => "Stats",
            Self::Agents => "Agents",
            Self::Prompts => "Prompts",
            Self::Tasks => "Tasks",
            Self::Incidents => "Incidents",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Overview => "Usage overview",
            Self::Usage => "Provider limits",
            Self::Models => "Models",
            Self::Daily => "Daily usage",
            Self::Hourly => "Hourly usage",
            Self::Monthly => "Monthly usage",
            Self::Sessions => "Session usage",
            Self::Projects => "Project usage",
            Self::Stats => "Performance stats",
            Self::Agents => "Agent usage",
            Self::Prompts => "Prompt usage",
            Self::Tasks => "Task usage",
            Self::Incidents => "Model incidents",
        }
    }

    pub const fn for_screen(id: usize) -> Option<Self> {
        match id {
            117 => Some(Self::Overview),
            118 => Some(Self::Models),
            119 => Some(Self::Daily),
            120 => Some(Self::Hourly),
            121 => Some(Self::Monthly),
            122 => Some(Self::Sessions),
            123 => Some(Self::Projects),
            124 => Some(Self::Stats),
            125 => Some(Self::Agents),
            126 => Some(Self::Prompts),
            127 => Some(Self::Tasks),
            128 => Some(Self::Incidents),
            129 => Some(Self::Usage),
            _ => None,
        }
    }

    pub const fn screen_id(self) -> usize {
        match self {
            Self::Overview => 117,
            Self::Models => 118,
            Self::Daily => 119,
            Self::Hourly => 120,
            Self::Monthly => 121,
            Self::Sessions => 122,
            Self::Projects => 123,
            Self::Stats => 124,
            Self::Agents => 125,
            Self::Prompts => 126,
            Self::Tasks => 127,
            Self::Incidents => 128,
            Self::Usage => 129,
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Overview => {
                "Latest complete projections, cached totals and measured vs. estimated values."
            }
            Self::Usage => {
                "Account quota windows, reset times, profiles, last success and refresh."
            }
            Self::Models => "Compare provider, model, effort and profile usage for the period.",
            Self::Daily => "Local calendar days with usage, cache and priced cost.",
            Self::Hourly => "Hourly volume and peak intervals in the selected time zone.",
            Self::Monthly => "Compare months and expose provider distribution.",
            Self::Sessions => "Session-specific usage with navigation to its source.",
            Self::Projects => "Separate project and workspace scope and open the matching family.",
            Self::Stats => "Latency, throughput and cache utilization over the chosen window.",
            Self::Agents => {
                "Direct consumption and descendant totals without double-counting requests."
            }
            Self::Prompts => {
                "Per-turn input, output and caching without loading transcript bodies."
            }
            Self::Tasks => {
                "Task cost, duration and owner linked to the related workload. Duration runs from first start to last end, including idle time."
            }
            Self::Incidents => "Failures grouped by model and agent with eligible retries.",
        }
    }

    fn group(self) -> Option<&'static str> {
        Some(match self {
            Self::Models => "model",
            Self::Daily | Self::Stats => "day",
            Self::Hourly => "hour",
            Self::Monthly => "month",
            Self::Sessions => "session",
            Self::Projects => "project",
            Self::Agents => "agent",
            Self::Prompts => "prompt",
            Self::Tasks => "task",
            Self::Overview | Self::Usage | Self::Incidents => return None,
        })
    }
}

pub const fn ledger_preset_for_screen(id: usize) -> Option<(LedgerRange, LedgerMetric, bool)> {
    match id {
        16 => Some((LedgerRange::Days7, LedgerMetric::Tokens, false)),
        17 => Some((LedgerRange::Weeks4, LedgerMetric::Cost, true)),
        _ => None,
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Query {
    pub zone: Zone,
    pub view: View,
    pub offset: u64,
    pub days: Option<u64>,
    pub period_offset: u32,
    pub ledger_range: LedgerRange,
    pub ledger_metric: LedgerMetric,
    pub ledger_quotas_open: bool,
    pub ascending: Option<bool>,
    pub group_incidents_by_agent: bool,
    pub incident: Option<IncidentTarget>,
    pub incident_detail: Option<IncidentDetail>,
    pub accounting: Option<AccountingTarget>,
    pub incident_bounds: (Option<u64>, Option<u64>),
    pub custom: Option<(u64, u64)>,
    pub group: Option<&'static str>,
    pub sort: Option<&'static str>,
    pub filters: [Option<String>; 4],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Control {
    RetryIncident(IncidentRetry),
    Select(View),
    Refresh,
    Previous,
    Next,
    SetRange(Option<u64>),
    ShiftPeriod(i32),
    ResetPeriod,
    SetLedgerRange(LedgerRange),
    SetLedgerMetric(LedgerMetric),
    SetLedgerQuotasOpen(bool),
    ToggleLedgerQuotas,
    ToggleOrder,
    CycleSort,
    CycleGroup,
    CustomRange(String),
    ReadIncidentReport(String, String),
    Filter(usize, String),
    ToggleIncidentGroup,
    SelectIncident(IncidentTarget),
    ReadAccounting(AccountingTarget),
    CloseAccounting,
    ReadIncidentDetail(IncidentDetail, [String; 3]),
    AskClear(IncidentTarget),
    ConfirmClear(IncidentTarget),
    CancelClear,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub label: String,
    pub lines: Vec<String>,
    pub incident: Option<IncidentTarget>,
    pub quota: Option<QuotaProvider>,
    pub accounting: Option<AccountingTarget>,
    pub detail: Option<RowDetail>,
}

impl Report {
    pub(crate) fn name_prompts<'a>(
        &mut self,
        held: &str,
        messages: impl Iterator<Item = (&'a str, &'a str)>,
    ) {
        let asked = messages.collect::<std::collections::HashMap<_, _>>();
        for row in &mut self.rows {
            if let Some(AccountingTarget::Prompt { session, input }) = &row.accounting
                && session == held
                && let Some(text) = asked
                    .get(input.as_str())
                    .filter(|text| !text.trim().is_empty())
            {
                row.label = ycoding_client::wording::prompt_label(Some(text), 1);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowDetail {
    pub key: String,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AccountingTarget {
    Prompt { session: String, input: String },
    Task { session: String },
}

impl AccountingTarget {
    fn from_dimensions(dimensions: &Value) -> Option<Self> {
        match text(dimensions, "group")? {
            "prompt" => Some(Self::Prompt {
                session: text(&dimensions["anchor"], "sessionID")?.into(),
                input: text(&dimensions["anchor"], "inputID")?.into(),
            }),
            "task" => Some(Self::Task {
                session: text(dimensions, "sessionID")?.into(),
            }),
            _ => None,
        }
    }

    fn matches_group(&self, group: Option<&str>) -> bool {
        matches!(
            (self, group),
            (Self::Prompt { .. }, Some("prompt")) | (Self::Task { .. }, Some("task"))
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuotaProvider {
    pub account: Option<String>,
    pub status: Option<String>,
    pub windows: Vec<QuotaWindow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuotaWindow {
    pub label: String,
    pub group: Option<String>,
    pub details: Vec<String>,
    pub percent: Option<f64>,
}

pub(crate) enum QuotaSeverity {
    Normal,
    Warning,
    Danger,
}

impl QuotaSeverity {
    pub(crate) fn for_percent(percent: f64) -> Self {
        if percent >= 85. {
            Self::Danger
        } else if percent >= 60. {
            Self::Warning
        } else {
            Self::Normal
        }
    }
}

impl QuotaWindow {
    pub fn saturation(&self) -> Option<String> {
        let percent = self.percent?;
        let severity = match QuotaSeverity::for_percent(percent) {
            QuotaSeverity::Normal => "",
            QuotaSeverity::Warning => " · Warning",
            QuotaSeverity::Danger => " · Danger",
        };
        Some(format!("{percent}% used{severity}"))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IncidentDetail {
    Recent,
    Guidance,
}

impl IncidentDetail {
    pub(crate) fn target(self, fields: &[String; 3]) -> Result<IncidentTarget, &'static str> {
        const INVALID: &str =
            "Enter Provider and Model IDs and an optional Agent ID without spaces.";
        let [provider, model, agent] = fields.each_ref().map(|value| value.trim());
        let valid = |value: &str| {
            !value.is_empty()
                && value.len() <= 256
                && !value
                    .chars()
                    .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\u{feff}')
        };
        if !valid(provider)
            || !valid(model)
            || (self == Self::Recent && !agent.is_empty() && !valid(agent))
        {
            return Err(INVALID);
        }
        Ok(IncidentTarget {
            provider: provider.into(),
            model: model.into(),
            agent: (self == Self::Recent && !agent.is_empty()).then(|| agent.into()),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncidentTarget {
    pub provider: String,
    pub model: String,
    pub agent: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuidanceClear {
    pub target: IncidentTarget,
    directory: String,
    workspace: Option<String>,
}

impl GuidanceClear {
    #[cfg(target_os = "macos")]
    pub(crate) fn location_label(&self) -> String {
        self.workspace.as_ref().map_or_else(
            || self.directory.clone(),
            |workspace| format!("{} · workspace {workspace}", self.directory),
        )
    }
}

impl IncidentTarget {
    pub fn label(&self) -> String {
        let base = format!("{}/{}", self.provider, self.model);
        self.agent
            .as_ref()
            .map_or_else(|| base.clone(), |agent| format!("{base} · {agent}"))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Freshness {
    #[default]
    Unknown,
    Loading,
    Unavailable,
    Stale,
    Partial,
    Empty,
    Snapshot(u64),
}

impl Freshness {
    pub fn label(self, updating: bool) -> String {
        let state = match self {
            Self::Snapshot(at) => return wording::updated(&local_timestamp(at), updating),
            Self::Unknown => "Update time not recorded",
            Self::Loading => "Reading the prepared report",
            Self::Unavailable => "No saved report",
            Self::Stale => "Showing the last saved report",
            Self::Partial => "Some sections have notes",
            Self::Empty => "No requests recorded",
        };
        if updating {
            format!("{state} · Updating")
        } else {
            state.into()
        }
    }
}

impl Report {
    pub(crate) fn retain_sample(&mut self) {
        if let Freshness::Snapshot(at) = self.freshness {
            self.saved_at = Some(at);
        }
    }

    pub fn freshness_label(&self, freshness: Freshness, updating: bool) -> String {
        match (freshness, self.saved_at) {
            (Freshness::Stale, Some(at)) => {
                format!(
                    "{} · from {}",
                    freshness.label(updating),
                    local_timestamp(at)
                )
            }
            _ => freshness.label(updating),
        }
    }

    pub(crate) fn refresh_failure(&self, cause: &str) -> String {
        let cause = cause.trim().trim_end_matches('.');
        let kept = self.saved_at.map_or_else(
            || "The last saved report".to_owned(),
            |at| format!("The saved report from {}", local_timestamp(at)),
        );
        if cause.is_empty() {
            format!(
                "Could not refresh this report. {kept} stays visible. Use Refresh to try again."
            )
        } else {
            format!(
                "Could not refresh this report: {cause}. {kept} stays visible. Use Refresh to try again."
            )
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ReportMetric {
    #[default]
    Tokens,
    Cost,
    Requests,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReportSummary {
    pub primary_caption: String,
    pub primary_value: String,
    pub primary_note: Option<String>,
    pub secondary_caption: String,
    pub secondary_value: String,
    pub secondary_note: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReportBar {
    pub label: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub tokens_reported: bool,
    pub bounds: TokenBounds,
    pub cost: Spend,
    pub requests: u64,
    pub key: Option<String>,
    pub workspace: Option<String>,
    pub session_id: Option<String>,
}

pub fn bar_value(bar: &ReportBar, metric: ReportMetric) -> Option<f64> {
    match metric {
        ReportMetric::Tokens => bar.tokens_reported.then_some(bar.total_tokens as f64),
        ReportMetric::Cost => match bar.cost {
            Spend::Priced(amount) if amount.is_finite() && amount > 0.0 => Some(amount),
            Spend::Incomplete(amount) if amount.is_finite() && amount > 0.0 => Some(amount),
            _ => None,
        },
        ReportMetric::Requests => (bar.requests > 0).then_some(bar.requests as f64),
    }
}

pub fn bar_value_label(bar: &ReportBar, metric: ReportMetric) -> String {
    match metric {
        ReportMetric::Tokens => {
            if bar.tokens_reported {
                format!("{} tokens", bar.bounds.total(bar.total_tokens))
            } else {
                "No token counts".into()
            }
        }
        ReportMetric::Cost => bar.cost.label(),
        ReportMetric::Requests => format!(
            "{} {}",
            wording::grouped(bar.requests),
            if bar.requests == 1 {
                "request"
            } else {
                "requests"
            }
        ),
    }
}

pub fn nice_report_axis(peak: f64, metric: ReportMetric) -> f64 {
    let step = match metric {
        ReportMetric::Cost => 10.0,
        ReportMetric::Tokens if peak > 1_000.0 => 100_000.0,
        ReportMetric::Tokens => 100.0,
        ReportMetric::Requests if peak > 100.0 => 50.0,
        ReportMetric::Requests => 10.0,
    };
    if !peak.is_finite() || peak <= 0.0 {
        return step;
    }
    (peak / step).ceil() * step
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TaskLink {
    pub session: String,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IncidentRetry {
    pub session: String,
    pub request: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecentIncident {
    pub retry: Option<IncidentRetry>,
    pub absent: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub task_links: Vec<TaskLink>,
    pub freshness: Freshness,
    pub features: Read<Arc<feature_value::Report>>,
    pub rows: Vec<Row>,
    pub next: Option<u64>,
    pub status: Option<String>,
    pub saved_at: Option<u64>,
    pub preparing: bool,
    pub activity: Vec<ActivityDay>,
    pub incident_details: Vec<Row>,
    pub recent_incidents: Vec<RecentIncident>,
    pub guidance_clear: Option<GuidanceClear>,
    pub accounting: Option<Row>,
    pub recorded_consumption: Option<Row>,
    pub ledger: Option<Ledger>,
    pub summary: Option<ReportSummary>,
    pub bars: Vec<ReportBar>,
    pub providers: Vec<(String, u64)>,
}

/// The Overview ledger over the last seven UTC days: totals, one entry per day and the
/// per-model breakdown, each from the dashboard's own daily and breakdown reports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ledger {
    pub steps: Option<u64>,
    pub tokens: Option<String>,
    pub cost: Spend,
    pub coverage: Option<PriceCoverage>,
    pub days: Vec<SpendDay>,
    pub models: Vec<ModelSpend>,
}

/// A reported cost: a complete total, the priced subtotal of a partially priced total, or
/// no cost at all.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Spend {
    #[default]
    Unreported,
    Priced(f64),
    Incomplete(f64),
}

impl Spend {
    pub fn label(&self) -> String {
        match self {
            Self::Unreported => NO_RECORDED_COST.into(),
            Self::Priced(cost) => usd(*cost, 2),
            Self::Incomplete(cost) if *cost > 0. => wording::recorded(&usd(*cost, 2)),
            Self::Incomplete(_) => NOT_PRICED.into(),
        }
    }

    pub fn amount(&self) -> Option<f64> {
        match self {
            Self::Unreported => None,
            Self::Priced(cost) | Self::Incomplete(cost) => Some(*cost),
        }
    }
}

/// The selected Session's own cost from its `session.usage` summary (root R6).
pub(crate) async fn read_session_spend(
    workspace: &Workspace,
    revision: u64,
    session: &str,
) -> Result<Spend, WorkspaceError> {
    let lease = workspace.lease(Some(revision), false)?;
    let mut input = crate::workspace::session_params(session);
    input["query"] = json!({"scope":"session"});
    let response = workspace
        .read(
            &lease,
            "session.usage",
            crate::workspace::session_scope(session),
            input,
        )
        .await?;
    Ok(session_spend(field(&response, "data")?))
}

pub(crate) fn session_spend(summary: &Value) -> Spend {
    if !(summary["scope"].is_null() || summary["scope"] == "session") {
        return Spend::Unreported;
    }
    scope_spend(summary)
}

pub(crate) fn scope_spend(summary: &Value) -> Spend {
    let amount = |value: &Value| {
        value
            .as_f64()
            .filter(|cost| cost.is_finite() && *cost >= 0.)
    };
    let models = summary["models"].as_array().map_or(&[][..], Vec::as_slice);
    if models
        .iter()
        .any(|model| !model["cost"].is_null() && amount(&model["cost"]).is_none())
    {
        return Spend::Unreported;
    }
    let coverage = match summary.get("costCoverage") {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => {
            let priced = match map.get("pricedRequests") {
                None | Some(Value::Null) => None,
                Some(value) => match value.as_u64() {
                    Some(count) => Some(count),
                    None => return Spend::Unreported,
                },
            };
            let unpriced = match map.get("unpricedRequests") {
                Some(value) => match value.as_u64() {
                    Some(count) => count,
                    None => return Spend::Unreported,
                },
                None => return Spend::Unreported,
            };
            Some((priced, unpriced))
        }
        Some(_) => return Spend::Unreported,
    };
    if matches!(coverage, Some((Some(0), 0))) {
        return Spend::Unreported;
    }
    let cost = match summary.get("cost") {
        None | Some(Value::Null) => None,
        Some(value) => match amount(value) {
            Some(cost) => Some(cost),
            None => return Spend::Unreported,
        },
    };
    let unpriced = match coverage {
        Some((_, missing)) => missing > 0,
        None => models.iter().any(|model| model["cost"].is_null()),
    };
    match (cost, unpriced) {
        (Some(cost), true) => Spend::Incomplete(cost),
        (Some(cost), false) => Spend::Priced(cost),
        (None, true) => Spend::Incomplete(0.),
        (None, false) => Spend::Unreported,
    }
}

pub(crate) fn scope_usage(summary: &Value) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let total = token_count(summary);
    if let Some(count) = total {
        let bounds = TokenBounds::from_metrics(summary);
        rows.push((
            "Tokens",
            bounded_tokens(count, bounds != TokenBounds::Complete, wording::grouped),
        ));
    }
    if let Some(note) = token_note(summary) {
        rows.push((
            if total.is_some() {
                "Token counts"
            } else {
                "Tokens"
            },
            note,
        ));
    }
    rows.push(("Recorded cost", scope_spend(summary).label()));
    rows.extend(PriceCoverage::read(summary).map(|coverage| ("Prices", coverage.label())));
    if total.is_some() || has_cache_counts(summary) {
        rows.extend(cache_figures(summary, wording::grouped));
    }
    rows
}

/// One UTC day of the ledger; `spend` is `None` when no request was recorded that day.
#[derive(Clone, Debug, PartialEq)]
pub struct SpendDay {
    pub date: String,
    pub weekday: &'static str,
    pub spend: Option<Spend>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub bounds: TokenBounds,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum TokenBounds {
    #[default]
    Complete,
    Input,
    Both,
}

impl TokenBounds {
    fn from_metrics(value: &Value) -> Self {
        if matches!(
            coverage(value),
            Some(Coverage::Partial { .. } | Coverage::Unreported)
        ) {
            Self::Both
        } else if value["cacheReadReported"] == false || value["cacheWriteReported"] == false {
            Self::Input
        } else {
            Self::Complete
        }
    }

    fn report(value: &Value, total: u64) -> Self {
        let bounds = Self::from_metrics(value);
        if total == 0 && bounds == Self::Input {
            Self::Complete
        } else if total > 0 && value["cacheReadReported"].is_null() {
            bounds.max(Self::Input)
        } else {
            bounds
        }
    }

    pub fn input(self, count: u64) -> String {
        bounded_tokens(count, self != Self::Complete, compact_tokens)
    }

    pub fn output(self, count: u64) -> String {
        bounded_tokens(count, self == Self::Both, compact_tokens)
    }

    pub fn total(self, count: u64) -> String {
        self.input(count)
    }
}

fn bounded_tokens(count: u64, partial: bool, format: fn(u64) -> String) -> String {
    let value = format(count);
    if partial {
        format!("≥{value}")
    } else {
        value
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LedgerRange {
    #[default]
    Days7,
    Weeks4,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LedgerMetric {
    #[default]
    Tokens,
    Cost,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DockBar {
    pub label: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tokens_reported: bool,
    pub bounds: TokenBounds,
    pub cost: Option<f64>,
    pub measured_days: usize,
    pub unpriced_days: usize,
    pub partial_cost: bool,
    pub value: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DockSeries {
    pub range: LedgerRange,
    pub metric: LedgerMetric,
    pub bars: Vec<DockBar>,
    pub total_input: u64,
    pub total_output: u64,
    pub bounds: TokenBounds,
    pub total_cost: Option<f64>,
    pub measured_days: usize,
    pub unpriced_days: usize,
    pub partial_cost: bool,
    pub any_priced: bool,
    pub all_priced: bool,
    pub axis_limit: f64,
}

pub fn compact_tokens(value: u64) -> String {
    if value >= 1_000_000 {
        let formatted = format!("{:.2}", value as f64 / 1_000_000.0);
        let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
        format!("{trimmed}M")
    } else if value >= 1_000 {
        let formatted = format!("{:.1}", value as f64 / 1_000.0);
        let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
        format!("{trimmed}k")
    } else {
        value.to_string()
    }
}

pub fn nice_axis_ceiling(peak: f64, metric: LedgerMetric) -> f64 {
    let step = match metric {
        LedgerMetric::Cost => 10.0,
        LedgerMetric::Tokens if peak > 1_000.0 => 100_000.0,
        LedgerMetric::Tokens => 100.0,
    };
    if !peak.is_finite() || peak <= 0.0 {
        return step;
    }
    (peak / step).ceil() * step
}

pub fn build_ledger_bars(
    days: &[SpendDay],
    range: LedgerRange,
    metric: LedgerMetric,
) -> DockSeries {
    let bucket = |slice: &[SpendDay], label: String| {
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;
        let mut bounds = TokenBounds::Complete;
        let mut measured_days = 0usize;
        let mut unpriced_days = 0usize;
        let mut priced_sum = 0.0_f64;
        let mut has_priced = false;
        let mut tokens_reported = false;
        for day in slice {
            let has_tokens = day.input_tokens.is_some() || day.output_tokens.is_some();
            tokens_reported |= has_tokens;
            input_tokens = input_tokens.saturating_add(day.input_tokens.unwrap_or(0));
            output_tokens = output_tokens.saturating_add(day.output_tokens.unwrap_or(0));
            if day.spend.is_some() && !has_tokens {
                bounds = TokenBounds::Both;
            } else {
                bounds = bounds.max(day.bounds);
            }
            match &day.spend {
                Some(Spend::Priced(amount)) => {
                    measured_days += 1;
                    priced_sum += *amount;
                    has_priced = true;
                }
                Some(Spend::Incomplete(amount)) => {
                    measured_days += 1;
                    unpriced_days += 1;
                    if *amount > 0.0 {
                        priced_sum += *amount;
                        has_priced = true;
                    }
                }
                Some(Spend::Unreported) => {
                    measured_days += 1;
                    unpriced_days += 1;
                }
                None if has_tokens => {
                    measured_days += 1;
                    unpriced_days += 1;
                }
                None => {}
            }
        }
        let cost = has_priced.then_some(priced_sum);
        let partial_cost = unpriced_days > 0 && has_priced;
        DockBar {
            label,
            input_tokens,
            output_tokens,
            bounds,
            tokens_reported,
            cost,
            measured_days,
            unpriced_days,
            partial_cost,
            value: match metric {
                LedgerMetric::Tokens => input_tokens.saturating_add(output_tokens) as f64,
                LedgerMetric::Cost => cost.unwrap_or(0.),
            },
        }
    };
    let raw_bars: Vec<DockBar> = match range {
        LedgerRange::Days7 => days[days.len().saturating_sub(7)..]
            .iter()
            .map(|day| bucket(std::slice::from_ref(day), day.weekday.into()))
            .collect(),
        LedgerRange::Weeks4 => (0..4)
            .map(|week| {
                let end = days.len().saturating_sub((3 - week) * 7);
                let start = end.saturating_sub(7);
                bucket(&days[start..end], format!("W{}", week + 1))
            })
            .collect(),
    };
    let total_input = raw_bars
        .iter()
        .map(|bar| bar.input_tokens)
        .fold(0, u64::saturating_add);
    let total_output = raw_bars
        .iter()
        .map(|bar| bar.output_tokens)
        .fold(0, u64::saturating_add);
    let bounds = raw_bars
        .iter()
        .map(|bar| bar.bounds)
        .max()
        .unwrap_or_default();
    let measured_days = raw_bars.iter().map(|bar| bar.measured_days).sum::<usize>();
    let unpriced_days = raw_bars.iter().map(|bar| bar.unpriced_days).sum::<usize>();
    let priced_bars = raw_bars
        .iter()
        .filter_map(|bar| bar.cost)
        .collect::<Vec<_>>();
    let any_priced = !priced_bars.is_empty();
    let all_priced = any_priced && unpriced_days == 0;
    let partial_cost = any_priced && unpriced_days > 0;
    let total_cost = any_priced.then(|| priced_bars.iter().sum::<f64>());
    let peak = raw_bars.iter().map(|bar| bar.value).fold(0.0_f64, f64::max);
    DockSeries {
        range,
        metric,
        bars: raw_bars,
        total_input,
        total_output,
        bounds,
        total_cost,
        measured_days,
        unpriced_days,
        partial_cost,
        any_priced,
        all_priced,
        axis_limit: nice_axis_ceiling(peak, metric),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelSpend {
    pub name: String,
    pub steps: u64,
    pub input: Option<String>,
    pub output: Option<String>,
    pub cost: Spend,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActivityDay {
    pub date: String,
    pub tokens: u64,
    pub token_label: Option<String>,
    pub level: u8,
}

impl Query {
    pub fn report_controls(&self) -> bool {
        self.view.group().is_some() && self.view != View::Stats
    }

    pub fn sort_controls(&self) -> bool {
        self.view == View::Overview || self.report_controls()
    }

    pub fn scope_filters(&self) -> bool {
        self.view.group().is_some()
    }

    pub fn controls(&self) -> bool {
        self.view.group().is_some() && self.view != View::Stats
    }

    pub fn change(&mut self, control: Control, next: Option<u64>) -> Result<(), &'static str> {
        let keep_incident = matches!(
            &control,
            Control::Refresh | Control::Select(View::Incidents)
        );
        let keep_accounting = matches!(&control, Control::Refresh)
            || matches!(&control, Control::Select(view) if *view == self.view);
        match control {
            Control::ReadAccounting(target) if target.matches_group(self.group_key()) => {
                self.accounting = Some(target);
                return Ok(());
            }
            Control::CloseAccounting => {
                self.accounting = None;
                return Ok(());
            }
            Control::Select(view) if self.view != view => {
                let retain = self.scope_filters() && view.group().is_some();
                *self = Self {
                    zone: self.zone.clone(),
                    view,
                    days: retain.then_some(self.days).flatten(),
                    period_offset: if retain { self.period_offset } else { 0 },
                    ledger_range: self.ledger_range,
                    ledger_metric: self.ledger_metric,
                    ledger_quotas_open: self.ledger_quotas_open,
                    custom: retain.then_some(self.custom).flatten(),
                    filters: if retain {
                        self.filters.clone()
                    } else {
                        Default::default()
                    },
                    ..Self::default()
                }
            }
            Control::Select(_) | Control::Refresh => {}
            Control::Previous => {
                let size = if self.view == View::Incidents {
                    INCIDENT_PAGE_SIZE
                } else {
                    REPORT_PAGE_SIZE as u64
                };
                self.offset = self.offset.saturating_sub(size);
            }
            Control::Next => self.offset = next.unwrap_or(self.offset),
            Control::SetRange(days) => {
                self.custom = None;
                self.days = days;
                self.period_offset = 0;
                self.offset = 0;
                self.incident = None;
                self.incident_detail = None;
                return Ok(());
            }
            Control::ShiftPeriod(delta) => {
                if delta < 0 {
                    if self.view != View::Overview
                        && self.view != View::Stats
                        && self.days.is_none()
                    {
                        self.days = Some(7);
                    }
                    self.period_offset = self.period_offset.saturating_add(delta.unsigned_abs());
                } else if delta > 0 {
                    self.period_offset = self.period_offset.saturating_sub(delta as u32);
                }
                self.custom = None;
                self.offset = 0;
                self.incident = None;
                self.incident_detail = None;
                return Ok(());
            }
            Control::ResetPeriod => {
                self.period_offset = 0;
                self.custom = None;
                self.offset = 0;
                self.incident = None;
                self.incident_detail = None;
                return Ok(());
            }
            Control::SetLedgerRange(range) => {
                self.ledger_range = range;
                self.period_offset = 0;
                return Ok(());
            }
            Control::SetLedgerMetric(metric) => {
                self.ledger_metric = metric;
                return Ok(());
            }
            Control::SetLedgerQuotasOpen(open) => {
                self.ledger_quotas_open = open;
                return Ok(());
            }
            Control::ToggleLedgerQuotas => {
                self.ledger_quotas_open = !self.ledger_quotas_open;
                return Ok(());
            }
            Control::ToggleOrder if self.sort_controls() => {
                self.ascending = Some(!self.ascending());
                self.offset = 0;
            }
            Control::CycleSort if self.sort_controls() => {
                let current = self.sort_key();
                self.sort = Some(cycle(&SORTS, current));
                self.ascending = None;
                self.offset = 0;
            }
            Control::CycleGroup if self.report_controls() => {
                let current = self.group_key().unwrap_or("model");
                self.group = Some(cycle(&GROUPS, current));
                self.offset = 0;
            }
            Control::ReadIncidentReport(from, through) if self.view == View::Incidents => {
                self.incident_bounds = incident_bounds(&from, &through)?;
                self.offset = 0;
            }
            Control::CustomRange(value) => {
                if value.trim().is_empty() {
                    self.custom = None;
                    self.days = None;
                } else {
                    self.custom = Some(
                        parse_range(&value)
                            .ok_or("Enter From..To dates (YYYY-MM-DD..YYYY-MM-DD).")?,
                    );
                    self.days = None;
                }
                self.period_offset = 0;
                self.offset = 0;
            }
            Control::Filter(index, value) => {
                let value = value.trim();
                let field = self.filters.get_mut(index).ok_or("Unknown Usage filter.")?;
                if value.len() > 256 || value.chars().any(char::is_control) {
                    return Err("Enter a single Usage filter value of at most 256 bytes.");
                }
                *field = (!value.is_empty()).then(|| value.to_owned());
                self.offset = 0;
            }
            Control::ToggleIncidentGroup if self.view == View::Incidents => {
                self.group_incidents_by_agent = !self.group_incidents_by_agent;
                self.offset = 0;
            }
            Control::SelectIncident(target) if self.view == View::Incidents => {
                self.incident = Some(target);
                self.incident_detail = None;
                return Ok(());
            }
            Control::ReadIncidentDetail(detail, fields) if self.view == View::Incidents => {
                let target = detail.target(&fields)?;
                self.incident = Some(target);
                self.incident_detail = Some(detail);
                return Ok(());
            }
            _ => {}
        }
        if !keep_accounting {
            self.accounting = None;
        }
        if !keep_incident {
            self.incident = None;
            self.incident_detail = None;
        }
        Ok(())
    }

    fn ascending(&self) -> bool {
        self.ascending.unwrap_or(self.sort_key() == "key")
    }

    pub fn sort_key(&self) -> &'static str {
        self.sort.unwrap_or(match self.view {
            View::Daily | View::Hourly | View::Monthly | View::Stats => "key",
            View::Overview => "cost",
            _ => "tokens",
        })
    }

    pub fn group_key(&self) -> Option<&'static str> {
        self.group.or_else(|| self.view.group())
    }

    fn period_slot(&self) -> Option<(&'static str, &'static str, usize)> {
        match (self.view, self.group_key()) {
            (View::Hourly, Some("hour")) => Some(("daily", "hour", 1)),
            (View::Monthly, Some("month")) => Some(("monthly", "provider", PROVIDER_PAGE_SIZE)),
            _ => None,
        }
    }

    pub fn supports_period_nav(&self) -> bool {
        self.view == View::Overview || self.controls()
    }

    pub fn period_bounds(&self, now: u64) -> Option<(u64, u64)> {
        let today = self.zone.day(now);
        let tomorrow = self.zone.start(today + 1);
        if self.view == View::Overview {
            let span = match self.ledger_range {
                LedgerRange::Days7 => 7_u64,
                LedgerRange::Weeks4 => 28_u64,
            };
            let end_day = today.saturating_sub(u64::from(self.period_offset).saturating_mul(span));
            let start_day = end_day.saturating_sub(span.saturating_sub(1));
            return Some((self.zone.start(start_day), self.zone.start(end_day + 1)));
        }
        if self.view == View::Stats {
            return Some((
                self.zone
                    .start(today.saturating_sub((today + 4) % 7 + 51 * 7)),
                tomorrow,
            ));
        }
        if let Some((from, to)) = self.custom {
            return Some((self.zone.start(from / DAY), self.zone.start(to / DAY)));
        }
        let days = self.days?;
        let end_day = today.saturating_sub(u64::from(self.period_offset).saturating_mul(days));
        let start_day = end_day.saturating_sub(days.saturating_sub(1));
        Some((self.zone.start(start_day), self.zone.start(end_day + 1)))
    }

    pub fn period_label(&self, now: u64) -> String {
        if self.view == View::Overview && self.period_offset == 0 {
            return match self.ledger_range {
                LedgerRange::Days7 => "Last 7 days".into(),
                LedgerRange::Weeks4 => "Last 4 weeks".into(),
            };
        }
        if self.period_offset == 0 && self.custom.is_none() {
            return match self.days {
                Some(1) => "Today".into(),
                Some(7) => "Last 7 days".into(),
                Some(30) => "Last 30 days".into(),
                Some(days) => format!("Last {days} days"),
                None => "All time".into(),
            };
        }
        match self.period_bounds(now) {
            Some((from, to)) => format!(
                "{} – {}{}",
                date_key(self.zone.wall(from)),
                date_key(self.zone.wall(to.saturating_sub(1))),
                self.zone.suffix()
            ),
            None => "All time".into(),
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn chart_period_label(&self, now: u64) -> String {
        let label = self.period_label(now);
        if self.zone.utc && (self.period_offset > 0 || self.custom.is_some()) {
            label
        } else {
            format!("{label} · {}", self.zone.label())
        }
    }

    fn range(&self, query: &mut Value, now: u64) {
        let Some((from, to)) = self.period_bounds(now) else {
            return;
        };
        query["from"] = json!(from);
        query["to"] = json!(to);
    }

    fn empty_period(&self, now: u64) -> String {
        let mut bounds = json!({});
        self.range(&mut bounds, now);
        match (bounds["from"].as_u64(), bounds["to"].as_u64()) {
            (Some(from), Some(to)) => format!(
                "No requests from {} to {}{}.",
                date_key(self.zone.wall(from)),
                date_key(self.zone.wall(to.saturating_sub(1))),
                self.zone.suffix()
            ),
            _ => "No requests recorded.".into(),
        }
    }

    fn local_days(&self, payload: &mut Value, now: u64) {
        let (today, local) = (now / DAY, self.zone.day(now));
        for (name, report) in payload.as_object_mut().into_iter().flatten() {
            let move_first = name != "monthly";
            for (bound, moves) in [("from", move_first), ("to", true)] {
                if let Some(at) = report[bound].as_u64() {
                    let day = if moves {
                        (at / DAY + local).saturating_sub(today)
                    } else {
                        at / DAY
                    };
                    report[bound] = json!(self.zone.start(day));
                }
            }
        }
    }

    pub(crate) fn stats_days(&self) -> u64 {
        self.days
            .filter(|days| matches!(days, 1 | 7 | 30))
            .unwrap_or(30)
    }

    fn month_input(&self, now: u64) -> Value {
        let today = self.zone.day(now);
        let day_of_month = date_key(today * DAY)[8..].parse::<u64>().unwrap_or(1);
        let mut query = json!({
            "group": "model", "offset": 0, "limit": 200, "sort": "cost", "order": "desc",
            "from": self.zone.start(today + 1 - day_of_month),
            "to": self.zone.start(today + 1),
        });
        for (key, value) in FILTER_KEYS.into_iter().zip(&self.filters) {
            if let Some(value) = value {
                query[key] = json!(value);
            }
        }
        if let Some(zone) = self.zone.wire(now) {
            query["timeZone"] = json!(zone);
        }
        json!({"payload": {"monthly": query}})
    }

    fn operation(&self, refresh: bool, now: u64) -> (&'static str, Value) {
        let (name, mut payload) = self.request(refresh, now);
        if let Some(zone) = self.zone.wire(now) {
            for report in payload
                .get_mut("payload")
                .and_then(Value::as_object_mut)
                .into_iter()
                .flat_map(|all| all.values_mut())
            {
                if report.get("group").is_some() {
                    report["timeZone"] = json!(zone);
                }
            }
        }
        (name, payload)
    }

    fn request(&self, refresh: bool, now: u64) -> (&'static str, Value) {
        if self.view == View::Incidents {
            let mut query = json!({
                "group": if self.group_incidents_by_agent { "agent" } else { "model" },
                "offset": self.offset,
                "limit": INCIDENT_PAGE_SIZE,
            });
            if let Some(from) = self.incident_bounds.0 {
                query["from"] = json!(from);
            }
            if let Some(through) = self.incident_bounds.1 {
                query["to"] = json!(through);
            }
            return ("incident.report", json!({"query": query}));
        }

        let mut payload = json!({});
        if self.view == View::Overview
            && *self == Query::default()
            && let usage_reports::Query::Dashboard(input) =
                usage_reports::default_query(usage_reports::View::Overview, now as i64)
        {
            payload = serde_json::from_str(&ycoding_schema::stringify_json(&input.encode()))
                .unwrap_or_default();
            self.local_days(&mut payload, now);
        } else if self.view == View::Overview {
            let span_days = match self.ledger_range {
                LedgerRange::Days7 => 7_u64,
                LedgerRange::Weeks4 => 28_u64,
            };
            let (from, to) = self.period_bounds(now).unwrap_or_else(|| {
                let today = now / DAY;
                (
                    today.saturating_sub(span_days.saturating_sub(1)) * DAY,
                    (today + 1) * DAY,
                )
            });
            payload["daily"] = json!({
                "group": "day", "offset": 0, "limit": span_days, "sort": "key", "order": "asc",
                "from": from, "to": to,
            });
            payload["breakdown"] = json!({
                "group": "model", "offset": 0, "limit": OVERVIEW_MODELS, "sort": self.sort_key(),
                "order": if self.ascending() { "asc" } else { "desc" },
                "from": from, "to": to,
            });
        }
        if let Some(group) = self.group_key() {
            let mut query = json!({
                "group": group,
                "offset": self.offset,
                "limit": if self.view == View::Stats { 200 } else { REPORT_PAGE_SIZE },
                "sort": self.sort_key(),
                "order": if self.ascending() { "asc" } else { "desc" },
            });
            self.range(&mut query, now);
            for (key, value) in FILTER_KEYS.into_iter().zip(&self.filters) {
                if let Some(value) = value {
                    query[key] = json!(value);
                }
            }
            if let Some((slot, group, limit)) = self.period_slot() {
                let mut period = query.clone();
                period["group"] = json!(group);
                period["offset"] = json!(0);
                period["limit"] = json!(limit);
                period["sort"] = json!("steps");
                period["order"] = json!("desc");
                payload[slot] = period;
            }
            if self.view == View::Stats {
                let mut model = query.clone();
                model["group"] = json!("model");
                model["sort"] = json!("tokens");
                model["order"] = json!("desc");
                model["limit"] = json!(1);
                let mut sessions = query.clone();
                sessions["group"] = json!("session");
                sessions["limit"] = json!(1);
                payload["daily"] = query;
                payload["monthly"] = model;
                payload["breakdown"] = sessions;
            } else {
                payload["breakdown"] = query;
            }
        }
        if refresh {
            payload["refresh"] = json!(true);
        }
        ("usage.dashboard", json!({"payload": payload}))
    }
}

pub(crate) fn invalidated(value: Option<&Value>) -> bool {
    let Some(value) = value else {
        return true;
    };
    let event = value
        .get("event")
        .filter(|event| event.is_object())
        .unwrap_or(value);
    if matches!(
        event
            .get("type")
            .or_else(|| event.get("typeName"))
            .and_then(Value::as_str)
            .map(|kind| kind.strip_suffix(".1").unwrap_or(kind)),
        Some(
            "server.connected"
                | "session.usage.updated"
                | "session.execution.started"
                | "session.execution.succeeded"
                | "session.execution.failed"
                | "session.execution.interrupted"
        )
    ) {
        return true;
    }
    match event.get("kind").and_then(Value::as_str) {
        Some("INDEX_NOTICE_USAGE_UPDATED" | "INDEX_NOTICE_QUOTA_PACE") => true,
        Some("INDEX_NOTICE_SESSION_STATE" | "INDEX_NOTICE_SESSION_LIFECYCLE") => {
            matches!(
                event.get("state").and_then(Value::as_str),
                Some(
                    "INDEX_SESSION_STATE_RUNNING"
                        | "INDEX_SESSION_STATE_COMPLETED"
                        | "INDEX_SESSION_STATE_FAILED"
                )
            ) || matches!(
                event
                    .get("event_type")
                    .and_then(Value::as_str)
                    .map(|kind| kind.strip_suffix(".1").unwrap_or(kind)),
                Some(
                    "session.usage.updated"
                        | "session.execution.started"
                        | "session.execution.succeeded"
                        | "session.execution.failed"
                        | "session.execution.interrupted"
                )
            )
        }
        _ => false,
    }
}

pub(crate) async fn read(
    workspace: &Workspace,
    revision: u64,
    selected: Option<&str>,
    query: &Query,
    refresh: bool,
) -> Result<AtRevision<Report>, WorkspaceError> {
    let lease = workspace.lease(Some(revision), false)?;
    if query.view == View::Incidents
        && let (Some(detail), Some(target)) = (query.incident_detail, &query.incident)
    {
        let (detail, guidance_clear, recent_incidents) = match detail {
            IncidentDetail::Recent => {
                let (row, recent) = incident_recent(workspace, &lease, target).await;
                (row, None, recent)
            }
            IncidentDetail::Guidance => {
                let (row, clear) = incident_guidance(workspace, &lease, selected, target).await;
                (row, clear, Vec::new())
            }
        };
        return Ok(AtRevision {
            revision,
            value: Report {
                incident_details: vec![row(target.label(), Vec::new()), detail],
                guidance_clear,
                recent_incidents,
                ..Report::default()
            },
        });
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let (operation, input) = query.operation(refresh, now);
    let mut result = workspace
        .read(&lease, operation, machine(), input.clone())
        .await?;
    let mut value = result
        .get_mut("data")
        .ok_or(crate::workspace::INVALID_DATA)?
        .take();
    // Stats spans a year and may require two bounded daily pages. Keep the
    // original summary and discard mixed revisions if new usage arrives.
    if query.view == View::Stats && value["status"] == "ready" {
        let mut offset = value["daily"]["nextOffset"].as_u64();
        while let Some(next) = offset.filter(|next| *next <= 366) {
            let mut daily = input["payload"]["daily"].clone();
            daily["offset"] = json!(next);
            let response = workspace
                .read(
                    &lease,
                    operation,
                    machine(),
                    json!({"payload":{"daily":daily}}),
                )
                .await?;
            let response = field(&response, "data")?;
            if response["status"] != "ready"
                || !response["daily"].is_object()
                || response["revision"] != value["revision"]
            {
                value = json!({"status":"preparing"});
                break;
            }
            let following = &response["daily"];
            if let (Some(rows), Some(extra)) = (
                value["daily"]["rows"].as_array_mut(),
                following["rows"].as_array(),
            ) {
                rows.extend(extra.iter().cloned());
            }
            offset = following["nextOffset"]
                .as_u64()
                .filter(|offset| *offset > next);
        }
    }
    if query.view == View::Stats && value["status"] == "ready" {
        value["thisMonth"] = match workspace
            .read(&lease, operation, machine(), query.month_input(now))
            .await
        {
            Ok(response) => response["data"].clone(),
            Err(_) => json!({"status":"failed"}),
        };
    }
    let mut report = present(query, &value, now);
    drop(value);
    if let Some(target) = &query.accounting
        && report
            .rows
            .iter()
            .any(|row| row.accounting.as_ref() == Some(target))
    {
        report.accounting = Some(read_accounting(workspace, &lease, target).await);
    }
    if query.view == View::Incidents {
        let target = query
            .incident
            .as_ref()
            .filter(|target| {
                report
                    .rows
                    .iter()
                    .any(|row| row.incident.as_ref() == Some(*target))
            })
            .or_else(|| report.rows.first().and_then(|row| row.incident.as_ref()));
        if let Some(target) = target {
            let ((recent, recent_incidents), (guidance, guidance_clear)) = futures_util::join!(
                incident_recent(workspace, &lease, target),
                incident_guidance(workspace, &lease, selected, target),
            );
            report.guidance_clear = guidance_clear;
            report.recent_incidents = recent_incidents;
            report.incident_details = vec![row(target.label(), Vec::new()), guidance, recent];
        }
    }
    Ok(AtRevision {
        revision,
        value: report,
    })
}

async fn read_accounting(workspace: &Workspace, lease: &Lease, target: &AccountingTarget) -> Row {
    let (session, operation, query, key, label) = match target {
        AccountingTarget::Prompt { session, input } => (
            session,
            "session.promptCosts",
            json!({"inputIDs":[input]}),
            "units",
            "Prompt cost",
        ),
        AccountingTarget::Task { session } => (
            session,
            "session.taskCosts",
            json!({"sessionIDs":[session]}),
            "tasks",
            "Task cost (inclusive)",
        ),
    };
    let result = workspace
        .read(
            lease,
            operation,
            crate::workspace::session_scope(session),
            json!({"params":{"sessionID":session},"query":query}),
        )
        .await;
    let Ok(result) = result else {
        return row(
            label,
            vec!["Cost details could not be read. Refresh to retry.".into()],
        );
    };
    let Some(units) = result["data"][key].as_array() else {
        return row(
            label,
            vec!["Cost details could not be read. Refresh to retry.".into()],
        );
    };
    let matching = units.iter().find(|unit| match target {
        AccountingTarget::Prompt { session, input } => {
            text(&unit["anchor"], "sessionID") == Some(session)
                && text(&unit["anchor"], "inputID") == Some(input)
        }
        AccountingTarget::Task { session } => text(unit, "sessionID") == Some(session),
    });
    if units.len() > 1 || (!units.is_empty() && matching.is_none()) {
        return row(
            label,
            vec!["Cost details could not be read. Refresh to retry.".into()],
        );
    }
    let Some(unit) = matching else {
        return row(label, vec!["No cost details were reported.".into()]);
    };
    let mut result = row(label, unit_cost_lines(unit));
    result.detail = Some(RowDetail {
        key: String::new(),
        lines: spoken_cost_lines(unit, &result.lines),
    });
    result
}

fn spoken_cost_lines(unit: &Value, drawn: &[String]) -> Vec<String> {
    let tokens = &unit["total"]["tokens"];
    let mut lines: Vec<String> = [
        ("Input", &tokens["input"]),
        ("Output", &tokens["output"]),
        ("Cache read", &tokens["cache"]["read"]),
    ]
    .into_iter()
    .map(
        |(name, count)| match count.as_u64().filter(|count| *count > 0) {
            Some(count) => format!("{name} {count}"),
            None => format!("{name} {NOT_REPORTED}"),
        },
    )
    .collect();
    if !drawn.iter().any(|line| line.starts_with("Total ")) {
        lines.push(format!("Cost {NOT_REPORTED}"));
    }
    lines.extend(drawn.iter().map(|line| match line.strip_prefix("Total ") {
        Some(cost) => format!("Total cost {cost}"),
        None => line.clone(),
    }));
    lines
}

pub(crate) fn unit_cost_lines(unit: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    for (name, entry) in [
        ("Total", &unit["total"]),
        ("Main", &unit["main"]),
        ("Children", &unit["children"]),
    ] {
        if let Some(cost) = unit_cost(&entry["cost"], name == "Total") {
            lines.push(format!("{name} {cost}"));
        }
    }
    for helper in entries(&unit["helpers"]) {
        if let (Some(source), Some(cost)) =
            (text(helper, "source"), unit_cost(&helper["cost"], false))
        {
            let name = match source {
                "prompt" => "Prompt generator".into(),
                _ => {
                    let mut chars = source.chars();
                    let first = chars.next().unwrap_or_default();
                    format!("{}{}", first.to_uppercase(), chars.as_str())
                }
            };
            lines.push(format!("{name} {cost}"));
        }
    }
    let cost = &unit["total"]["cost"];
    if let Some(coverage) = PriceCoverage::read(&json!({"costCoverage": cost})) {
        lines.push(coverage.label());
    }
    if cost["provenance"] == "current_catalog" {
        lines.push("Estimated cost from the current price catalog".into());
    }
    match text(unit, "attribution") {
        Some("partial") => lines.push("Partial attribution".into()),
        Some("unattributed") => lines.push("Unattributed usage".into()),
        _ => {}
    }
    if unit["history"] == "partial" {
        lines.push("Totals cover retained history only".into());
    }
    if unit["status"] == "so-far" {
        lines.push("Costs so far".into());
    }
    lines
}

fn unit_cost(cost: &Value, total: bool) -> Option<String> {
    let value = cost["total"].as_f64().or_else(|| cost["known"].as_f64());
    if !total && value.is_none() {
        return None;
    }
    accounting_label(covered_spend(value, cost))
}

fn accounting_label(spend: Spend) -> Option<String> {
    let value = spend.amount()?;
    if spend == Spend::Incomplete(0.) {
        return Some(NOT_PRICED.into());
    }
    let decimals = if value > 0. && value < 0.01 { 4 } else { 2 };
    let mut label = usd(value, decimals);
    while decimals == 4
        && label
            .split_once('.')
            .is_some_and(|(_, fraction)| fraction.len() > 2)
        && label.ends_with('0')
    {
        label.pop();
    }
    if matches!(spend, Spend::Incomplete(_)) {
        label.push_str(" recorded");
    }
    Some(label)
}

fn incident_detail_query(target: &IncidentTarget, detail: IncidentDetail) -> Value {
    let mut query = json!({"provider":target.provider,"model":target.model});
    if detail == IncidentDetail::Recent {
        query["limit"] = json!(50);
        if let Some(agent) = &target.agent {
            query["agent"] = json!(agent);
        }
    }
    json!({"query":query})
}

async fn incident_recent(
    workspace: &Workspace,
    lease: &Lease,
    target: &IncidentTarget,
) -> (Row, Vec<RecentIncident>) {
    let result = workspace
        .read(
            lease,
            "incident.recent",
            machine(),
            incident_detail_query(target, IncidentDetail::Recent),
        )
        .await;
    let items = result
        .as_ref()
        .ok()
        .and_then(|result| result["data"]["items"].as_array());
    let offered = lease.client.has_matching_contract();
    let recent = items
        .into_iter()
        .flatten()
        .map(|item| recent_incident(item, offered))
        .collect();
    let mut lines = match items {
        Some(items) => items.iter().map(incident_summary).collect(),
        None => vec!["Recent incidents could not be loaded. Refresh to retry.".into()],
    };
    if lines.is_empty() {
        lines.push("All quiet: no recent incidents.".into());
    }
    (row("Recent incidents", lines), recent)
}

fn recent_incident(item: &Value, offered: bool) -> RecentIncident {
    if !offered {
        return RecentIncident::default();
    }
    let retry = text(&item["retry"], "sessionID")
        .zip(text(&item["retry"], "requestID"))
        .map(|(session, request)| IncidentRetry {
            session: session.into(),
            request: request.into(),
        });
    let absent = retry.is_none().then(|| match item["kind"].as_str() {
        Some("fallback") => "Nothing to retry: the request already ran on the fallback model.",
        Some("guardrail-rejected") => "Nothing to retry: the request was rejected.",
        _ => "Nothing to retry: this machine reports no review still waiting for this escalation.",
    });
    RecentIncident { retry, absent }
}

pub(crate) fn admit_retry(
    state: &mut crate::ui::State,
    revision: u64,
    target: &IncidentRetry,
) -> bool {
    let listed = state.page == crate::ui::Page::Usage
        && state.usage_query.view == View::Incidents
        && matches!(&state.usage, crate::ui::Read::Ready(report)
            if report.revision == revision
                && report.value.recent_incidents.iter().any(|incident| incident.retry.as_ref() == Some(target)));
    if !listed || state.usage_retries.get(&target.request) == Some(&None) {
        return false;
    }
    state.usage_retries.insert(target.request.clone(), None);
    true
}

pub(crate) async fn retry_incident(
    workspace: &Workspace,
    revision: u64,
    target: &IncidentRetry,
) -> String {
    let sent = async {
        let lease = workspace.lease(Some(revision), true)?;
        workspace
            .mutate(
                &lease,
                "session.guardrail.request.retry",
                crate::workspace::session_scope(&target.session),
                json!({"params":{"sessionID":target.session,"requestID":target.request}}),
            )
            .await?;
        Ok::<(), WorkspaceError>(())
    };
    retry_result(sent.await)
}

fn retry_result(outcome: Result<(), WorkspaceError>) -> String {
    match outcome {
        Ok(()) => "The review is waiting in its Session again. Nothing was approved or run.".into(),
        Err(WorkspaceError::NotConfirmed(_) | WorkspaceError::Reported(_)) => {
            "Retry not confirmed. It was not sent again.".into()
        }
        Err(WorkspaceError::Refused(reason))
            if reason.starts_with("Guardrail request not found") =>
        {
            "No longer waiting.".into()
        }
        Err(error) => error.to_string(),
    }
}

async fn incident_guidance(
    workspace: &Workspace,
    lease: &Lease,
    selected: Option<&str>,
    target: &IncidentTarget,
) -> (Row, Option<GuidanceClear>) {
    let source = selected.map_or(Source::Directory(None), |id| Source::Session(id.into()));
    let Ok((directory, workspace_id)) = workspace.read_source_at(lease, &source).await else {
        return (
            row(
                "Guidance",
                vec!["Model guidance requires an active Location.".into()],
            ),
            None,
        );
    };
    let (scope, location) = location_request(&directory, workspace_id.as_deref());
    let mut input = incident_detail_query(target, IncidentDetail::Guidance);
    input["query"]["location"] = location["location"].clone();
    let result = workspace
        .read(lease, "incident.guidance.get", scope, input)
        .await;
    let Ok(result) = result else {
        return (
            row(
                "Guidance",
                vec!["Guidance could not be loaded. Refresh to retry.".into()],
            ),
            None,
        );
    };
    let guidance = &result["data"];
    let Some(enabled) = guidance["enabled"].as_bool() else {
        return (
            row(
                "Guidance",
                vec!["Guidance could not be loaded. Refresh to retry.".into()],
            ),
            None,
        );
    };
    let value = text(guidance, "text");
    let mut lines = vec![value.unwrap_or("No guidance for this model").into()];
    if !enabled {
        lines.push("Guidance disabled for this Location".into());
    }
    if let Some(at) = guidance["clearedAt"].as_u64() {
        lines.push(format!("Cleared {}", local_timestamp(at)));
    }
    let clear = value.map(|_| GuidanceClear {
        target: target.clone(),
        directory,
        workspace: workspace_id,
    });
    (row("Guidance", lines), clear)
}

pub(crate) async fn clear_guidance(
    workspace: &Workspace,
    revision: u64,
    selected: Option<&str>,
    clear: &GuidanceClear,
) -> Result<(), WorkspaceError> {
    let lease = workspace.lease(Some(revision), true)?;
    let source = selected.map_or(Source::Directory(None), |id| Source::Session(id.into()));
    let (directory, workspace_id) = workspace.read_source_at(&lease, &source).await?;
    if directory != clear.directory || workspace_id != clear.workspace {
        return Err(WorkspaceError::NotSent(
            "The incident guidance Location changed. Read guidance again before clearing.",
        ));
    }
    let (scope, location) = location_request(&directory, workspace_id.as_deref());
    let mut input = incident_detail_query(&clear.target, IncidentDetail::Guidance);
    input["query"]["location"] = location["location"].clone();
    let result = workspace
        .mutate(&lease, "incident.guidance.clear", scope, input)
        .await?;
    if result["data"]["clearedAt"].as_u64().is_none() {
        return Err(WorkspaceError::NotConfirmed(
            "Incident guidance clear was not confirmed.",
        ));
    }
    Ok(())
}

fn incident_summary(item: &Value) -> String {
    let mut parts = Vec::new();
    if let Some(at) = item["time"].as_u64() {
        parts.push(local_timestamp(at));
    }
    parts.extend(record(item, &[("kind", "Kind"), ("category", "Category")]));
    let rules = entries(&item["ruleIDs"])
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    if !rules.is_empty() {
        parts.push(rules.join(", "));
    }
    if let Some(model) = identity(&item["target"]) {
        parts.push(format!("Fallback to {model}"));
    }
    parts.join(" · ")
}

fn entries(value: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().filter(|value| !value.is_empty())
}

fn value_label(value: &Value) -> Option<String> {
    match value {
        Value::Number(value) => Some(value.to_string()),
        Value::String(value) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn record(value: &Value, fields: &[(&str, &str)]) -> Vec<String> {
    fields
        .iter()
        .filter_map(|(key, label)| Some(format!("{label} {}", value_label(&value[*key])?)))
        .collect()
}

fn row(label: impl Into<String>, lines: Vec<String>) -> Row {
    Row {
        label: label.into(),
        lines,
        incident: None,
        quota: None,
        accounting: None,
        detail: None,
    }
}

fn identity(value: &Value) -> Option<String> {
    let mut label = format!("{}/{}", text(value, "providerID")?, text(value, "id")?);
    if let Some(variant) = text(value, "variant") {
        label.push_str(&format!(" · {variant}"));
    }
    if let Some(profile) = text(value, "profile") {
        label.push_str(&format!(" · profile {profile}"));
    }
    Some(label)
}

fn token_parts(value: &Value) -> (Option<u64>, Option<u64>) {
    let usage = coverage(value);
    if usage == Some(Coverage::Unreported) {
        return (None, None);
    }
    let tokens = &value["tokens"];
    let input = [
        &tokens["input"],
        &tokens["cache"]["read"],
        &tokens["cache"]["write"],
    ];
    let output = [&tokens["output"], &tokens["reasoning"]];
    let sum = |fields: &[&Value]| {
        fields
            .iter()
            .filter_map(|value| value.as_f64().filter(|count| *count >= 0.))
            .reduce(|a, b| a + b)
            .map(|n| n.round() as u64)
    };
    let parts = (sum(&input), sum(&output));
    if usage.is_none()
        && parts.0.unwrap_or(0) == 0
        && parts.1.unwrap_or(0) == 0
        && !has_cache_counts(value)
    {
        return (None, None);
    }
    parts
}

fn ledger_labels(value: &Value) -> (Option<String>, Option<String>) {
    let (input, output) = token_parts(value);
    let bounds = TokenBounds::from_metrics(value);
    let label = |n| compact_count(n as f64);
    let input = input.map(|n| bounded_tokens(n, bounds != TokenBounds::Complete, label));
    let output = output.map(|n| bounded_tokens(n, bounds == TokenBounds::Both, label));
    (input, output)
}

fn token_count(value: &Value) -> Option<u64> {
    let (input, output) = token_parts(value);
    match (input, output) {
        (Some(input), Some(output)) => Some(input.saturating_add(output)),
        _ => input.or(output),
    }
}

pub(crate) const PARTIAL_CACHE_COUNTS: &str = "Partial cache counts:";

const CACHE_COUNTERS: [(&str, &str, &str); 2] = [
    ("Cache read", "read", "cacheReadReported"),
    ("Cache write", "write", "cacheWriteReported"),
];

fn cache_count(value: &Value, key: &str, mark: &str) -> Option<u64> {
    crate::workspace::integer(&value["tokens"]["cache"], key)
        .ok()
        .filter(|count| *count > 0 || value[mark] == true)
}

fn has_cache_counts(value: &Value) -> bool {
    CACHE_COUNTERS
        .into_iter()
        .any(|(_, key, mark)| cache_count(value, key, mark).is_some())
}

fn token_note(value: &Value) -> Option<String> {
    let usage = coverage(value)?;
    if usage == Coverage::Unreported && has_cache_counts(value) {
        return Some("Only cache counts were reported".into());
    }
    usage.note()
}

fn cache_figures(value: &Value, format: fn(u64) -> String) -> [(&'static str, String); 2] {
    let legacy = coverage(value).is_none()
        && value["cacheReadReported"].is_null()
        && value["cacheWriteReported"].is_null();
    CACHE_COUNTERS.map(|(label, key, mark)| {
        let amount = cache_count(value, key, mark).map_or_else(
            || NOT_REPORTED.into(),
            |n| bounded_tokens(n, value[mark] != true && !legacy, format),
        );
        (label, amount)
    })
}

fn activity(daily: &Value, now: u64) -> Vec<ActivityDay> {
    let today = Zone::default().day(now);
    let first = today.saturating_sub((today + 4) % 7 + 51 * 7);
    let by_date = entries(&daily["rows"])
        .filter_map(|row| Some((text(row, "key")?.get(..10)?, row)))
        .collect::<std::collections::HashMap<_, _>>();
    let maximum = by_date
        .values()
        .copied()
        .filter_map(token_count)
        .max()
        .unwrap_or(0)
        .max(1);
    (first..=today)
        .map(|day| {
            let date = date_key(day * DAY);
            let record = by_date.get(date.as_str()).copied();
            let measured = record.and_then(token_count);
            let tokens = measured.unwrap_or(0);
            let token_label = record.and_then(|row| {
                let Some(count) = measured else {
                    return token_note(row);
                };
                let amount = bounded_tokens(
                    count,
                    TokenBounds::report(row, count) != TokenBounds::Complete,
                    |n| n.to_string(),
                );
                Some(format!("{amount} tokens"))
            });
            let level = if tokens == 0 {
                0
            } else {
                (1 + ((tokens as u128 * 4) / maximum as u128).min(3)) as u8
            };
            ActivityDay {
                date,
                tokens,
                token_label,
                level,
            }
        })
        .collect()
}

fn streaks(activity: &[ActivityDay]) -> (usize, usize) {
    let mut longest = 0;
    let mut current = 0;
    for (index, day) in activity.iter().enumerate() {
        if day.tokens > 0 {
            current += 1;
            longest = longest.max(current);
        } else if index + 1 < activity.len() {
            current = 0;
        }
    }
    (current, longest)
}

fn stats_count(value: u64) -> String {
    let (divisor, suffix) = match value {
        999_950_000.. => (1_000_000_000., "B"),
        999_950.. => (1_000_000., "M"),
        100_000.. => (1_000., "K"),
        _ => return grouped_decimal(value as f64, 0),
    };
    format!("{:.1}{suffix}", value as f64 / divisor)
}

fn stats_tokens(metrics: &Value) -> Option<String> {
    let tokens = token_count(metrics)?;
    Some(bounded_tokens(
        tokens,
        TokenBounds::report(metrics, tokens) != TokenBounds::Complete,
        stats_count,
    ))
}

fn metrics(value: &Value) -> Vec<String> {
    let cost = match spend(value) {
        Spend::Unreported => None,
        Spend::Priced(cost) => Some(format!("${cost:.4}")),
        partial => accounting_label(partial),
    };
    report_metrics(value, false, cost)
}

fn report_metrics(value: &Value, detailed: bool, cost: Option<String>) -> Vec<String> {
    let mut lines = record(
        value,
        &[
            ("logical", "Steps"),
            ("requests", "Steps"),
            ("physical", "Physical calls"),
            ("helpers", "Helpers"),
            ("continued", "Continued"),
            ("fallback", "Fallback"),
        ],
    );
    let usage = coverage(value);
    lines.extend(token_note(value));
    let total = stats_tokens(value);
    if total.is_some() {
        let tokens = &value["tokens"];
        let prefix = if matches!(usage, Some(Coverage::Partial { .. })) {
            "≥"
        } else {
            ""
        };
        for (label, field) in [
            ("Input", &tokens["input"]),
            ("Output", &tokens["output"]),
            ("Reasoning", &tokens["reasoning"]),
        ] {
            if let Some(amount) = value_label(field) {
                lines.push(format!("{label} {prefix}{amount}"));
            }
        }
    }
    if value["tokens"]["cache"].is_object() {
        let counts = cache_figures(value, |count| count.to_string());
        if usage == Some(Coverage::Unreported)
            && value["cacheReadReported"] != true
            && value["cacheWriteReported"] != true
        {
            let [(_, read), (_, write)] = counts;
            if read != NOT_REPORTED || write != NOT_REPORTED {
                lines.push(format!(
                    "{PARTIAL_CACHE_COUNTS} read {read} · write {write}"
                ));
            }
        } else {
            lines.extend(counts.map(|(label, amount)| format!("{label} {amount}")));
        }
    }
    if let Some(total) = total {
        lines.push(format!("Total tokens {total}"));
    }
    lines.extend(record(
        &value["outcomes"],
        &[
            ("completed", "Completed"),
            ("failed", "Failed"),
            ("cancelled", "Cancelled"),
        ],
    ));
    let speed = &value["speed"];
    if detailed {
        let generation: Vec<_> = [
            ("generationP50TokensPerSecond", "median"),
            ("generationP90TokensPerSecond", "p90"),
            ("generationP95TokensPerSecond", "p95"),
        ]
        .into_iter()
        .filter_map(|(field, label)| Some(format!("{label} {:.1} tok/s", speed[field].as_f64()?)))
        .collect();
        if !generation.is_empty() {
            lines.push(format!("Measured generation {}", generation.join(" · ")));
        }
        let population: Vec<_> = [
            ("generationSamples", "measured requests"),
            ("providerTimedSamples", "provider-timed"),
            ("observedSamples", "observed"),
            ("samples", "first-output latency samples"),
        ]
        .into_iter()
        .filter_map(|(field, label)| Some(format!("{} {label}", speed[field].as_u64()?)))
        .collect();
        if !population.is_empty() {
            lines.push(population.join(" · "));
        }
        lines.extend(record(
            speed,
            &[
                ("firstOutputP50Ms", "First output p50 ms"),
                ("firstOutputP95Ms", "First output p95 ms"),
                ("totalP50Ms", "Total p50 ms"),
                ("totalP95Ms", "Total p95 ms"),
                ("outputTokensPerSecond", "Aggregate throughput tok/s"),
                ("meanTokensPerSecond", "Mean per request tok/s"),
            ],
        ));
    } else {
        lines.extend(record(
            speed,
            &[
                ("generationP50TokensPerSecond", "Measured median tok/s"),
                ("generationP90TokensPerSecond", "Measured p90 tok/s"),
                ("generationSamples", "Measured requests"),
                ("providerTimedSamples", "Provider-timed"),
                ("observedSamples", "Observed"),
                ("outputTokensPerSecond", "Aggregate throughput tok/s"),
                ("meanTokensPerSecond", "Mean per request tok/s"),
                ("firstOutputP50Ms", "First output p50 ms"),
                ("firstOutputP95Ms", "First output p95 ms"),
                ("samples", "First-output latency samples"),
            ],
        ));
    }
    let coverage = &value["costCoverage"];
    if let Some(cost) = cost {
        lines.push(format!("Cost {cost}"));
    }
    lines.extend(record(
        coverage,
        &[
            ("pricedRequests", "Priced"),
            ("unpricedRequests", "Unpriced"),
        ],
    ));
    lines
}

fn grouped_decimal(value: f64, decimals: usize) -> String {
    let formatted = format!("{value:.decimals$}");
    let (whole, fraction) = formatted.split_once('.').unwrap_or((&formatted, ""));
    let (sign, whole) = whole
        .strip_prefix('-')
        .map_or(("", whole), |digits| ("-", digits));
    let mut result = sign.to_owned();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            result.push(',');
        }
        result.push(digit);
    }
    if !fraction.is_empty() {
        result.push('.');
        result.push_str(fraction);
    }
    result
}

fn usd(value: f64, decimals: usize) -> String {
    let scale = 10_f64.powi(decimals as i32);
    let rounded = (value * scale).round() / scale;
    format!("${}", grouped_decimal(rounded, decimals))
}

fn compact_count(value: f64) -> String {
    if value.abs() < 1_000. {
        return grouped_decimal(value.round(), 0);
    }
    let mut tier = ((value.abs().log10() / 3.).floor() as usize).min(4);
    let scale = |tier| (value / 1_000_f64.powi(tier as i32) * 10.).round() / 10.;
    if scale(tier).abs() >= 1_000. && tier < 4 {
        tier += 1;
    }
    let scaled = scale(tier);
    let decimals = usize::from(scaled.fract() != 0.);
    format!(
        "{}{}",
        grouped_decimal(scaled, decimals),
        ["", "K", "M", "B", "T"][tier]
    )
}

fn accounting_metrics(value: &Value) -> Vec<String> {
    pricing_metrics(value, false)
}

fn pricing_metrics(value: &Value, detailed: bool) -> Vec<String> {
    let mut lines = report_metrics(value, detailed, accounting_label(spend(value)));
    if value["cost"].is_number() {
        match text(value, "costProvenance") {
            Some("current_catalog") => lines.push("Current-catalog estimate".into()),
            Some("recorded") => lines.push(
                if ycoding_client::usage::coverage(value)
                    .and_then(ycoding_client::usage::Coverage::note)
                    .is_some()
                {
                    "Recorded cost (historical estimate)".into()
                } else {
                    "Recorded cost".into()
                },
            ),
            _ => {}
        }
    }
    lines
}

fn forecast_exhaustion(at: u64, observed: u64, zone: &Zone) -> String {
    if at <= observed {
        "now".into()
    } else {
        iso_timestamp(at, (zone.offset)(at as i64))
    }
}

fn forecast_summary(estimate: &Value, observed: u64, zone: &Zone) -> Option<String> {
    let amount = |value: f64| {
        let unit = match text(estimate, "unit") {
            Some("percent") => "percentage points",
            Some("usd") => "USD",
            unit => unit.unwrap_or_default(),
        };
        let value = (value * 10.).round() / 10.;
        format!(
            "{} {unit}",
            grouped_decimal(value, usize::from(value.fract() != 0.))
        )
        .trim_end()
        .to_owned()
    };
    let evidence =
        text(estimate, "evidence").map_or_else(String::new, |level| format!(" · {level} evidence"));
    let label = match text(estimate, "state")? {
        "exhausted" => "Exhausted".into(),
        "unlimited" => "Unlimited".into(),
        "insufficient" => {
            let reason = text(estimate, "reason").unwrap_or_default();
            let normalized = reason.to_ascii_lowercase();
            if reason.starts_with("No increase observed") {
                "No increase observed".into()
            } else if normalized.contains("expired") {
                "Forecast expired".into()
            } else if normalized.contains("stale") {
                "Forecast stale".into()
            } else {
                "Not enough data for a forecast".into()
            }
        }
        "estimated" => {
            if let Some(at) = estimate["exhaustionAt"].as_u64() {
                format!(
                    "Estimated exhaustion {}{evidence}",
                    forecast_exhaustion(at, observed, zone)
                )
            } else if let Some(rate) = estimate["ratePerHour"].as_f64() {
                if rate == 0. {
                    "No increase observed".into()
                } else {
                    format!("Quota burn {}/hour{evidence}", amount(rate))
                }
            } else if let Some(projected) = estimate["projectedUsedAtReset"].as_f64() {
                format!("Projected at reset {}{evidence}", amount(projected))
            } else {
                format!("Estimated forecast{evidence}")
            }
        }
        _ => return None,
    };
    Some(label)
}

fn recorded_rate_row(rate: &Value) -> Option<Row> {
    let provider = text(rate, "providerID")?;
    let profile = text(rate, "profile").unwrap_or("provider default");
    let model = text(rate, "modelID").map_or_else(String::new, |model| format!(" · {model}"));
    let exact_tokens = rate["tokensPerMinute"].as_f64()?;
    let tokens = exact_tokens;
    let tokens = if tokens > 0. && tokens < 0.1 {
        "<0.1".into()
    } else {
        let scale = if tokens < 100. { 10. } else { 1. };
        let tokens = (tokens * scale).round() / scale;
        grouped_decimal(tokens, usize::from(tokens.fract() != 0.))
    };
    let mut lines = vec![format!("{tokens} tok/min")];
    if let Some(cost) = rate["estimatedUSDPerHour"].as_f64() {
        let value = if cost > 0. && cost < 0.01 {
            "<$0.01/hour".into()
        } else {
            format!("~{}/hour", usd(cost, 2))
        };
        let partial = if rate["coverage"]["unpricedRequests"]
            .as_u64()
            .is_some_and(|n| n > 0)
        {
            " · priced requests only"
        } else {
            ""
        };
        lines.push(format!("{value}{partial}"));
    }
    let mut result = row(format!("{provider} · {profile}{model}"), lines);
    let exact_profile = text(rate, "profile").map_or_else(
        || "provider default at request time".into(),
        |profile| format!("profile {profile}"),
    );
    let mut detail = vec![format!("{provider} · {exact_profile}{model}")];
    let mut consumption = vec![format!("Recorded consumption {exact_tokens} tokens/min")];
    consumption.extend(record(
        rate,
        &[("tokensPerMinute5", "5m"), ("tokensPerMinute60", "60m")],
    ));
    detail.push(consumption.join(" · "));
    let mut cost = Vec::new();
    if let Some(value) = rate["estimatedUSDPerHour"].as_f64() {
        cost.push(format!("Estimated cost ${value}/hour"));
    }
    if let Some(coverage) = PriceCoverage::read(&json!({"costCoverage": rate["coverage"]})) {
        cost.push(coverage.label());
    }
    if !cost.is_empty() {
        detail.push(cost.join(" · "));
    }
    if let (Some(from), Some(to)) = (rate["observedFrom"].as_u64(), rate["observedTo"].as_u64()) {
        detail.push(format!(
            "Observed {} – {}",
            local_timestamp(from),
            local_timestamp(to)
        ));
    }
    detail.push("Local recorded consumption · not provider quota".into());
    result.detail = Some(RowDetail {
        key: json!([provider, text(rate, "profile"), text(rate, "modelID")]).to_string(),
        lines: detail,
    });
    Some(result)
}

fn quota_window(window: &Value, now: u64) -> Option<QuotaWindow> {
    let label = text(window, "label")?.into();
    let group = text(window, "group").map(str::to_owned);
    let mut details = Vec::new();
    let mut percent = None;
    if window["unlimited"] == true {
        details.push("Unlimited".into());
    } else {
        let unit = text(window, "unit");
        let used = window["used"].as_f64();
        let limit = window["limit"].as_f64();
        percent = match (used, limit, unit) {
            (Some(used), Some(limit), _) if limit > 0. => Some(100. * used / limit),
            (Some(used), None, Some("percent")) => Some(used),
            _ => None,
        }
        .map(|value| (value.clamp(0., 100.) * 10.).round() / 10.);
        if unit == Some("usd") {
            match (used, limit) {
                (Some(used), Some(limit)) => {
                    details.push(format!("{} / {}", usd(used, 2), usd(limit, 2)))
                }
                (Some(used), None) => details.push(format!("{} used", usd(used, 2))),
                (None, Some(limit)) => details.push(format!("Limit {}", usd(limit, 2))),
                (None, None) => {}
            }
            if let Some(remaining) = window["remaining"].as_f64() {
                details.push(format!("Remaining {}", usd(remaining, 2)));
            }
            if details.is_empty() {
                details.push("Amount not provided".into());
            }
        } else {
            let detail = match (percent, used, limit, unit) {
                (Some(percent), _, _, Some("percent")) => format!("{percent}%"),
                (Some(_), Some(used), Some(limit), Some("tokens")) => {
                    format!("{} / {} tokens", compact_count(used), compact_count(limit))
                }
                (_, used, limit, unit) => {
                    let label = |value: Option<f64>| {
                        value.map_or_else(
                            || "not provided".into(),
                            |value| grouped_decimal(value.round(), 0),
                        )
                    };
                    let unit = unit.unwrap_or_default();
                    format!("{} / {} {unit}", label(used), label(limit))
                        .trim_end()
                        .to_owned()
                }
            };
            details.push(detail);
            details.extend(record(window, &[("remaining", "Remaining")]));
        }
        if let Some(reset) = window["resetAt"].as_u64() {
            let seconds = reset.saturating_sub(now).div_ceil(1_000);
            let label = match seconds {
                0 => "Reset due".into(),
                86_400.. => format!("Resets in {}d", seconds.div_ceil(86_400)),
                3_600.. => format!("Resets in {}h", seconds.div_ceil(3_600)),
                _ => format!("Resets in {}m", seconds.div_ceil(60)),
            };
            details.push(label);
        }
    }
    if let Some(reset) = window["nextRefillAt"].as_u64() {
        details.push(format!("Next refill {}", local_timestamp(reset)));
    }
    Some(QuotaWindow {
        label,
        group,
        details,
        percent,
    })
}

fn quota_windows(windows: &Value, now: u64) -> Vec<QuotaWindow> {
    let mut rows: Vec<_> = entries(windows)
        .filter_map(|raw| quota_window(raw, now).map(|window| (raw, window)))
        .collect();
    let mut groups =
        std::collections::BTreeMap::<String, std::collections::BTreeSet<String>>::new();
    for (_, window) in &rows {
        groups
            .entry(window.label.clone())
            .or_default()
            .insert(window.group.clone().unwrap_or_default());
    }
    for (_, window) in &mut rows {
        if groups
            .get(&window.label)
            .is_some_and(|groups| groups.len() > 1)
            && let Some(group) = &window.group
        {
            window.label = format!("{group} · {}", window.label);
        }
    }

    let mut counts = std::collections::BTreeMap::new();
    for (_, window) in &rows {
        *counts.entry(window.label.clone()).or_insert(0) += 1;
    }
    for (raw, window) in &mut rows {
        if counts.get(&window.label).copied().unwrap_or(0) > 1
            && let Some(id) = text(raw, "id")
        {
            let original = text(raw, "label").unwrap_or_default().to_lowercase();
            let readable_id = id.replace(['_', '-'], " ");
            let extra = readable_id
                .split_whitespace()
                .filter(|token| !original.contains(&token.to_lowercase()))
                .collect::<Vec<_>>()
                .join(" ");
            if !extra.is_empty() {
                window.label = format!("{} · {extra}", window.label);
            }
        }
    }

    counts.clear();
    for (_, window) in &rows {
        *counts.entry(window.label.clone()).or_insert(0) += 1;
    }
    let mut ordinals = std::collections::BTreeMap::new();
    rows.into_iter()
        .map(|(_, mut window)| {
            if counts.get(&window.label).copied().unwrap_or(0) > 1 {
                let ordinal = ordinals.entry(window.label.clone()).or_insert(0);
                *ordinal += 1;
                window.label = format!("{} #{ordinal}", window.label);
            }
            window
        })
        .collect()
}

fn matched_quota_windows(
    snapshot: &Value,
    providers: &[Value],
    forecast: &Value,
    now: u64,
    zone: &Zone,
) -> Vec<QuotaWindow> {
    let mut windows = quota_windows(&snapshot["windows"], now);
    let observed = now.max(forecast["asOf"].as_u64().unwrap_or(now));
    let raw = entries(&snapshot["windows"]).filter(|window| text(window, "label").is_some());
    for (raw, window) in raw.zip(&mut windows) {
        let matched = forecast["quotas"].as_array().and_then(|estimates| {
            ycoding_client::quota::dashboard_forecast(providers, estimates, snapshot, raw)
        });
        if let Some(label) = matched.and_then(|estimate| forecast_summary(estimate, observed, zone))
        {
            window.details.push(label);
        } else if text(raw, "id").is_some() {
            window.details.push(
                if forecast["quotas"].is_array() {
                    "No forecast: no matching limit observation"
                } else {
                    "No forecast: forecasts were not loaded"
                }
                .into(),
            );
        }
        if let Some(pace) = matched.map(|estimate| &estimate["pace"]) {
            match text(pace, "verdict") {
                Some("ahead") => window.details.push("Ahead".into()),
                Some("cutting-it-close") => window.details.push("Cutting it close".into()),
                Some("will-run-out") => {
                    window
                        .details
                        .push(pace["exhaustionAt"].as_u64().map_or_else(
                            || "Will run out".into(),
                            |at| {
                                format!("Will run out {}", forecast_exhaustion(at, observed, zone))
                            },
                        ))
                }
                _ => {}
            }
        }
    }
    windows
}

fn quota_snapshots(quota: &Value) -> Vec<&Value> {
    let mut retained = std::collections::BTreeMap::new();
    for snapshot in
        entries(&quota["providers"]).filter(|snapshot| snapshot["source"] != "local_session")
    {
        let Some(provider) = text(snapshot, "providerID") else {
            continue;
        };
        let identity = (
            provider,
            text(snapshot, "profile"),
            text(snapshot, "source"),
        );
        let prior: &mut &Value = retained.entry(identity).or_insert(snapshot);
        if snapshot["updatedAt"].as_u64() >= prior["updatedAt"].as_u64() {
            *prior = snapshot;
        }
    }
    let mut snapshots = retained.into_values().collect::<Vec<_>>();
    snapshots.sort_by_key(|snapshot| {
        let has_windows = snapshot["windows"]
            .as_array()
            .is_some_and(|windows| !windows.is_empty());
        let unsupported = !has_windows && text(snapshot, "status") == Some("unsupported");
        (
            unsupported,
            text(snapshot, "label").unwrap_or_default().to_lowercase(),
            text(snapshot, "providerID").unwrap_or_default(),
            text(snapshot, "profile").unwrap_or_default(),
            text(snapshot, "source").unwrap_or_default(),
        )
    });
    snapshots
}

fn quota_account_labels(snapshots: &[&Value]) -> Vec<(String, Option<String>)> {
    let mut labels: Vec<(String, Option<String>)> = snapshots
        .iter()
        .map(|snapshot| {
            let label = text(snapshot, "label")
                .or_else(|| text(snapshot, "providerID"))
                .unwrap_or_default();
            if let Some(profile) = text(snapshot, "profile") {
                (label.into(), Some(profile.into()))
            } else if let Some((provider, plan)) = label.split_once(" · ") {
                (provider.into(), Some(plan.into()))
            } else {
                (label.into(), None)
            }
        })
        .collect();

    for key in ["source", "providerID"] {
        let mut counts = std::collections::BTreeMap::new();
        for label in &labels {
            *counts.entry(label.clone()).or_insert(0) += 1;
        }
        for (snapshot, label) in snapshots.iter().zip(&mut labels) {
            if counts.get(label).copied().unwrap_or(0) < 2 {
                continue;
            }
            let Some(value) = text(snapshot, key) else {
                continue;
            };
            let extra = match (key, value) {
                ("source", "provider_api") => "Provider API".into(),
                ("source", "provider_internal_api") => "Account API".into(),
                ("source", "response_headers") => "Response headers".into(),
                ("source", "response_stream") => "Response stream".into(),
                ("source", "local_client_rpc") => "Local client".into(),
                ("source", "local_session") => "Local session".into(),
                ("source", value) => value.replace(['_', '-'], " "),
                (_, value) if value == label.0 => continue,
                (_, value) => value.into(),
            };
            label.1 = Some(join_account(label.1.as_deref(), &extra));
        }
    }

    let mut counts = std::collections::BTreeMap::new();
    for label in &labels {
        *counts.entry(label.clone()).or_insert(0) += 1;
    }
    let mut ordinals = std::collections::BTreeMap::new();
    for label in &mut labels {
        if counts.get(label).copied().unwrap_or(0) > 1 {
            let ordinal = ordinals.entry(label.clone()).or_insert(0);
            *ordinal += 1;
            label.1 = Some(join_account(
                label.1.as_deref(),
                &format!("Account {ordinal}"),
            ));
        }
    }
    labels
}

fn join_account(account: Option<&str>, extra: &str) -> String {
    match account {
        Some(account) => format!("{account} · {extra}"),
        None => extra.into(),
    }
}

fn speed_trend(history: &Value) -> Option<String> {
    let rates = entries(history)
        .map(|point| point["outputTokensPerSecond"].as_f64())
        .collect::<Vec<_>>();
    let maximum = rates.iter().copied().flatten().fold(0.0, f64::max);
    if maximum <= 0.0 {
        return None;
    }
    const LEVELS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    Some(
        rates
            .into_iter()
            .map(|rate| {
                rate.map_or(' ', |rate| {
                    LEVELS[((rate / maximum * 7.0).round() as usize).min(7)]
                })
            })
            .collect(),
    )
}

#[cfg(all(target_os = "macos", feature = "visual-fixture"))]
pub(crate) fn appkit_incident_fixture(query: &Query, fixture: &Value, cleared: bool) -> Report {
    let (Some(detail), Some(target)) = (query.incident_detail, &query.incident) else {
        return present(query, &fixture["report"], 0);
    };
    let mut report = Report {
        incident_details: vec![row(target.label(), Vec::new())],
        ..Report::default()
    };
    match detail {
        IncidentDetail::Recent => {
            let lines: Vec<_> = entries(&fixture["recent"]["items"])
                .map(incident_summary)
                .collect();
            let lines = if lines.is_empty() {
                vec!["All quiet: no recent incidents.".into()]
            } else {
                lines
            };
            report.incident_details.push(row("Recent incidents", lines));
        }
        IncidentDetail::Guidance => {
            let guidance = &fixture[if cleared {
                "clearedGuidance"
            } else {
                "guidance"
            }];
            let text = text(guidance, "text").unwrap_or("No guidance for this model");
            report
                .incident_details
                .push(row("Guidance", vec![text.into()]));
            let location = &fixture["guidanceQuery"]["location"];
            if !cleared && let Some(directory) = location["directory"].as_str() {
                report.guidance_clear = Some(GuidanceClear {
                    target: target.clone(),
                    directory: directory.into(),
                    workspace: location["workspace"].as_str().map(str::to_owned),
                });
            }
        }
    }
    report
}

fn task_duration(entry: &Value) -> String {
    let Some(millis) = entry["duration"]["milliseconds"].as_u64() else {
        return "not reported".into();
    };
    let elapsed = match millis {
        0..60_000 => format!("{}s", millis / 1_000),
        60_000..3_600_000 => format!("{}m{:02}s", millis / 60_000, millis % 60_000 / 1_000),
        _ => format!("{}h {}m", millis / 3_600_000, millis % 3_600_000 / 60_000),
    };
    let elapsed = if entry["duration"]["running"] == true {
        format!("{elapsed} so far, running")
    } else {
        elapsed
    };
    if entry["duration"]["resumed"] == true {
        format!("{elapsed}, resumed, includes idle time")
    } else {
        elapsed
    }
}

fn provider_limit_rows(query: &Query, value: &Value, now: u64) -> Vec<Row> {
    if matches!(query.view, View::Overview | View::Usage) {
        quota_rows(&value["quota"], now, &query.zone)
    } else {
        Vec::new()
    }
}

fn quota_rows(quota: &Value, now: u64, zone: &Zone) -> Vec<Row> {
    let forecast = &quota["forecast"];
    let snapshots = quota_snapshots(quota);
    let providers = quota["providers"].as_array().map_or(&[][..], Vec::as_slice);
    let labels = quota_account_labels(&snapshots);
    snapshots
        .into_iter()
        .zip(labels)
        .map(|(provider, (label, account))| {
            let status = wording::provider_limit_status(provider, now, local_timestamp);
            let success = (text(provider, "status") == Some("available"))
                .then(|| provider["updatedAt"].as_u64())
                .flatten()
                .filter(|at| *at > 0 && *at <= now)
                .map(|at| format!("Last successful read {}", local_timestamp(at)));
            let mut provider_row = row(
                label,
                status
                    .map(|status| status.message)
                    .into_iter()
                    .chain(success)
                    .collect(),
            );
            provider_row.quota = Some(QuotaProvider {
                account,
                status: text(provider, "status").map(str::to_owned),
                windows: matched_quota_windows(provider, providers, forecast, now, zone),
            });
            provider_row
        })
        .collect()
}

fn spend(metrics: &Value) -> Spend {
    covered_spend(metrics["cost"].as_f64(), &metrics["costCoverage"])
}

fn covered_spend(cost: Option<f64>, coverage: &Value) -> Spend {
    if coverage["unpricedRequests"].as_u64().unwrap_or(0) > 0 {
        Spend::Incomplete(cost.unwrap_or(0.))
    } else {
        cost.map_or(Spend::Unreported, Spend::Priced)
    }
}

fn token_figures(metrics: &Value, format: fn(u64) -> String) -> [String; 3] {
    let measured = token_count(metrics).is_some();
    let partial = matches!(coverage(metrics), Some(Coverage::Partial { .. }));
    ["input", "output", "reasoning"].map(|key| {
        match crate::workspace::integer(&metrics["tokens"], key) {
            Ok(n) if measured => bounded_tokens(n, partial, format),
            _ => NOT_REPORTED.into(),
        }
    })
}

#[cfg(test)]
fn ledger(value: &Value, now: u64, range: LedgerRange) -> Ledger {
    ledger_with_offset(value, now, range, 0)
}

fn ledger_with_offset(value: &Value, now: u64, range: LedgerRange, period_offset: u32) -> Ledger {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let daily = &value["daily"];
    let total = &daily["total"];
    let span_days = match range {
        LedgerRange::Days7 => 7_u64,
        LedgerRange::Weeks4 => 28_u64,
    };
    let end_day = (now / DAY).saturating_sub(u64::from(period_offset).saturating_mul(span_days));
    let by_date = entries(&daily["rows"])
        .filter_map(|row| Some((text(row, "key")?.get(..10)?, row)))
        .collect::<std::collections::HashMap<_, _>>();
    let days = if daily.is_object() {
        (end_day.saturating_sub(span_days.saturating_sub(1))..=end_day)
            .map(|day| {
                let date = date_key(day * DAY);
                let row = by_date.get(date.as_str()).copied();
                let (input_tokens, output_tokens) = row.map(token_parts).unwrap_or_default();
                SpendDay {
                    weekday: WEEKDAYS[((day + 4) % 7) as usize],
                    spend: row.map(spend),
                    input_tokens,
                    output_tokens,
                    bounds: row.map(TokenBounds::from_metrics).unwrap_or_default(),
                    date,
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    let models = entries(&value["breakdown"]["rows"])
        .take(OVERVIEW_MODELS)
        .filter_map(|row| {
            let (input, output) = ledger_labels(row);
            Some(ModelSpend {
                name: identity(&row["model"]).or_else(|| text(row, "label").map(str::to_owned))?,
                steps: row["logical"].as_u64().unwrap_or(0),
                input,
                output,
                cost: spend(row),
            })
        })
        .collect();
    let (input, output) = ledger_labels(total);
    let tokens = input
        .zip(output)
        .map(|(input, output)| format!("{input} input · {output} output"));
    Ledger {
        steps: total["logical"].as_u64(),
        tokens,
        cost: spend(total),
        coverage: PriceCoverage::read(total),
        days,
        models,
    }
}

const ESTIMATE_NOTE: &str = "estimate · not a bill";

fn spend_note(metrics: &Value) -> Option<String> {
    let cost = spend(metrics);
    let price_cov = PriceCoverage::read(metrics).map(|cov| cov.label());
    match (&cost, price_cov) {
        (Spend::Incomplete(_), Some(cov)) => Some(format!("{} · {cov}", cost.label())),
        (Spend::Incomplete(_), None) => Some(cost.label()),
        (Spend::Priced(_), Some(cov)) => Some(cov),
        (Spend::Priced(_), None) => Some(cost.label()),
        (Spend::Unreported, Some(cov)) => Some(cov),
        (Spend::Unreported, None) => None,
    }
}

const NOT_REPORTED: &str = "not reported";

fn short_decimal(value: f64) -> String {
    let text = grouped_decimal((value * 10.).round() / 10., 1);
    text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

fn rate_label(value: &Value) -> String {
    value.as_f64().map_or_else(
        || NOT_REPORTED.into(),
        |rate| {
            if rate >= 100. {
                format!("{} tok/s", grouped_decimal(rate.round(), 0))
            } else {
                format!("{} tok/s", short_decimal(rate))
            }
        },
    )
}

fn latency_label(value: &Value) -> String {
    value.as_f64().map_or_else(
        || NOT_REPORTED.into(),
        |ms| {
            if ms < 1_000. {
                format!("{} ms", grouped_decimal(ms, 0))
            } else {
                format!("{} s", short_decimal(ms / 1_000.))
            }
        },
    )
}

fn exact_count(value: &Value) -> String {
    value.as_u64().map_or_else(
        || NOT_REPORTED.into(),
        |count| grouped_decimal(count as f64, 0),
    )
}

fn percentiles(label: &str, speed: &Value, p50: &str, p95: &str) -> String {
    format!(
        "{label} p50 {} · p95 {}",
        latency_label(&speed[p50]),
        latency_label(&speed[p95])
    )
}

fn finished_requests(outcomes: &Value) -> Option<(u64, u64)> {
    let failed = outcomes["failed"].as_u64()?;
    let finished = outcomes["completed"].as_u64()? + failed + outcomes["cancelled"].as_u64()?;
    Some((finished, failed))
}

fn performance_rows(query: &Query, value: &Value, now: u64) -> Vec<Row> {
    let live = &value["live"];
    let live_rate = match live["active"].as_u64() {
        Some(0) => "Idle".into(),
        _ => {
            let latest = entries(&live["history"])
                .rev()
                .map(|point| &point["outputTokensPerSecond"])
                .find(|rate| rate.is_number());
            let rate = Some(&live["outputTokensPerSecond"])
                .filter(|rate| rate.is_number())
                .or(latest);
            rate.map_or_else(
                || NOT_REPORTED.into(),
                |rate| format!("≈ {}", rate_label(rate)),
            )
        }
    };
    let live_lines = if live.is_object() {
        vec![
            format!(
                "Active generations {} · {} streaming",
                exact_count(&live["active"]),
                exact_count(&live["streaming"])
            ),
            format!("Live output {live_rate}"),
        ]
    } else {
        vec!["Live generation not reported".into()]
    };
    let mut rows = vec![row("Live generation", live_lines)];
    rows.extend(entries(&live["models"]).filter_map(|entry| {
        Some(row(
            format!("Active · {}", identity(&entry["model"])?),
            vec![format!(
                "{} active · {} streaming · {}",
                exact_count(&entry["active"]),
                exact_count(&entry["streaming"]),
                rate_label(&entry["outputTokensPerSecond"])
            )],
        ))
    }));
    rows.extend(month_rows(&value["thisMonth"]));
    let today = query.zone.day(now);
    let days: Vec<_> = (0..query.stats_days())
        .map(|back| {
            let date = date_key(today.saturating_sub(back) * DAY);
            let day = entries(&value["daily"]["rows"])
                .find(|day| text(day, "key").is_some_and(|key| key.starts_with(&date)));
            (date, day)
        })
        .collect();
    if days.iter().all(|(_, day)| day.is_none()) {
        let window = match query.stats_days() {
            1 => "Today".into(),
            count => format!("Last {count} days"),
        };
        rows.push(row(window, vec!["No requests in this window".into()]));
    } else {
        rows.extend(days.into_iter().map(|(date, day)| {
            let lines = day.map_or_else(|| vec!["No requests on this day".into()], day_lines);
            row(date, lines)
        }));
    }
    rows
}

fn day_lines(day: &Value) -> Vec<String> {
    let speed = &day["speed"];
    let compact = |count| compact_count(count as f64);
    let [(_, read), (_, write)] = cache_figures(day, compact);
    let [input, output, reasoning] = token_figures(day, compact);
    let error_rate = finished_requests(&day["outcomes"])
        .filter(|(finished, _)| *finished > 0 && day["logical"].as_u64() == Some(*finished))
        .map_or_else(
            || NOT_REPORTED.into(),
            |(finished, failed)| {
                format!("{}%", short_decimal(failed as f64 / finished as f64 * 100.))
            },
        );
    vec![
        format!("Requests {}", exact_count(&day["physical"])),
        format!(
            "Tokens input {input} · output {output} · reasoning {reasoning} · cache read {read} · cache write {write}"
        ),
        percentiles(
            "Time to first output",
            speed,
            "firstOutputP50Ms",
            "firstOutputP95Ms",
        ),
        percentiles("Request latency", speed, "totalP50Ms", "totalP95Ms"),
        format!("Error rate {error_rate}"),
        format!(
            "Output throughput {}",
            rate_label(&speed["outputTokensPerSecond"])
        ),
        format!(
            "Average concurrency {}",
            day["concurrency"]
                .as_f64()
                .map_or_else(|| NOT_REPORTED.into(), short_decimal)
        ),
    ]
}

fn month_rows(month: &Value) -> Vec<Row> {
    let report = &month["monthly"];
    if !report.is_object() {
        let state = if month["status"] == "failed" {
            "Could not be read. Refresh to try again."
        } else {
            "Still being prepared. Refresh to read it again."
        };
        return vec![row("This month", vec![state.into()])];
    }
    let total = &report["total"];
    let speed = &report["speed"];
    let average = if speed["generationSamples"].as_u64().unwrap_or(0) > 0 {
        rate_label(&speed["meanTokensPerSecond"])
    } else {
        NOT_REPORTED.into()
    };
    let [input, output, reasoning] = token_figures(total, wording::grouped);
    let [(_, cache_read), (_, cache_write)] = cache_figures(total, wording::grouped);
    let note = match text(total, "costProvenance") {
        Some("current_catalog") => "Estimate at current catalog prices",
        Some("recorded") => "Recorded provider cost",
        _ => ESTIMATE_NOTE,
    };
    let outcomes = &total["outcomes"];
    let outcomes = finished_requests(outcomes).map_or_else(
        || NOT_REPORTED.into(),
        |_| {
            format!(
                "{} completed · {} failed · {} cancelled",
                exact_count(&outcomes["completed"]),
                exact_count(&outcomes["failed"]),
                exact_count(&outcomes["cancelled"])
            )
        },
    );
    let mut lines: Vec<String> = token_note(total).into_iter().collect();
    lines.extend([
        format!("Average generation speed {average}"),
        percentiles(
            "Time to first output",
            speed,
            "firstOutputP50Ms",
            "firstOutputP95Ms",
        ),
        format!("Requests {}", exact_count(&total["physical"])),
        format!("Tokens {input} in · {output} out · {reasoning} reasoning"),
        format!("Cache hit {}", cache_hit(total)),
        format!("Cache read {cache_read} · written {cache_write}"),
        format!("Cost {} · {note}", spend(total).label()),
        format!("Request outcomes {outcomes}"),
    ]);
    let mut rows = vec![row("This month", lines)];
    let mut models: Vec<_> = entries(&report["rows"])
        .filter_map(|model| Some((model["speed"]["meanTokensPerSecond"].as_f64()?, model)))
        .collect();
    models.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| text(a.1, "key").cmp(&text(b.1, "key")))
    });
    rows.extend(models.into_iter().take(8).filter_map(|(_, model)| {
        let name = identity(&model["model"]).or_else(|| text(model, "label").map(str::to_owned))?;
        Some(row(
            format!("Model speed this month · {name}"),
            vec![format!(
                "{} · P95 first output {} · {} requests",
                rate_label(&model["speed"]["meanTokensPerSecond"]),
                latency_label(&model["speed"]["firstOutputP95Ms"]),
                exact_count(&model["physical"])
            )],
        ))
    }));
    rows
}

fn bar_from_entry(entry: &Value, label: String, group: Option<&str>) -> ReportBar {
    let (input, output) = token_parts(entry);
    let tokens_reported = input.is_some() || output.is_some();
    let input_tokens = input.unwrap_or(0);
    let output_tokens = output.unwrap_or(0);
    let total_tokens = input_tokens.saturating_add(output_tokens);
    let dimensions = &entry["dimensions"];
    let key = text(entry, "key").map(str::to_owned);
    let workspace = text(dimensions, "workspaceID")
        .or_else(|| text(dimensions, "workspace"))
        .map(str::to_owned);
    let session_id = match group {
        Some("session") => key.clone(),
        Some("prompt") => text(&dimensions["anchor"], "sessionID").map(str::to_owned),
        Some("task") => text(dimensions, "sessionID").map(str::to_owned),
        _ => None,
    };
    ReportBar {
        label,
        input_tokens,
        output_tokens,
        total_tokens,
        tokens_reported,
        bounds: TokenBounds::report(entry, total_tokens),
        cost: spend(entry),
        requests: entry["logical"].as_u64().unwrap_or(0),
        key,
        workspace,
        session_id,
    }
}

fn feature_report(dashboard: &Value) -> Read<Arc<feature_value::Report>> {
    let Some(features) = dashboard.get("features") else {
        return Read::Unavailable;
    };
    let Some(mut report) = ycoding_schema::parse_json(&features.to_string())
        .ok()
        .and_then(|value| feature_value::Report::decode(&value).ok())
    else {
        return Read::Failed("The feature report could not be read. Use Refresh to retry.".into());
    };
    if report.revision.as_str() != dashboard["revision"].as_str()
        || dashboard["asOf"].as_i64() != Some(report.as_of.get())
    {
        return Read::Failed(
            "The feature report is for a different Usage update. Use Refresh to retry.".into(),
        );
    }
    for row in &mut report.rows {
        if !row.id.as_str().is_some_and(|id| {
            id.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        }) {
            return Read::Failed(
                "The feature report has an invalid ID. Use Refresh to retry.".into(),
            );
        }
        for field in [
            &mut row.label,
            &mut row.coverage,
            &mut row.status,
            &mut row.basis,
            &mut row.unit,
            &mut row.receipt,
        ]
        .into_iter()
        .chain(
            [
                &mut row.reason,
                &mut row.cost_basis,
                &mut row.uncertainty,
                &mut row.provider_id,
                &mut row.model_id,
                &mut row.route,
                &mut row.build,
                &mut row.task_class,
            ]
            .into_iter()
            .flatten(),
        )
        .chain(row.arms.iter_mut().flatten().map(|arm| &mut arm.name))
        {
            *field = crate::view::safe_text(field.as_str().unwrap_or_default()).into();
        }
    }
    Read::Ready(Arc::new(report))
}

fn period_page<'a>(
    section: &'a Value,
    group: &str,
    offset: u64,
    limit: usize,
) -> Option<(&'a [Value], u64)> {
    let rows = section["rows"].as_array()?;
    let count = section["rowCount"].as_u64()?;
    let logical = section["total"]["logical"].as_u64()?;
    let remaining = count.checked_sub(offset)?;
    let next = if remaining > limit as u64 {
        section["nextOffset"].as_u64()? == offset + limit as u64
    } else {
        section["nextOffset"].is_null()
    };
    if section["scope"] != "backend"
        || section["group"] != group
        || rows.len() as u64 != remaining.min(limit as u64)
        || !next
        || count > logical
    {
        return None;
    }
    let mut keys = std::collections::HashSet::with_capacity(rows.len());
    let mut sum = 0u64;
    for entry in rows {
        let steps = entry["logical"].as_u64()?;
        if steps == 0
            || !keys.insert(text(entry, "key")?)
            || text(entry, "label")?.trim().is_empty()
        {
            return None;
        }
        sum = sum.checked_add(steps)?;
    }
    let omitted = count - rows.len() as u64;
    let unshown = logical.checked_sub(sum)?;
    if unshown < omitted || omitted == 0 && unshown != 0 {
        return None;
    }
    Some((rows, count))
}

enum Period {
    Empty,
    Peak(String, u64),
    Providers(Vec<(String, u64)>, u64),
}

fn period_comparison(query: &Query, value: &Value) -> Option<Period> {
    let (slot, group, limit) = query.period_slot()?;
    let main = &value["breakdown"];
    let extra = &value[slot];
    let (primary, count) = period_page(main, query.group_key()?, query.offset, REPORT_PAGE_SIZE)?;
    let (rows, groups) = period_page(extra, group, 0, limit)?;
    if main["total"] != extra["total"] {
        return None;
    }
    if groups == 0 {
        return Some(Period::Empty);
    }
    if query.view == View::Hourly {
        let peak = rows.first()?;
        let key = text(peak, "key")?;
        let requests = peak["logical"].as_u64()?;
        if count != groups {
            return None;
        }
        let mut found = false;
        for row in primary {
            let steps = row["logical"].as_u64()?;
            if steps > requests || steps == requests && text(row, "key")? < key {
                return None;
            }
            if row["key"] == key {
                if steps != requests || row["label"] != peak["label"] {
                    return None;
                }
                found = true;
            }
        }
        if !found && count == primary.len() as u64 {
            return None;
        }
        return Some(Period::Peak(
            crate::view::safe_text(text(peak, "label")?),
            requests,
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(rows.len());
    let mut providers = Vec::with_capacity(rows.len());
    for row in rows {
        let dimensions = &row["dimensions"];
        let id = text(dimensions, "providerID")?;
        if dimensions["group"] != "provider"
            || id.trim().is_empty()
            || query.filters[0]
                .as_deref()
                .is_some_and(|selected| selected != id)
            || !seen.insert(id)
        {
            return None;
        }
        providers.push((crate::view::safe_text(id), row["logical"].as_u64()?));
    }
    Some(Period::Providers(providers, groups))
}

fn step_unit(count: u64) -> &'static str {
    if count == 1 { "step" } else { "steps" }
}

fn calendar_summary(query: &Query, value: &Value, report: &mut Report, now: u64) -> ReportSummary {
    let main = &value["breakdown"];
    let total = &main["total"];
    let hourly = query.view == View::Hourly;
    let mut summary = if hourly {
        ReportSummary {
            primary_caption: "Busiest hour".into(),
            primary_value: NOT_REPORTED.into(),
            primary_note: spend_note(total),
            secondary_caption: "Peak requests".into(),
            secondary_value: NOT_REPORTED.into(),
            secondary_note: total["logical"]
                .as_u64()
                .filter(|n| *n > 0)
                .map(|n| format!("{} total {}", wording::grouped(n), step_unit(n))),
        }
    } else {
        ReportSummary {
            primary_caption: "Monthly spend".into(),
            primary_value: spend(total).label(),
            primary_note: PriceCoverage::read(total).map(|cov| cov.label()),
            secondary_caption: "Providers".into(),
            secondary_value: NOT_REPORTED.into(),
            secondary_note: main["rowCount"].as_u64().filter(|n| *n > 0).and_then(|n| {
                let steps = total["logical"].as_u64().filter(|steps| *steps > 0)?;
                Some(format!(
                    "{} {} · {} {}",
                    wording::grouped(n),
                    if n == 1 { "month" } else { "months" },
                    wording::grouped(steps),
                    step_unit(steps)
                ))
            }),
        }
    };
    match period_comparison(query, value) {
        Some(Period::Peak(label, requests)) => {
            summary.primary_value = label;
            summary.secondary_value = wording::grouped(requests);
        }
        Some(Period::Providers(providers, count)) => {
            let shown = providers.len() as u64;
            summary.secondary_value = wording::grouped(count);
            report.providers = providers;
            if shown < count {
                if report.freshness != Freshness::Stale {
                    report.freshness = Freshness::Partial;
                }
                report.status = Some(format!(
                    "Showing {shown} of {} providers for the selected period.",
                    wording::grouped(count)
                ));
            }
        }
        Some(Period::Empty) if report.freshness == Freshness::Empty => {
            report.status = Some(query.empty_period(now));
            if hourly {
                summary.primary_value = "No usage".into();
                summary.secondary_note = Some("0 total steps".into());
            } else {
                summary.secondary_caption = "Months".into();
                summary.secondary_note = Some("0 steps".into());
            }
            summary.secondary_value = "0".into();
        }
        Some(Period::Empty) => {}
        None => {
            if report.freshness != Freshness::Stale {
                report.freshness = Freshness::Partial;
            }
            report.preparing = query
                .period_slot()
                .is_some_and(|(slot, _, _)| value[slot].is_null());
            let subject = if hourly {
                "Peak requests"
            } else {
                "Provider counts"
            };
            report.status = Some(format!(
                "{subject} unavailable for the selected period. Refresh to retry."
            ));
        }
    }
    summary
}

pub(crate) fn present(query: &Query, value: &Value, now: u64) -> Report {
    let mut report = Report::default();
    if query.view == View::Incidents {
        if !value["rows"].is_array() || !value["groups"].is_u64() {
            report.freshness = Freshness::Unavailable;
            report.status = Some("Incidents could not be read. Refresh to retry.".into());
            return report;
        }
        report.rows = entries(&value["rows"])
            .take(INCIDENT_PAGE_SIZE as usize)
            .filter_map(|incident| {
                let target = IncidentTarget {
                    provider: text(incident, "providerID")?.into(),
                    model: text(incident, "modelID")?.into(),
                    agent: text(incident, "agent").map(str::to_owned),
                };
                let mut lines = record(
                    incident,
                    &[
                        ("fallbacks", "Fallbacks"),
                        ("escalated", "Escalated"),
                        ("rejected", "Rejected"),
                    ],
                );
                if let Some(last) = incident["last"].as_u64() {
                    lines.push(format!("Last {}", local_timestamp(last)));
                }
                let mut entry = row(target.label(), lines);
                entry.incident = Some(target);
                Some(entry)
            })
            .collect();
        let next = query.offset.saturating_add(INCIDENT_PAGE_SIZE);
        report.next = value["groups"]
            .as_u64()
            .filter(|groups| next < *groups)
            .map(|_| next);
        let groups = value["groups"].as_u64().unwrap_or_default();
        report.bars = entries(&value["rows"])
            .take(8)
            .filter_map(|incident| {
                let provider = text(incident, "providerID")?;
                let model = text(incident, "modelID")?;
                let label = text(incident, "agent").map_or_else(
                    || format!("{provider}/{model}"),
                    |agent| format!("{model} · {agent}"),
                );
                let requests = incident["fallbacks"].as_u64().unwrap_or(0)
                    + incident["escalated"].as_u64().unwrap_or(0)
                    + incident["rejected"].as_u64().unwrap_or(0);
                Some(ReportBar {
                    label,
                    input_tokens: 0,
                    output_tokens: 0,
                    total_tokens: 0,
                    tokens_reported: false,
                    bounds: TokenBounds::Complete,
                    cost: Spend::Unreported,
                    requests: requests.max(1),
                    key: None,
                    workspace: None,
                    session_id: None,
                })
            })
            .collect();
        report.summary = Some(ReportSummary {
            primary_caption: "Model incidents".into(),
            primary_value: wording::grouped(groups),
            primary_note: None,
            secondary_caption: "Showing".into(),
            secondary_value: report.rows.len().to_string(),
            secondary_note: None,
        });
        report.freshness = if groups == 0 && report.rows.is_empty() {
            report.status = Some("No incidents reported for this range.".into());
            Freshness::Empty
        } else if query.offset > 0 || report.rows.len() as u64 != groups {
            report.status = Some(format!(
                "Showing {} of {groups} incident groups",
                report.rows.len()
            ));
            Freshness::Partial
        } else {
            Freshness::Unknown
        };
        return report;
    }
    match text(value, "status") {
        Some("ready") => {}
        Some("preparing") => {
            report.preparing = true;
            report.freshness = Freshness::Loading;
            if query.view == View::Overview {
                report.features = Read::Loading;
            }
            report.status = Some(
                text(value, "notice")
                    .unwrap_or("This report is still being prepared on this machine. Refresh to read it again.")
                    .into(),
            );
            report.rows = provider_limit_rows(query, value, now);
            return report;
        }
        _ => {
            report.freshness = Freshness::Unavailable;
            report.status = Some(
                text(value, "message")
                    .unwrap_or("Usage could not be loaded. Refresh to retry.")
                    .into(),
            );
            report.rows = provider_limit_rows(query, value, now);
            return report;
        }
    }
    let slots: &[&str] = match query.view {
        View::Overview => &["daily", "breakdown"],
        View::Stats => &["daily", "monthly", "breakdown"],
        View::Usage | View::Incidents => &[],
        _ => &["breakdown"],
    };
    let missing = slots.iter().any(|slot| !value[*slot].is_object());
    let quota = &value["quota"];
    let uses_quota = matches!(query.view, View::Overview | View::Usage);
    let providers = quota_snapshots(quota);
    let total = match query.view {
        View::Overview | View::Stats => &value["daily"]["total"],
        View::Usage => &value["summary"],
        _ => &value["breakdown"]["total"],
    };
    let provider_failed = providers
        .iter()
        .any(|item| matches!(text(item, "status"), Some("unauthorized" | "error")));
    report.freshness = if value["backfilling"] == true {
        Freshness::Stale
    } else if missing {
        Freshness::Partial
    } else if query.view == View::Usage && quota["status"] == "preparing" {
        Freshness::Loading
    } else if query.view == View::Usage && quota["status"] != "ready" {
        Freshness::Unavailable
    } else if uses_quota && (quota["status"] != "ready" || provider_failed) {
        Freshness::Partial
    } else if uses_quota && providers.iter().any(|item| item["status"] == "stale") {
        Freshness::Stale
    } else if (query.view == View::Overview
        && value["breakdown"]["rows"]
            .as_array()
            .is_some_and(|rows| rows.len() > OVERVIEW_MODELS))
        || query.view == View::Usage && !quota["forecast"]["localRates"].is_array()
        || matches!(coverage(total), Some(Coverage::Partial { .. }))
    {
        Freshness::Partial
    } else if total["logical"] == 0
        && (!uses_quota || quota["providers"].is_array() && providers.is_empty())
    {
        Freshness::Empty
    } else if text(value, "revision").is_some_and(|revision| !revision.is_empty()) {
        let timestamp = if query.view == View::Usage {
            providers
                .iter()
                .filter_map(|item| item["updatedAt"].as_u64())
                .min()
        } else {
            value["asOf"].as_u64()
        };
        timestamp
            .filter(|at| *at > 0 && *at <= now)
            .map_or(Freshness::Unknown, Freshness::Snapshot)
    } else {
        Freshness::Unknown
    };
    if missing {
        report.preparing = true;
        report.status = Some(
            "These sections are still being prepared on this machine. Refresh to read them again."
                .into(),
        );
    }
    match query.view {
        View::Overview => {
            report.features = feature_report(value);
            let live = &value["live"];
            let mut live_metrics = record(
                live,
                &[
                    ("active", "Active"),
                    ("streaming", "Streaming"),
                    ("outputTokensPerSecond", "Output tok/s"),
                ],
            );
            if let Some(trend) = speed_trend(&live["history"]) {
                live_metrics.push(format!("Rate trend {trend}"));
            }
            report.rows.push(row("Live generation", live_metrics));
            report
                .rows
                .extend(entries(&live["models"]).filter_map(|entry| {
                    Some(row(
                        identity(&entry["model"])?,
                        record(
                            entry,
                            &[
                                ("active", "Active"),
                                ("streaming", "Streaming"),
                                ("outputTokensPerSecond", "Output tok/s"),
                            ],
                        ),
                    ))
                }));
            report
                .rows
                .extend(quota_rows(&value["quota"], now, &query.zone));
            let overview_ledger =
                ledger_with_offset(value, now, query.ledger_range, query.period_offset);
            report.summary = Some(ReportSummary {
                primary_caption: "Total spend".into(),
                primary_value: overview_ledger.cost.label(),
                primary_note: Some(overview_ledger.coverage.map_or_else(
                    || ESTIMATE_NOTE.to_owned(),
                    |cov| format!("{ESTIMATE_NOTE} · {}", cov.label()),
                )),
                secondary_caption: "Recorded steps".into(),
                secondary_value: overview_ledger
                    .steps
                    .map_or_else(|| "No steps".into(), wording::grouped),
                secondary_note: overview_ledger.tokens.clone(),
            });
            report.ledger = Some(overview_ledger);
        }
        View::Usage => {
            let quota = &value["quota"];
            let forecast = &quota["forecast"];
            report.rows = quota_rows(quota, now, &query.zone);
            let provider_count = report.rows.len();
            report.summary = Some(ReportSummary {
                primary_caption: "Quota checks".into(),
                primary_value: "Not loaded".into(),
                primary_note: None,
                secondary_caption: "Providers".into(),
                secondary_value: provider_count.to_string(),
                secondary_note: None,
            });
            let has_provider_quotas = !report.rows.is_empty();
            let local = forecast["localRates"].as_array();
            let rates: Vec<_> = local
                .into_iter()
                .flatten()
                .filter_map(recorded_rate_row)
                .collect();
            let scope = match text(forecast, "localScope") {
                Some("backend") => " · Backend",
                Some("location") => " · Location",
                _ => "",
            };
            let availability = if local.is_none() {
                Some("Recorded consumption was not included in this report.".into())
            } else if rates.is_empty() {
                Some("No recorded consumption".into())
            } else {
                None
            };
            report.recorded_consumption = Some(row(
                format!("Recorded consumption{scope}"),
                availability.into_iter().collect(),
            ));
            report.rows.extend(rates);
            report.status = match text(quota, "status") {
                Some("preparing") => {
                    report.preparing = true;
                    Some("Checking provider limits".into())
                }
                Some("ready") if has_provider_quotas => None,
                Some("ready") => Some("No provider accounts are configured.".into()),
                _ => Some("Provider limits could not be loaded. Use Refresh to try again.".into()),
            };
        }
        View::Stats => {
            let daily = &value["daily"];
            if !daily.is_object() {
                return report;
            }
            report.activity = activity(daily, now);
            let (current, longest) = streaks(&report.activity);
            let active = report.activity.iter().filter(|day| day.tokens > 0).count();
            let busiest = entries(&daily["rows"]).fold(None, |best: Option<&Value>, candidate| {
                if best.is_none_or(|best| token_count(candidate) > token_count(best)) {
                    Some(candidate)
                } else {
                    best
                }
            });
            report.rows.extend(performance_rows(query, value, now));
            let total = &daily["total"];
            let mut totals: Vec<_> = token_note(total).into_iter().collect();
            if let Some(tokens) = stats_tokens(total) {
                totals.push(format!("Total tokens {tokens}"));
            }
            match spend(total) {
                Spend::Unreported => {}
                Spend::Priced(cost) if cost >= 100_000. => {
                    totals.push(format!("Total cost ${}", stats_count(cost as u64)));
                }
                cost => totals.push(format!("Total cost {}", cost.label())),
            }
            report.rows.push(row("Total", totals));
            let day_label = |count| if count == 1 { "day" } else { "days" };
            report.rows.push(row(
                "Activity",
                vec![
                    format!("Active days {active}/{}", report.activity.len()),
                    format!("Current streak {current} {}", day_label(current)),
                    format!("Longest streak {longest} {}", day_label(longest)),
                    busiest
                        .and_then(|day| {
                            let date = text(day, "key")?.get(..10)?;
                            Some(stats_tokens(day).map_or_else(
                                || format!("Busiest day {date}"),
                                |tokens| format!("Busiest day {date} · {tokens} tokens"),
                            ))
                        })
                        .unwrap_or_else(|| "Busiest day No usage yet".into()),
                ],
            ));
            report.rows.push(row(
                "History",
                vec![if busiest.is_some() {
                    "Retained history only; missing days do not prove inactivity.".into()
                } else {
                    "No usage recorded in the last 52 weeks.".into()
                }],
            ));
            let favorite = entries(&value["monthly"]["rows"])
                .next()
                .and_then(|model| {
                    identity(&model["model"]).or_else(|| text(model, "label").map(str::to_owned))
                })
                .unwrap_or_else(|| {
                    if value["monthly"].is_object() {
                        "No usage yet"
                    } else {
                        "Monthly models were not included in this report"
                    }
                    .into()
                });
            report.rows.push(row("Favorite model", vec![favorite]));
            if let Some(sessions) = value_label(&value["breakdown"]["rowCount"]) {
                report.rows.push(row("Sessions", vec![sessions]));
            }
            let window_start =
                date_key(query.zone.day(now).saturating_sub(query.stats_days() - 1) * DAY);
            report.bars = entries(&daily["rows"])
                .filter(|entry| text(entry, "key").is_some_and(|key| key >= window_start.as_str()))
                .filter_map(|entry| {
                    let label = text(entry, "key")
                        .and_then(|key| key.get(5..10))
                        .or_else(|| text(entry, "label"))?
                        .to_owned();
                    Some(bar_from_entry(entry, label, Some("day")))
                })
                .collect();
            report.summary = Some(ReportSummary {
                primary_caption: "Total tokens".into(),
                primary_value: stats_tokens(total).unwrap_or_else(|| "No token counts".into()),
                primary_note: spend_note(total),
                secondary_caption: "Active days".into(),
                secondary_value: format!("{active}/{}", report.activity.len()),
                secondary_note: Some(format!("Longest streak {longest} {}", day_label(longest))),
            });
        }
        _ => {
            let breakdown = &value["breakdown"];
            if query.period_slot().is_some()
                && (text(breakdown, "scope").is_some_and(|scope| scope != "backend")
                    || text(breakdown, "group")
                        .is_some_and(|group| Some(group) != query.group_key()))
            {
                report.freshness = Freshness::Unavailable;
                report.status =
                    Some("The report does not match the selected scope. Refresh to retry.".into());
                return report;
            }
            report.next = breakdown["nextOffset"]
                .as_u64()
                .filter(|next| *next > query.offset);
            if breakdown["rows"]
                .as_array()
                .is_some_and(|rows| rows.len() > REPORT_PAGE_SIZE)
            {
                let next = query.offset.saturating_add(REPORT_PAGE_SIZE as u64);
                report.next = (next > query.offset).then_some(next);
                if report.freshness != Freshness::Stale {
                    report.freshness = Freshness::Partial;
                }
            }
            if breakdown.is_object() {
                if query.period_slot().is_none()
                    && report.freshness == Freshness::Empty
                    && breakdown["rowCount"] == 0
                    && breakdown["rows"].as_array().is_some_and(Vec::is_empty)
                {
                    report.status = Some(query.empty_period(now));
                }
                let group = query.group_key();
                let request_accounting = matches!(group, Some("prompt" | "task"));
                let inclusive = if group == Some("task") {
                    " (inclusive)"
                } else {
                    ""
                };
                let report_metrics = if request_accounting {
                    accounting_metrics
                } else {
                    metrics
                };
                let breakdown_total = &breakdown["total"];
                let row_count = breakdown["rowCount"]
                    .as_u64()
                    .or_else(|| breakdown["rows"].as_array().map(|rows| rows.len() as u64))
                    .unwrap_or(0);
                let mut bars = Vec::new();
                report.rows.push(row(
                    format!("Total{inclusive}"),
                    report_metrics(breakdown_total),
                ));
                report.rows.extend(
                    entries(&breakdown["rows"])
                        .take(REPORT_PAGE_SIZE)
                        .enumerate()
                        .filter_map(|(position, entry)| {
                            let retained_key = text(entry, "key").filter(|_| !request_accounting);
                            let rendered = entry["label"].as_str();
                            let name = match (group, retained_key, rendered) {
                                (Some("session"), Some(key), label)
                                    if label.is_none_or(|label| {
                                        label.trim().is_empty() || label == key
                                    }) =>
                                {
                                    format!("Session {key}")
                                }
                                (Some("project"), Some(key), label)
                                    if label.is_none_or(|label| label.trim().is_empty()) =>
                                {
                                    key.into()
                                }
                                (Some("prompt"), _, label)
                                    if entry["dimensions"]["anchor"].is_object()
                                        || label.is_some_and(|label| label.starts_with("msg_")) =>
                                {
                                    ycoding_client::wording::prompt_label(
                                        None,
                                        query.offset as usize + position + 1,
                                    )
                                }
                                _ => identity(&entry["model"])
                                    .or_else(|| text(entry, "label").map(str::to_owned))?,
                            };
                            if bars.len() < 12 {
                                bars.push(bar_from_entry(entry, name.clone(), group));
                            }
                            let mut lines = report_metrics(entry);
                            let dimensions = &entry["dimensions"];
                            if request_accounting && text(dimensions, "group") == group {
                                match text(dimensions, "attribution") {
                                    Some("complete") => lines.push("Complete attribution".into()),
                                    Some("partial") => lines.push("Partial attribution".into()),
                                    Some("unattributed") => lines.push("Unattributed usage".into()),
                                    _ => {}
                                }
                            }
                            if query.view == View::Tasks && text(dimensions, "sessionID").is_some()
                            {
                                lines.push(format!("Duration: {}", task_duration(entry)));
                                let owner = &entry["owner"];
                                let id = text(owner, "sessionID");
                                if let Some(id) = id {
                                    let name = text(owner, "title")
                                        .filter(|title| !title.is_empty())
                                        .unwrap_or(id);
                                    lines.push(format!("Owner: {name}"));
                                }
                                if let Some(session) = text(dimensions, "sessionID") {
                                    report.task_links.push(TaskLink {
                                        session: session.into(),
                                        owner: id
                                            .filter(|_| owner["title"].is_string())
                                            .map(str::to_owned),
                                    });
                                }
                            }
                            for (key, label) in [
                                ("main", "Main"),
                                ("children", "Children"),
                                ("helpers", "Helpers"),
                            ] {
                                let contribution = report_metrics(&entry[key]);
                                if !contribution.is_empty() {
                                    lines.push(format!(
                                        "{label}{} · {}",
                                        if query.view == View::Tasks {
                                            " (inclusive)"
                                        } else {
                                            ""
                                        },
                                        contribution.join(" · ")
                                    ));
                                }
                            }
                            let mut row = row(format!("{name}{inclusive}"), lines);
                            if request_accounting && text(dimensions, "group") == group {
                                row.accounting = AccountingTarget::from_dimensions(dimensions);
                            }
                            if let Some(key) = retained_key {
                                let mut lines = pricing_metrics(entry, true);
                                if let Some(workspace) = text(dimensions, "workspaceID")
                                    .or_else(|| text(dimensions, "workspace"))
                                {
                                    lines.push(format!("Workspace {workspace}"));
                                }
                                if let Some(variant) = text(&entry["model"], "variant") {
                                    lines.push(format!("Selected effort {variant}"));
                                }
                                match text(dimensions, "profileState") {
                                    Some("provider-default") => {
                                        lines.push("Provider default at request time".into())
                                    }
                                    Some("recorded") => lines.push("Recorded profile".into()),
                                    _ => {}
                                }
                                if lines.iter().any(|line| line.contains('≥')) {
                                    let missing = match (
                                        entry["cacheReadReported"] != true,
                                        entry["cacheWriteReported"] != true,
                                    ) {
                                        (true, true) => "cache read and write counts",
                                        (true, false) => "cache read counts",
                                        (false, true) => "cache write counts",
                                        (false, false) => "token counts",
                                    };
                                    lines.push(format!(
                                        "≥ marks a lower bound: some {missing} are missing."
                                    ));
                                }
                                row.detail = Some(RowDetail {
                                    key: key.into(),
                                    lines,
                                });
                            }
                            Some(row)
                        }),
                );
                let top_label = bars
                    .first()
                    .map(|bar| bar.label.clone())
                    .unwrap_or_else(|| "No usage".into());
                let total_spend = spend(breakdown_total).label();
                let cost_note = spend_note(breakdown_total);
                let steps_label = breakdown_total["logical"]
                    .as_u64()
                    .map(|count| format!("{} {}", wording::grouped(count), step_unit(count)));
                let summary = match query.view {
                    View::Models => ReportSummary {
                        primary_caption: "Top model".into(),
                        primary_value: top_label,
                        primary_note: cost_note,
                        secondary_caption: "Models".into(),
                        secondary_value: wording::grouped(row_count),
                        secondary_note: steps_label,
                    },
                    View::Daily => ReportSummary {
                        primary_caption: "Total spend".into(),
                        primary_value: total_spend,
                        primary_note: PriceCoverage::read(breakdown_total).map(|cov| cov.label()),
                        secondary_caption: "Active days".into(),
                        secondary_value: wording::grouped(row_count),
                        secondary_note: steps_label,
                    },
                    View::Hourly | View::Monthly if query.period_slot().is_some() => {
                        calendar_summary(query, value, &mut report, now)
                    }
                    View::Sessions => ReportSummary {
                        primary_caption: "Sessions".into(),
                        primary_value: wording::grouped(row_count),
                        primary_note: steps_label,
                        secondary_caption: "Total spend".into(),
                        secondary_value: total_spend,
                        secondary_note: PriceCoverage::read(breakdown_total).map(|cov| cov.label()),
                    },
                    View::Projects => ReportSummary {
                        primary_caption: "Projects".into(),
                        primary_value: wording::grouped(row_count),
                        primary_note: steps_label,
                        secondary_caption: "Total spend".into(),
                        secondary_value: total_spend,
                        secondary_note: PriceCoverage::read(breakdown_total).map(|cov| cov.label()),
                    },
                    View::Agents => ReportSummary {
                        primary_caption: "Agents".into(),
                        primary_value: wording::grouped(row_count),
                        primary_note: Some("Direct and descendant totals kept separate".into()),
                        secondary_caption: "Total spend".into(),
                        secondary_value: total_spend,
                        secondary_note: PriceCoverage::read(breakdown_total).map(|cov| cov.label()),
                    },
                    View::Prompts => ReportSummary {
                        primary_caption: "Prompts".into(),
                        primary_value: wording::grouped(row_count),
                        primary_note: Some("Retained request records".into()),
                        secondary_caption: "Total spend".into(),
                        secondary_value: total_spend,
                        secondary_note: PriceCoverage::read(breakdown_total).map(|cov| cov.label()),
                    },
                    View::Tasks => ReportSummary {
                        primary_caption: "Tasks".into(),
                        primary_value: wording::grouped(row_count),
                        primary_note: Some("Inclusive of descendant work".into()),
                        secondary_caption: "Total spend".into(),
                        secondary_value: total_spend,
                        secondary_note: PriceCoverage::read(breakdown_total).map(|cov| cov.label()),
                    },
                    _ => ReportSummary {
                        primary_caption: "Total spend".into(),
                        primary_value: total_spend,
                        primary_note: PriceCoverage::read(breakdown_total).map(|cov| cov.label()),
                        secondary_caption: "Rows".into(),
                        secondary_value: wording::grouped(row_count),
                        secondary_note: None,
                    },
                };
                report.summary = Some(summary);
                report.bars = bars;
            }
        }
    }
    if report.rows.is_empty() && report.status.is_none() {
        report.status = Some("Nothing was reported for this view.".into());
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn escalated(retry: Value) -> Value {
        let mut item = json!({"kind":"guardrail-escalated"});
        if !retry.is_null() {
            item["retry"] = retry;
        }
        item
    }

    fn target() -> IncidentRetry {
        IncidentRetry {
            session: "ses_owner".into(),
            request: "grd_waiting".into(),
        }
    }

    #[test]
    fn a_recent_incident_offers_retry_only_where_the_service_names_one() {
        let named = recent_incident(
            &escalated(json!({"sessionID":"ses_owner","requestID":"grd_waiting"})),
            true,
        );
        assert_eq!(named.retry, Some(target()));
        assert_eq!(named.absent, None);
        for (item, reason) in [
            (
                json!({"kind":"fallback"}),
                "Nothing to retry: the request already ran on the fallback model.",
            ),
            (
                json!({"kind":"guardrail-rejected"}),
                "Nothing to retry: the request was rejected.",
            ),
            (
                escalated(Value::Null),
                "Nothing to retry: this machine reports no review still waiting for this escalation.",
            ),
        ] {
            let shown = recent_incident(&item, true);
            assert_eq!(shown.retry, None);
            assert_eq!(shown.absent, Some(reason));
        }
    }

    #[test]
    fn an_older_service_is_offered_neither_a_retry_nor_a_reason() {
        for item in [
            json!({"kind":"fallback"}),
            escalated(json!({"sessionID":"ses_owner","requestID":"grd_waiting"})),
        ] {
            assert_eq!(recent_incident(&item, false), RecentIncident::default());
        }
    }

    #[test]
    fn a_retry_result_says_what_happened() {
        assert_eq!(
            retry_result(Ok(())),
            "The review is waiting in its Session again. Nothing was approved or run."
        );
        assert_eq!(
            retry_result(Err(WorkspaceError::NotConfirmed("lost"))),
            "Retry not confirmed. It was not sent again."
        );
        assert_eq!(
            retry_result(Err(WorkspaceError::Refused(
                "Guardrail request not found: grd_waiting".into()
            ))),
            "No longer waiting."
        );
        assert_eq!(
            retry_result(Err(WorkspaceError::Refused("Busy.".into()))),
            "Not sent: Busy."
        );
    }

    #[test]
    fn one_click_sends_one_retry_for_a_listed_incident_only() {
        let mut state = crate::ui::State {
            page: crate::ui::Page::Usage,
            ..Default::default()
        };
        state.usage_query.view = View::Incidents;
        state.usage = crate::ui::Read::Ready(crate::ui::AtRevision {
            revision: 3,
            value: Report {
                recent_incidents: vec![RecentIncident {
                    retry: Some(target()),
                    absent: None,
                }],
                ..Default::default()
            },
        });
        let unlisted = IncidentRetry {
            request: "grd_other".into(),
            ..target()
        };
        assert!(!admit_retry(&mut state, 3, &unlisted));
        assert!(!admit_retry(&mut state, 2, &target()));
        assert!(admit_retry(&mut state, 3, &target()));
        assert!(!admit_retry(&mut state, 3, &target()));
        state
            .usage_retries
            .insert("grd_waiting".into(), Some("Busy.".into()));
        assert!(admit_retry(&mut state, 3, &target()));
    }

    #[test]
    fn usage_forecast_and_recorded_rates_match_pinned_bun_common_fixture() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/usage-forecast-presentation.json"
        ))
        .unwrap();
        let now = fixture["now"].as_u64().unwrap();
        let quotas: Vec<_> = entries(&fixture["quota"])
            .enumerate()
            .map(|(index, entry)| {
                let mut item = entry["input"].clone();
                item["providerID"] = json!("openai");
                item["windowID"] = json!(format!("window-{index}"));
                item["unit"] = json!("percent");
                item["updatedAt"] = fixture["asOf"].clone();
                item
            })
            .collect();
        let local_rates: Vec<_> = entries(&fixture["rates"])
            .map(|entry| entry["input"].clone())
            .collect();
        let windows: Vec<_> = quotas
            .iter()
            .map(|quota| {
                json!({
                    "id":quota["windowID"],"label":quota["windowID"],"unit":"percent","used":10
                })
            })
            .collect();
        let report = present(
            &Query {
                view: View::Usage,
                ..Default::default()
            },
            &json!({
                "status":"ready","quota":{"status":"ready","providers":[{
                    "providerID":"openai","label":"OpenAI","status":"available",
                    "updatedAt":fixture["asOf"],"windows":windows
                }],"forecast":{
                    "asOf":fixture["asOf"],"quotas":quotas,"localRates":local_rates
                }}
            }),
            now,
        );
        for (row, expected) in report
            .rows
            .iter()
            .skip(1)
            .take(local_rates.len())
            .zip(entries(&fixture["rates"]))
        {
            assert_eq!(row.label, expected["identity"].as_str().unwrap());
            assert_eq!(row.lines[0], expected["tokens"].as_str().unwrap());
            let suffix = if expected["partial"] == true {
                " · priced requests only"
            } else {
                ""
            };
            assert_eq!(
                row.lines[1],
                format!("{}{suffix}", expected["cost"].as_str().unwrap())
            );
            let detail = row.detail.as_ref().unwrap();
            let expected: Vec<_> = entries(&expected["details"])
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(&detail.lines[..expected.len()], expected);
            assert_eq!(
                detail.lines.last().unwrap(),
                "Local recorded consumption · not provider quota"
            );
        }
        let windows = &report.rows[0].quota.as_ref().unwrap().windows;
        assert_eq!(windows.len(), quotas.len());
        for (window, expected) in windows.iter().zip(entries(&fixture["quota"])) {
            assert_eq!(
                window.details.last().map(String::as_str),
                expected["summary"].as_str()
            );
        }
        assert_eq!(report.rows.len(), 1 + local_rates.len());
    }

    #[test]
    fn usage_forecast_and_pace_show_the_report_zone_at_each_exhaustion_time() {
        let details = |mut query: Query, now: u64, estimate: u64, pace: u64| {
            query.view = View::Usage;
            let data = json!({"status":"ready","quota":{"status":"ready","providers":[{
                "providerID":"synthetic","status":"available",
                "windows":[{"id":"week","label":"Weekly","unit":"percent","used":10}]
            }],"forecast":{"asOf":now,"quotas":[{
                "providerID":"synthetic","windowID":"week","unit":"percent",
                "state":"estimated","evidence":"low","exhaustionAt":estimate,
                "pace":{"verdict":"will-run-out","exhaustionAt":pace}
            }]}}});
            let report = present(&query, &data, now);
            report.rows[0].quota.as_ref().unwrap().windows[0]
                .details
                .clone()
        };
        assert_eq!(
            details(zoned("America/St_Johns", |_| -12_600), 0, 125, 600_125),
            [
                "10%",
                "Estimated exhaustion 1969-12-31T20:30:00.125-03:30 · low evidence",
                "Will run out 1969-12-31T20:40:00.125-03:30",
            ]
        );
        assert_eq!(
            details(zoned("Asia/Kolkata", |_| 19_800), 125, 125, 600_125),
            [
                "10%",
                "Estimated exhaustion now · low evidence",
                "Will run out 1970-01-01T05:40:00.125+05:30",
            ]
        );
        let spring = zoned("America/New_York", |at| {
            if at < 1_772_953_200_000 {
                -18_000
            } else {
                -14_400
            }
        });
        assert_eq!(
            details(
                spring,
                1_772_953_199_000,
                1_772_953_199_999,
                1_772_953_200_125
            ),
            [
                "10%",
                "Estimated exhaustion 2026-03-08T01:59:59.999-05:00 · low evidence",
                "Will run out 2026-03-08T03:00:00.125-04:00",
            ]
        );
    }

    #[test]
    fn usage_recorded_consumption_preserves_absent_empty_and_scoped_data() {
        let query = Query {
            view: View::Usage,
            ..Default::default()
        };
        for (forecast, label, message) in [
            (
                json!({"localScope":"backend"}),
                "Recorded consumption · Backend",
                "Recorded consumption was not included in this report.",
            ),
            (
                json!({"localScope":"location","localRates":[]}),
                "Recorded consumption · Location",
                "No recorded consumption",
            ),
        ] {
            let report = present(
                &query,
                &json!({"status":"ready","quota":{"status":"ready","forecast":forecast}}),
                0,
            );
            let section = report.recorded_consumption.unwrap();
            assert_eq!(section.label, label);
            assert_eq!(section.lines, [message]);
            assert!(report.rows.is_empty());
        }
    }

    #[test]
    fn usage_quota_forecasts_match_unique_dashboard_windows_with_independent_times() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/usage-quota-observation.json"
        ))
        .unwrap();
        let now = fixture["asOf"].as_u64().unwrap();
        let snapshots = fixture["snapshots"].as_array().unwrap();
        let limited = &snapshots[0];
        let healthy = &snapshots[1];
        let mut forecast = json!({"asOf":now,"quotas":fixture["estimates"]});
        let zone = Zone::default();
        let reported_limited = matched_quota_windows(limited, snapshots, &forecast, now, &zone);
        assert_eq!(reported_limited[0].details, ["100%", "Exhausted"]);
        let reported_healthy = matched_quota_windows(healthy, snapshots, &forecast, now, &zone);
        assert_eq!(reported_healthy[0].details, ["5%", "Exhausted"]);
        let unrequested = matched_quota_windows(healthy, snapshots, &Value::Null, now, &zone);
        assert_eq!(
            unrequested[0].details,
            ["5%", "No forecast: forecasts were not loaded"]
        );
        forecast["quotas"].as_array_mut().unwrap().push(json!({
            "providerID":"anthropic","profile":"Healthy","windowID":"seven-day","unit":"percent",
            "updatedAt":now,"state":"insufficient","evidence":"insufficient"
        }));
        let reported_healthy = matched_quota_windows(healthy, snapshots, &forecast, now, &zone);
        assert_eq!(
            reported_healthy[0].details,
            ["5%", "No forecast: no matching limit observation"]
        );
    }

    #[test]
    fn usage_matches_bun_quota_and_accounting_labels_from_common_fixture() {
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/usage-presentation.json"))
                .unwrap();
        let now = fixture["now"].as_u64().unwrap();
        let windows: Vec<_> = entries(&fixture["quota"])
            .map(|entry| entry["window"].clone())
            .collect();
        let input = json!({"status":"ready", "quota":{"status":"ready","providers":[{
            "providerID":"synthetic", "label":"Synthetic", "status":"available", "windows":windows
        }]}});
        let report = present(
            &Query {
                view: View::Usage,
                ..Default::default()
            },
            &input,
            now,
        );
        for (window, expected) in report.rows[0]
            .quota
            .as_ref()
            .unwrap()
            .windows
            .iter()
            .zip(entries(&fixture["quota"]))
        {
            assert_eq!(window.details[0], expected["detail"].as_str().unwrap());
            assert_eq!(
                window.details.get(1).map(String::as_str),
                expected["reset"].as_str()
            );
            assert_eq!(window.percent, expected["used"].as_f64());
            let severity =
                window
                    .percent
                    .map(|percent| match QuotaSeverity::for_percent(percent) {
                        QuotaSeverity::Normal => "ok",
                        QuotaSeverity::Warning => "warn",
                        QuotaSeverity::Danger => "danger",
                    });
            assert_eq!(severity, expected["level"].as_str());
        }

        for view in [View::Prompts, View::Tasks] {
            let rows: Vec<_> = entries(&fixture["accounting"])
                .map(|entry| {
                    let mut row = entry["input"].clone();
                    row["label"] = json!("Fixture");
                    row
                })
                .collect();
            let report = present(
                &Query {
                    view,
                    ..Default::default()
                },
                &json!({"status":"ready","breakdown":{"rows":rows}}),
                now,
            );
            for (row, expected) in report
                .rows
                .iter()
                .skip(1)
                .zip(entries(&fixture["accounting"]))
            {
                let currency = expected["currency"].as_str().unwrap();
                let suffix = if expected["partial"] == true {
                    " recorded"
                } else {
                    ""
                };
                let label = if currency == "$0.00" && expected["partial"] == true {
                    "Cost Not priced".to_owned()
                } else {
                    format!("Cost {currency}{suffix}")
                };
                assert_eq!(
                    row.lines
                        .iter()
                        .find(|line| line.starts_with("Cost "))
                        .map(String::as_str),
                    (!currency.is_empty()).then_some(label.as_str()),
                );
                if let Some(source) = expected["source"].as_str() {
                    assert!(row.lines.iter().any(|line| line == source));
                }
            }
        }
    }

    #[test]
    fn usage_accounting_keeps_reported_attribution_and_cost_source() {
        for (view, group, other) in [
            (View::Prompts, "prompt", "task"),
            (View::Tasks, "task", "prompt"),
        ] {
            let query = Query {
                view,
                ..Query::default()
            };
            let report = present(
                &query,
                &serde_json::json!({
                    "status":"ready",
                    "breakdown": {
                        "total":{"cost":0.03,"costProvenance":"current_catalog"},
                        "rows":[
                            {"label":"Complete","dimensions":{"group":group,"attribution":"complete"},"cost":0.01,"costProvenance":"recorded"},
                            {"label":"Partial","dimensions":{"group":group,"attribution":"partial"},"cost":0.02,"costProvenance":"current_catalog","costCoverage":{"unpricedRequests":1}},
                            {"label":"Unattributed","dimensions":{"group":group,"attribution":"unattributed"}},
                            {"label":"Wrong group","dimensions":{"group":other,"attribution":"complete"}},
                            {"label":"Unknown","costProvenance":"recorded"}
                        ]
                    }
                }),
                0,
            );
            let mut rows = report.rows.iter();
            let mut expect = |needle: &str| {
                assert!(rows.next().unwrap().lines.iter().any(|line| line == needle))
            };
            expect("Current-catalog estimate");
            expect("Complete attribution");
            expect("Partial attribution");
            expect("Unattributed usage");
            assert!(rows.next().unwrap().lines.is_empty());
            assert!(rows.next().unwrap().lines.is_empty());
            assert!(
                report.rows[1]
                    .lines
                    .iter()
                    .any(|line| line == "Recorded cost")
            );
            assert!(
                report.rows[2]
                    .lines
                    .iter()
                    .any(|line| line == "Cost $0.02 recorded")
            );
            assert_eq!(
                report.rows[0].label,
                if view == View::Tasks {
                    "Total (inclusive)"
                } else {
                    "Total"
                }
            );
        }
    }

    #[test]
    fn usage_quota_windows_disambiguate_by_group_id_and_position() {
        let windows = quota_windows(
            &serde_json::json!([
                {"label":"5h","group":"Chat","id":"window-5h"},
                {"label":"5h","group":"Tools","id":"window-5h"},
                {"label":"Week","id":"limit-week-fast"},
                {"label":"Week","id":"limit-week-slow"},
                {"label":"Month","id":"month"},
                {"label":"Month","id":"month"}
            ]),
            0,
        );
        assert_eq!(
            windows
                .iter()
                .map(|window| window.label.as_str())
                .collect::<Vec<_>>(),
            [
                "Chat · 5h",
                "Tools · 5h",
                "Week · limit fast",
                "Week · limit slow",
                "Month #1",
                "Month #2"
            ]
        );
    }

    #[test]
    fn usage_quota_accounts_disambiguate_and_forecasts_do_not_hide_empty_status() {
        let request = Query {
            view: View::Usage,
            ..Query::default()
        };
        let providers = serde_json::json!([
            {"providerID":"alpha","label":"OpenAI","profile":"Team","status":"available","source":"provider_api"},
            {"providerID":"beta","label":"OpenAI","profile":"Team","status":"stale","source":"provider_api"},
            {"providerID":"alpha","label":"OpenAI","profile":"Team","status":"unauthorized","source":"response_headers"},
            {"providerID":"delta","label":"Unique · Pro","status":"error"}
        ]);
        let report = present(
            &request,
            &serde_json::json!({"status": "ready", "quota": {"status":"ready", "providers":providers}}),
            0,
        );
        let accounts: Vec<_> = report
            .rows
            .iter()
            .map(|row| {
                let quota = row.quota.as_ref().expect("provider card");
                (
                    row.label.as_str(),
                    quota.account.as_deref(),
                    quota.status.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            accounts,
            [
                (
                    "OpenAI",
                    Some("Team · Provider API · alpha"),
                    Some("available")
                ),
                (
                    "OpenAI",
                    Some("Team · Response headers"),
                    Some("unauthorized")
                ),
                ("OpenAI", Some("Team · Provider API · beta"), Some("stale")),
                ("Unique", Some("Pro"), Some("error")),
            ]
        );
        assert!(report.status.is_none());

        for (status, expected) in [
            ("ready", "No provider accounts are configured."),
            ("preparing", "Checking provider limits"),
            (
                "error",
                "Provider limits could not be loaded. Use Refresh to try again.",
            ),
        ] {
            let report = present(
                &request,
                &serde_json::json!({
                    "status": "ready",
                    "quota": {
                        "status": status,
                        "providers": [],
                        "forecast": {"localRates":[{"providerID":"alpha","modelID":"m","tokensPerMinute":80}]}
                    }
                }),
                0,
            );
            assert_eq!(report.status.as_deref(), Some(expected));
            assert_eq!(report.preparing, status == "preparing");
            assert_eq!(report.rows.len(), 1);
            assert!(report.rows[0].quota.is_none());
        }
    }

    #[test]
    fn usage_provider_amounts_keep_cents_without_an_allowance_limit() {
        let amounts = quota_windows(
            &serde_json::json!([
                {"label":"This week","unit":"usd","used":0.25},
                {"label":"API credit balance","unit":"usd","remaining":12.75}
            ]),
            0,
        );
        assert_eq!(amounts[0].details, ["$0.25 used"]);
        assert_eq!(amounts[1].details, ["Remaining $12.75"]);
        assert!(amounts.iter().all(|window| window.percent.is_none()));
    }

    #[test]
    fn usage_keeps_provider_windows_and_bun_saturation_thresholds() {
        let query = Query {
            view: View::Usage,
            ..Query::default()
        };
        let report = present(
            &query,
            &serde_json::json!({
                "status": "ready",
                "quota": {
                    "status": "ready",
                    "providers": [{
                        "providerID": "synthetic",
                        "label": "Synthetic provider",
                        "profile": "primary",
                        "status": "ready",
                        "windows": [
                            {"label":"5h","group":"Chat","used":59.9,"unit":"percent"},
                            {"label":"Week","group":"Chat","used":84.9,"unit":"percent"},
                            {"label":"Month","used":85,"limit":100,"unit":"requests"},
                            {"label":"Over","used":250,"limit":100,"unit":"requests"},
                            {"label":"Below","used":-5,"unit":"percent"},
                            {"label":"Unknown","used":3,"unit":"tokens"},
                            {"label":"Unlimited","unlimited":true,"used":85,"unit":"percent"}
                        ]
                    }]
                }
            }),
            0,
        );
        let provider = &report.rows[0];
        assert_eq!(provider.label, "Synthetic provider");
        let quota = provider.quota.as_ref().unwrap();
        assert_eq!(quota.account.as_deref(), Some("primary"));
        assert_eq!(quota.status.as_deref(), Some("ready"));
        let windows = &quota.windows;
        assert_eq!(windows[0].group.as_deref(), Some("Chat"));
        assert_eq!(windows[1].group.as_deref(), Some("Chat"));
        assert_eq!(
            windows
                .iter()
                .map(QuotaWindow::saturation)
                .collect::<Vec<_>>(),
            [
                Some("59.9% used".into()),
                Some("84.9% used · Warning".into()),
                Some("85% used · Danger".into()),
                Some("100% used · Danger".into()),
                Some("0% used".into()),
                None,
                None,
            ]
        );
        assert!(
            windows[5]
                .details
                .iter()
                .any(|line| line.contains("not provided"))
        );
        assert_eq!(windows[6].details, ["Unlimited"]);
    }

    #[test]
    fn usage_task_rows_read_their_duration_as_finished_running_or_not_reported() {
        let report = present(
            &Query {
                view: View::Tasks,
                ..Query::default()
            },
            &serde_json::json!({"status":"ready","breakdown":{"total":{},"rows":[
                {"label":"Done","dimensions":{"group":"task","sessionID":"ses_done"},"duration":{"milliseconds":3_900_000,"running":false}},
                {"label":"Busy","dimensions":{"group":"task","sessionID":"ses_busy"},"duration":{"milliseconds":65_000,"running":true}},
                {"label":"Untimed","dimensions":{"group":"task","sessionID":"ses_old"}},
                {"label":"Main","dimensions":{"group":"task","attribution":"unattributed"}}
            ]}}),
            0,
        );
        assert_eq!(report.rows[0].label, "Total (inclusive)");
        let durations = report
            .rows
            .iter()
            .skip(1)
            .map(|row| row.lines.iter().find(|line| line.starts_with("Duration")))
            .collect::<Vec<_>>();
        assert_eq!(
            durations,
            [
                Some(&"Duration: 1h 5m".to_owned()),
                Some(&"Duration: 1m05s so far, running".to_owned()),
                Some(&"Duration: not reported".to_owned()),
                None,
            ]
        );
    }

    #[test]
    fn usage_task_rows_name_the_owner_and_link_it_only_while_it_exists() {
        let report = present(
            &Query {
                view: View::Tasks,
                ..Query::default()
            },
            &serde_json::json!({"status":"ready","breakdown":{"total":{},"rows":[
                {"label":"Kept","dimensions":{"group":"task","sessionID":"ses_kept"},"duration":{"milliseconds":65_000,"running":false,"resumed":true},"owner":{"sessionID":"ses_owner","title":"Release run"}},
                {"label":"Orphan","dimensions":{"group":"task","sessionID":"ses_orphan"},"owner":{"sessionID":"ses_gone"}}
            ]}}),
            0,
        );
        let lines = report
            .rows
            .iter()
            .flat_map(|row| &row.lines)
            .filter(|line| line.starts_with("Owner") || line.starts_with("Duration"))
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert_eq!(
            lines,
            [
                "Duration: 1m05s, resumed, includes idle time",
                "Owner: Release run",
                "Duration: not reported",
                "Owner: ses_gone",
            ]
        );
        assert_eq!(
            report.task_links,
            [
                TaskLink {
                    session: "ses_kept".into(),
                    owner: Some("ses_owner".into()),
                },
                TaskLink {
                    session: "ses_orphan".into(),
                    owner: None,
                },
            ]
        );
    }

    #[test]
    fn usage_healthy_provider_shows_its_last_successful_read() {
        let value = serde_json::json!({"status":"ready","asOf":100000,"quota":{"status":"ready","providers":[
            {"providerID":"fixture","source":"provider_api","status":"available","updatedAt":6000,"windows":[{"unit":"percent","used":20}]}
        ]}});
        let report = present(
            &Query {
                view: View::Usage,
                ..Query::default()
            },
            &value,
            100000,
        );
        assert!(
            report.rows[0]
                .lines
                .iter()
                .any(|line| line == "Last successful read 1970-01-01 00:00:06 UTC")
        );
    }

    #[test]
    fn usage_stale_provider_displays_last_success_not_failure_time() {
        let value = json!({"status":"ready","asOf":100000,"quota":{"status":"ready","providers":[
            {"providerID":"fixture","source":"provider_api","status":"stale","updatedAt":5000,"windows":[{"unit":"percent","used":45}]}
        ]}});
        let report = present(
            &Query {
                view: View::Usage,
                ..Query::default()
            },
            &value,
            100000,
        );
        assert_eq!(report.freshness, Freshness::Stale);
        assert!(report.rows[0].lines.iter().any(|line| line
            == "Last checked successfully at 1970-01-01 00:00:05 UTC. The latest check failed."));
    }

    #[test]
    fn provider_limits_render_while_accounting_prepares_or_fails() {
        let quota = json!({"status":"ready","forecast":{},"providers":[
            {"providerID":"fixture","source":"provider_api","status":"available","updatedAt":6,"windows":[{"unit":"percent","used":20}]}
        ]});
        for accounting in [
            json!({"status":"preparing","quota":quota}),
            json!({"status":"error","message":"Usage dashboard preparation failed","quota":quota}),
        ] {
            let usage = present(
                &Query {
                    view: View::Usage,
                    ..Query::default()
                },
                &accounting,
                10,
            );
            assert_eq!(usage.rows.len(), 1, "{accounting}");
            assert!(usage.rows[0].quota.is_some(), "{accounting}");
            let overview = present(&Query::default(), &accounting, 10);
            assert_eq!(
                overview
                    .rows
                    .iter()
                    .filter(|row| row.quota.is_some())
                    .count(),
                1,
                "{accounting}"
            );
            assert!(overview.ledger.is_none(), "{accounting}");
        }
        let preparing = present(
            &Query {
                view: View::Usage,
                ..Query::default()
            },
            &json!({"status":"preparing","quota":quota}),
            10,
        );
        assert!(preparing.preparing);
        let failed = present(
            &Query {
                view: View::Usage,
                ..Query::default()
            },
            &json!({"status":"error","message":"Usage dashboard preparation failed","quota":quota}),
            10,
        );
        assert_eq!(failed.freshness, Freshness::Unavailable);
        assert_eq!(
            failed.status.as_deref(),
            Some("Usage dashboard preparation failed")
        );
        let without = present(&Query::default(), &json!({"status":"preparing"}), 10);
        assert!(without.rows.is_empty());
    }

    #[test]
    fn a_missing_section_or_failing_provider_is_reported_before_an_unrelated_stale_limit() {
        let stale = json!({"providerID":"fixture","source":"provider_api","status":"stale","updatedAt":5000,"windows":[{"unit":"percent","used":45}]});
        let failing = json!({"providerID":"other","source":"provider_api","status":"error","updatedAt":5000,"windows":[]});
        let sections_missing = json!({"status":"ready","revision":"r","quota":{"status":"ready","forecast":{"localRates":[]},"providers":[stale]}});
        let overview = present(&Query::default(), &sections_missing, 10_000);
        assert!(
            overview.preparing,
            "the missing sections are still being prepared"
        );
        assert_eq!(overview.freshness, Freshness::Partial);
        let provider_failed = json!({"status":"ready","revision":"r","summary":{"logical":1},"quota":{"status":"ready","forecast":{"localRates":[]},"providers":[stale, failing]}});
        let usage = present(
            &Query {
                view: View::Usage,
                ..Query::default()
            },
            &provider_failed,
            10_000,
        );
        assert_eq!(usage.freshness, Freshness::Partial);
        let only_stale = json!({"status":"ready","revision":"r","summary":{"logical":1},"quota":{"status":"ready","forecast":{"localRates":[]},"providers":[stale]}});
        let usage = present(
            &Query {
                view: View::Usage,
                ..Query::default()
            },
            &only_stale,
            10_000,
        );
        assert_eq!(usage.freshness, Freshness::Stale);
    }

    #[test]
    fn usage_local_spend_is_not_a_provider_quota_or_freshness_signal() {
        let value = json!({"status":"ready","revision":"fixture","summary":{"logical":1},"quota":{"status":"ready","forecast":{"localRates":[]},"providers":[
            {"providerID":"alpha","source":"local_session","status":"available","updatedAt":3,"windows":[{"unit":"usd","used":0.25}]},
            {"providerID":"alpha","source":"provider_api","status":"available","updatedAt":6,"windows":[{"unit":"percent","used":20}]}
        ]}});
        let result = present(
            &Query {
                view: View::Usage,
                ..Query::default()
            },
            &value,
            10,
        );
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.freshness, Freshness::Snapshot(6));
    }

    #[test]
    fn usage_cold_sections_are_not_empty_or_current() {
        let now = 1_789_000_000_000;
        for view in View::ALL {
            if matches!(view, View::Incidents | View::Usage) {
                continue;
            }
            let query = Query {
                view,
                ..Default::default()
            };
            let data = json!({"status":"ready", "revision":"r1", "asOf":now,
                "summary":{"logical":1}, "quota":{"status":"ready", "providers":[]}});
            let report = present(&query, &data, now);
            assert_eq!(
                report.status.as_deref(),
                Some(
                    "These sections are still being prepared on this machine. Refresh to read them again."
                ),
                "{view:?}"
            );
            assert!(report.activity.is_empty());
        }
    }

    #[test]
    fn usage_routes_request_exactly_the_report_slots_each_view_consumes() {
        let expected = [
            ("Overview", None),
            ("Usage", None),
            ("Models", Some("model")),
            ("Daily", Some("day")),
            ("Hourly", Some("hour")),
            ("Monthly", Some("month")),
            ("Sessions", Some("session")),
            ("Projects", Some("project")),
            ("Stats", Some("session")),
            ("Agents", Some("agent")),
            ("Prompts", Some("prompt")),
            ("Tasks", Some("task")),
            ("Incidents", None),
        ];
        for (view, (label, group)) in View::ALL.into_iter().zip(expected) {
            assert_eq!(view.label(), label);
            let query = Query {
                view,
                ..Query::default()
            };
            let (operation, input) = query.operation(false, 1_800_000_000_000);
            if view == View::Incidents {
                assert_eq!(operation, "incident.report");
                assert_eq!(
                    input,
                    json!({"query":{"group":"model","offset":0,"limit":50}})
                );
                continue;
            }
            let payload = &input["payload"];
            assert_eq!(operation, "usage.dashboard");
            assert!(payload.get("refresh").is_none());
            if view != View::Overview {
                assert_eq!(payload["breakdown"]["group"].as_str(), group);
            }
            assert_eq!(
                payload.as_object().unwrap().len(),
                match view {
                    View::Usage => 0,
                    View::Overview | View::Hourly | View::Monthly => 2,
                    View::Stats => 3,
                    _ => 1,
                }
            );
            if view == View::Stats {
                assert_eq!(payload["daily"]["limit"], 200);
                assert_eq!(payload["monthly"]["group"], "model");
            }
        }
    }

    #[test]
    fn usage_overview_reads_seven_utc_days_and_a_model_ledger_in_one_dashboard_request() {
        let now = 1_800_000_000_000;
        let (from, to) = ((now / DAY - 6) * DAY, (now / DAY + 1) * DAY);
        let (operation, input) = Query::default().operation(false, now);
        assert_eq!(operation, "usage.dashboard");
        assert_eq!(
            input["payload"],
            json!({
                "daily": {"group":"day","offset":0,"limit":7,"sort":"key","order":"asc","from":from,"to":to},
                "breakdown": {"group":"model","offset":0,"limit":8,"sort":"cost","order":"desc","from":from,"to":to},
            })
        );
        let mut query = Query::default();
        query.change(Control::ToggleOrder, None).unwrap();
        let (_, input) = query.operation(true, now);
        assert_eq!(input["payload"]["refresh"], true);
        assert_eq!(input["payload"]["breakdown"]["order"], "asc");
        assert_eq!(input["payload"]["daily"]["order"], "asc");
    }

    #[test]
    fn the_session_cost_is_priced_qualified_or_unreported_and_never_a_bare_zero() {
        let tokens = json!({"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}});
        let model = |id: &str, cost: Option<f64>| {
            let mut entry =
                json!({"model":{"providerID":"openai","id":id},"requests":1,"tokens":tokens});
            if let Some(cost) = cost {
                entry["cost"] = json!(cost);
            }
            entry
        };
        let summary = |cost: Option<f64>, models: Vec<Value>, logical: u64| {
            let mut value = json!({"logical":logical,"physical":logical,"helpers":0,"continued":0,
                "fallback":0,"tokens":tokens,"models":models,"scope":"session"});
            if let Some(cost) = cost {
                value["cost"] = json!(cost);
            }
            value
        };
        assert_eq!(
            session_spend(&summary(Some(0.14), vec![model("a", Some(0.14))], 2)),
            Spend::Priced(0.14)
        );
        assert_eq!(
            session_spend(&summary(
                Some(0.14),
                vec![model("a", Some(0.14)), model("b", None)],
                3
            )),
            Spend::Incomplete(0.14),
            "a total with an unpriced model keeps its priced subtotal qualified"
        );
        assert_eq!(
            session_spend(&summary(None, vec![model("b", None)], 1)).label(),
            "Not priced",
            "no priced request is a qualified zero, never a bare $0.00"
        );
        assert_eq!(
            session_spend(&summary(None, Vec::new(), 0)),
            Spend::Unreported,
            "a Session without requests reports no cost"
        );
        assert_eq!(
            session_spend(&summary(None, Vec::new(), 2)),
            Spend::Unreported
        );
        let mut subtree = summary(Some(4.0), vec![model("a", Some(4.0))], 2);
        subtree["scope"] = json!("subtree");
        assert_eq!(
            session_spend(&subtree),
            Spend::Unreported,
            "only the Session's own scope is its cost"
        );
        assert_eq!(
            session_spend(&summary(Some(-1.0), vec![model("a", Some(-1.0))], 1)),
            Spend::Unreported
        );
        let mut same_model_partial = summary(Some(438.37), vec![model("a", Some(438.37))], 2);
        same_model_partial["costCoverage"] = json!({"pricedRequests": 1, "unpricedRequests": 1});
        assert_eq!(
            session_spend(&same_model_partial),
            Spend::Incomplete(438.37),
            "request-level costCoverage must mark mixed same-model totals incomplete"
        );
        let mut unpriced_only = summary(None, Vec::new(), 2);
        unpriced_only["costCoverage"] = json!({"pricedRequests": 0, "unpricedRequests": 2});
        assert_eq!(session_spend(&unpriced_only).label(), "Not priced");
        let mut unpriced_zero_subtotal = summary(Some(0.0), Vec::new(), 2);
        unpriced_zero_subtotal["costCoverage"] =
            json!({"pricedRequests": 0, "unpricedRequests": 2});
        assert_eq!(
            session_spend(&unpriced_zero_subtotal),
            Spend::Incomplete(0.0),
            "unpriced zero subtotal must stay incomplete"
        );
        let mut explicit_zero = summary(Some(0.0), vec![model("free", Some(0.0))], 1);
        explicit_zero["costCoverage"] = json!({"pricedRequests": 1, "unpricedRequests": 0});
        assert_eq!(session_spend(&explicit_zero), Spend::Priced(0.0));
        let mut empty_covered = summary(None, Vec::new(), 0);
        empty_covered["costCoverage"] = json!({"pricedRequests": 0, "unpricedRequests": 0});
        assert_eq!(session_spend(&empty_covered), Spend::Unreported);
        let null_cost = json!({"scope": "session", "cost": null, "models": [{"cost": null}]});
        assert_eq!(session_spend(&null_cost), Spend::Incomplete(0.0));
        let mut malformed = summary(Some(1.0), vec![model("a", Some(1.0))], 1);
        malformed["costCoverage"] = json!({"pricedRequests": -1, "unpricedRequests": 0});
        assert_eq!(session_spend(&malformed), Spend::Unreported);
    }

    #[test]
    fn usage_overview_ledger_keeps_unreported_incomplete_and_unrecorded_days_distinct() {
        let now = 1_800_000_000_000;
        let today = now / DAY;
        let day = |back: u64| date_key((today - back) * DAY);
        let tokens = |input: u64, output: u64| json!({"input":input,"output":output,"reasoning":0,"cache":{"read":0,"write":0}});
        let value = json!({
            "status":"ready",
            "summary":{"logical":40,"tokens":tokens(9, 9),"cost":9.0},
            "live":{"active":0,"streaming":0,"models":[],"history":[]},
            "quota":{"status":"preparing"},
            "daily":{
                "rows":[
                    {"key":day(6),"label":day(6),"logical":3,"usageReportedRequests":3,"tokens":tokens(10, 1),
                     "cost":0.42,"costCoverage":{"pricedRequests":3,"unpricedRequests":0}},
                    {"key":day(2),"label":day(2),"logical":2,"usageReportedRequests":2,"tokens":tokens(10, 1),
                     "cost":1.16,"costCoverage":{"pricedRequests":1,"unpricedRequests":1}},
                    {"key":day(0),"label":day(0),"logical":1,"usageReportedRequests":0,"tokens":tokens(0, 0),
                     "costCoverage":{"pricedRequests":0,"unpricedRequests":1}}
                ],
                "total":{"logical":6,"usageReportedRequests":5,"tokens":tokens(1_400_000, 98_000),
                         "cost":1.58,"costCoverage":{"pricedRequests":4,"unpricedRequests":2}}
            },
            "breakdown":{
                "rows":[
                    {"key":"a","label":"a","model":{"providerID":"openai","id":"gpt-5.4-codex"},"logical":4,
                     "usageReportedRequests":4,"tokens":tokens(780_000, 54_000),"cost":2.84,
                     "costCoverage":{"pricedRequests":4,"unpricedRequests":0}},
                    {"key":"b","label":"b","model":{"providerID":"local","id":"llama"},"logical":2,
                     "usageReportedRequests":0,"tokens":tokens(0, 0),
                     "costCoverage":{"pricedRequests":0,"unpricedRequests":2}}
                ],
                "total":{"logical":6}
            }
        });
        let report = present(&Query::default(), &value, now);
        let ledger = report.ledger.as_ref().expect("Overview reports a ledger");
        assert_eq!(ledger.steps, Some(6));
        assert_eq!(ledger.tokens.as_deref(), Some("≥1.4M input · ≥98K output"));
        assert_eq!(ledger.cost.label(), "$1.58 recorded");
        assert_eq!(
            report
                .summary
                .as_ref()
                .and_then(|summary| summary.primary_note.clone()),
            Some(format!(
                "estimate · not a bill · {}",
                ledger
                    .coverage
                    .expect("the ledger reports coverage")
                    .label()
            ))
        );
        assert_eq!(ledger.days.len(), 7);
        assert_eq!(ledger.days[0].date, day(6));
        assert_eq!(ledger.days[6].date, day(0));
        assert_eq!(
            ledger.days[6].weekday,
            ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][((today + 4) % 7) as usize]
        );
        assert_eq!(ledger.days[0].spend, Some(Spend::Priced(0.42)));
        assert_eq!(ledger.days[1].spend, None);
        assert_eq!(ledger.days[4].spend, Some(Spend::Incomplete(1.16)));
        assert_eq!(
            ledger.days[6].spend.as_ref().map(Spend::label).as_deref(),
            Some("Not priced")
        );
        assert_eq!(ledger.models.len(), 2);
        assert_eq!(ledger.models[0].name, "openai/gpt-5.4-codex");
        assert_eq!(ledger.models[0].steps, 4);
        assert_eq!(ledger.models[0].input.as_deref(), Some("780K"));
        assert_eq!(ledger.models[0].output.as_deref(), Some("54K"));
        assert_eq!(ledger.models[0].cost.label(), "$2.84");
        assert_eq!(ledger.models[1].input, None);
        assert_eq!(ledger.models[1].cost.label(), "Not priced");
        assert_eq!(report.rows[0].label, "Live generation");
        assert!(report.rows.iter().all(|row| row.label != "Total"));

        let bare = present(
            &Query::default(),
            &json!({"status":"ready","summary":{},"live":{},"quota":{"status":"failed"}}),
            now,
        );
        let ledger = bare.ledger.expect("a ready dashboard always has a ledger");
        assert_eq!((ledger.steps, ledger.tokens), (None, None));
        assert_eq!(ledger.cost.label(), "No recorded cost");
        assert!(ledger.days.is_empty() && ledger.models.is_empty());
    }

    #[test]
    fn usage_filters_keep_provider_profile_identity_and_validate_utc_dates() {
        let mut query = Query {
            view: View::Models,
            offset: 100,
            ..Query::default()
        };
        for (index, value) in ["openai", "work", "gpt-5.6", "high"]
            .into_iter()
            .enumerate()
        {
            query
                .change(Control::Filter(index, value.into()), None)
                .unwrap();
        }
        query.change(Control::CycleGroup, None).unwrap();
        query.change(Control::CycleGroup, None).unwrap();
        query
            .change(Control::CustomRange("2024-02-29..2024-03-01".into()), None)
            .unwrap();
        assert!(
            query
                .change(Control::CustomRange("2023-02-29..2023-03-01".into()), None)
                .is_err()
        );
        let (_, input) = query.operation(true, 1_800_000_000_000);
        assert_eq!(input["payload"]["refresh"], true);
        assert_eq!(
            input["payload"]["breakdown"],
            json!({
                "providerID":"openai","profile":"work","modelID":"gpt-5.6","selectedEffort":"high",
                "group":"provider-profile-model","offset":0,"limit":100,"sort":"tokens","order":"desc",
                "from":1_709_164_800_000_u64,"to":1_709_251_200_000_u64
            })
        );
        query.change(Control::Select(View::Daily), None).unwrap();
        assert_eq!(query.filters[1].as_deref(), Some("work"));
        query.change(Control::Select(View::Overview), None).unwrap();
        assert!(query.filters.iter().all(Option::is_none));
    }

    #[test]
    fn cache_accounting_rows_and_details_keep_read_and_write_coverage_independent() {
        let entry = |key, read, write, reads: Option<bool>, writes: Option<bool>| {
            json!({"key":key, "label":key, "logical":3,"usageReportedRequests":3,
                "tokens":{"input":60,"output":11,"reasoning":2,"cache":{"read":read,"write":write}},
                "cacheReadReported":reads,"cacheWriteReported":writes})
        };
        let mixed = entry("Mixed", 25, 8, Some(true), Some(false));
        let data = json!({"status":"ready","breakdown":{"total":mixed,"rows":[
            entry("Zero read",0,0,Some(true),Some(false)),
            entry("Zero write",0,0,None,Some(true)),
            mixed,
            entry("Other way",25,8,Some(false),Some(true)),
            entry("Unknown",0,0,None,None)
        ]}});
        let report = present(
            &Query {
                view: View::Models,
                ..Default::default()
            },
            &data,
            0,
        );
        assert_eq!(report.rows.len(), 6);
        for (index, read, write) in [
            (0, "25", "≥8"),
            (1, "0", "not reported"),
            (2, "not reported", "0"),
            (3, "25", "≥8"),
            (4, "≥25", "8"),
            (5, "not reported", "not reported"),
        ] {
            let row = &report.rows[index];
            if index > 0 {
                assert!(row.detail.is_some());
            }
            for shown in
                std::iter::once(&row.lines).chain(row.detail.iter().map(|detail| &detail.lines))
            {
                for (side, expected) in [("Cache read ", read), ("Cache write ", write)] {
                    assert_eq!(
                        shown
                            .iter()
                            .filter_map(|line| line.strip_prefix(side))
                            .collect::<Vec<_>>(),
                        [expected],
                        "{}: {shown:?}",
                        row.label
                    );
                }
            }
        }
        let detail = &report.rows[3].detail.as_ref().unwrap().lines;
        assert!(
            detail
                .iter()
                .any(|line| line.starts_with("≥ marks a lower bound") && line.contains("write")),
            "{detail:?}"
        );
    }

    #[test]
    fn cache_accounting_cache_only_evidence_survives_without_fabricating_a_token_total() {
        let value = json!({"key":"m","label":"Measured", "logical":1,"physical":2,"usageReportedRequests":0,
            "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":12,"write":0}},
            "cacheReadReported":false,"cacheWriteReported":true});
        let data = json!({"status":"ready","breakdown":{"total":value,"rows":[value]}});
        let report = present(
            &Query {
                view: View::Models,
                ..Default::default()
            },
            &data,
            0,
        );
        for lines in [
            &report.rows[0].lines,
            &report.rows[1].lines,
            &report.rows[1].detail.as_ref().unwrap().lines,
        ] {
            assert!(lines.contains(&"Cache read ≥12".into()), "{lines:?}");
            assert!(lines.contains(&"Cache write 0".into()), "{lines:?}");
            assert!(!lines.iter().any(|line| line.starts_with("Total tokens")
                || line.starts_with("Input ")
                || line.starts_with("Output ")));
        }
        let month = performance_report(
            None,
            json!({"status":"ready","monthly":{"total":value,"rows":[]}}),
        );
        let shown = lines(&month, "This month");
        assert!(shown.contains(&"Cache read ≥12 · written 0".into()));
        assert!(shown.contains(&"Cache hit not reported".into()));
    }

    #[test]
    fn cache_accounting_partial_attempts_keep_only_known_cache_subtotals() {
        for (read, write, note) in [
            (25, 8, Some("Partial cache counts: read ≥25 · write ≥8")),
            (
                12,
                0,
                Some("Partial cache counts: read ≥12 · write not reported"),
            ),
            (
                0,
                8,
                Some("Partial cache counts: read not reported · write ≥8"),
            ),
            (0, 0, None),
        ] {
            let value = json!({"key":"m","label":"Measured","logical":1,"physical":2,"usageReportedRequests":0,
                "tokens":{"input":60,"output":11,"reasoning":2,"cache":{"read":read,"write":write}},
                "cacheReadReported":false,"cacheWriteReported":false});
            let data = json!({"status":"ready","breakdown":{"total":value,"rows":[value]}});
            let report = present(
                &Query {
                    view: View::Models,
                    ..Default::default()
                },
                &data,
                0,
            );
            let row = &report.rows[1];
            for lines in [
                &report.rows[0].lines,
                &row.lines,
                &row.detail.as_ref().unwrap().lines,
            ] {
                assert_eq!(
                    lines
                        .iter()
                        .find(|line| line.starts_with("Partial cache counts:"))
                        .map(String::as_str),
                    note,
                    "{lines:?}"
                );
                assert!(!lines.iter().any(|line| line.starts_with("Total tokens")
                    || line.starts_with("Input ")
                    || line.starts_with("Output ")
                    || line.starts_with("Cache ")));
                assert_eq!(
                    lines
                        .iter()
                        .any(|line| line == "Only cache counts were reported"),
                    note.is_some()
                );
            }
            assert_eq!(bar_value(&report.bars[0], ReportMetric::Tokens), None);
        }
    }

    #[test]
    fn cache_accounting_stats_keep_cache_subtotals_without_an_overall_measurement() {
        let mixed = json!({"key":"2026-09-22","physical":2,"logical":2,"usageReportedRequests":0,
            "cacheReadReported":false,"cacheWriteReported":false,
            "tokens":{"input":60,"output":11,"reasoning":2,"cache":{"read":25,"write":8}}});
        let data = json!({"status":"ready","daily":{"total":mixed,"rows":[mixed]},
            "thisMonth":{"status":"ready","monthly":{"total":mixed,"rows":[]}},
            "monthly":{"rows":[]}, "breakdown":{"rowCount":1}});
        let report = present(
            &Query {
                view: View::Stats,
                ..Default::default()
            },
            &data,
            utc_date("2026-09-22").unwrap(),
        );
        assert!(lines(&report, "2026-09-22").contains(&"Tokens input not reported · output not reported · reasoning not reported · cache read ≥25 · cache write ≥8".into()));
        let month = lines(&report, "This month");
        assert!(month.contains(&"Cache hit not reported".into()));
        assert!(month.contains(&"Cache read ≥25 · written ≥8".into()));
        assert!(month.contains(&"Only cache counts were reported".into()));
        assert_eq!(
            report.activity.last().unwrap().token_label.as_deref(),
            Some("Only cache counts were reported")
        );
        assert_eq!(report.summary.unwrap().primary_value, "No token counts");
        let overview = present(&Query::default(), &data, utc_date("2026-09-22").unwrap());
        let ledger = overview.ledger.unwrap();
        assert_eq!(ledger.tokens, None);
        let day = ledger.days.last().unwrap();
        assert_eq!((day.input_tokens, day.output_tokens), (None, None));
    }

    #[test]
    fn cache_accounting_chart_and_overview_never_turn_legacy_placeholders_into_measured_zero() {
        let now = utc_date("2026-09-22").unwrap();
        for (reported, value, label) in [
            (None, None, "No token counts"),
            (Some(0), None, "No token counts"),
            (Some(1), Some(0.), "0 tokens"),
        ] {
            let entry = json!({"key":"2026-09-22","label":"Example","logical":1,"usageReportedRequests":reported,
                "tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}});
            let data = json!({"status":"ready", "daily":{"total":entry,"rows":[entry]}, "breakdown":{"total":entry,"rows":[entry]}});
            let models = present(
                &Query {
                    view: View::Models,
                    ..Default::default()
                },
                &data,
                now,
            );
            assert_eq!(bar_value(&models.bars[0], ReportMetric::Tokens), value);
            assert_eq!(
                bar_value_label(&models.bars[0], ReportMetric::Tokens),
                label
            );
            assert_eq!(
                models.rows[0]
                    .lines
                    .iter()
                    .any(|line| line == "Total tokens 0"),
                value.is_some()
            );
            let ledger = present(&Query::default(), &data, now).ledger.unwrap();
            assert_eq!(
                ledger.tokens.as_deref(),
                value.map(|_| "0 input · 0 output")
            );
            assert_eq!(ledger.days.last().unwrap().input_tokens, value.map(|_| 0));
            let stats = present(
                &Query {
                    view: View::Stats,
                    ..Default::default()
                },
                &json!({"status":"ready","daily":data["daily"],"monthly":{"rows":[]},"breakdown":{},"thisMonth":{"status":"ready","monthly":{"total":entry}}}),
                now,
            );
            let shown = if value.is_some() { "0" } else { "not reported" };
            assert!(lines(&stats, "2026-09-22").contains(&format!("Tokens input {shown} · output {shown} · reasoning {shown} · cache read not reported · cache write not reported")));
            assert!(lines(&stats, "This month").contains(&format!(
                "Tokens {shown} in · {shown} out · {shown} reasoning"
            )));
        }
    }

    #[test]
    fn cache_accounting_overview_and_models_count_all_categories_once_and_keep_known_bounds() {
        let mut value = json!({"key":"2026-09-22","label":"Model", "logical":2,"usageReportedRequests":2,
            "tokens":{"input":60,"output":11,"reasoning":2,"cache":{"read":25,"write":8}},
            "cacheReadReported":true,"cacheWriteReported":true});
        for (reported, writes, input, output) in [
            (2, true, Some("93"), Some("13")),
            (2, false, Some("≥93"), Some("13")),
            (1, true, Some("≥93"), Some("≥13")),
            (0, false, None, None),
        ] {
            value["cacheWriteReported"] = json!(writes);
            value["usageReportedRequests"] = json!(reported);
            let data = json!({"status":"ready","daily":{"total":value,"rows":[value]},"breakdown":{"rows":[value]}});
            let report = present(&Query::default(), &data, utc_date("2026-09-22").unwrap());
            let ledger = report.ledger.unwrap();
            assert_eq!(ledger.models[0].input.as_deref(), input);
            assert_eq!(ledger.models[0].output.as_deref(), output);
            assert_eq!(
                ledger.tokens,
                input
                    .zip(output)
                    .map(|(i, o)| format!("{i} input · {o} output"))
            );
            let day = ledger.days.last().unwrap();
            assert_eq!(
                (day.input_tokens, day.output_tokens),
                input.map_or((None, None), |_| (Some(93), Some(13)))
            );
        }
    }

    #[test]
    fn cache_accounting_chart_and_summary_use_the_same_known_token_categories() {
        let mut value = json!({"key":"m","label":"Measured", "logical":2,"usageReportedRequests":2,
            "tokens":{"input":60,"output":11,"reasoning":2,"cache":{"read":25,"write":8}},
            "cacheReadReported":true,"cacheWriteReported":true});
        for (reads, writes, reported, label, amount) in [
            (true, true, 2, "106 tokens", Some(106.)),
            (true, false, 2, "≥106 tokens", Some(106.)),
            (false, true, 2, "≥106 tokens", Some(106.)),
            (true, true, 1, "≥106 tokens", Some(106.)),
            (false, false, 0, "No token counts", None),
        ] {
            value["cacheReadReported"] = json!(reads);
            value["cacheWriteReported"] = json!(writes);
            value["usageReportedRequests"] = json!(reported);
            let data = json!({"status":"ready","breakdown":{"total":value,"rows":[value]}});
            let report = present(
                &Query {
                    view: View::Projects,
                    ..Default::default()
                },
                &data,
                0,
            );
            let bar = &report.bars[0];
            assert_eq!(bar_value(bar, ReportMetric::Tokens), amount);
            assert_eq!(bar_value_label(bar, ReportMetric::Tokens), label);
            if let Some(count) = label.strip_suffix(" tokens") {
                for item in &report.rows {
                    assert!(
                        item.lines.contains(&format!("Total tokens {count}")),
                        "{item:?}"
                    );
                }
            } else {
                assert!(report.rows.iter().all(|row| {
                    !row.lines
                        .iter()
                        .any(|line| line.starts_with("Cache ") || line.starts_with("Total tokens"))
                }));
                for row in &report.rows {
                    assert!(
                        row.lines
                            .contains(&"Partial cache counts: read ≥25 · write ≥8".into()),
                        "{row:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn cache_accounting_stats_do_not_turn_partial_days_or_months_into_complete_counts() {
        let mixed = json!({"key":"2026-09-22","physical":3,"logical":3,"usageReportedRequests":2,
            "cacheReadReported":false,"cacheWriteReported":false,"cacheReportedInput":50,
            "tokens":{"input":60,"output":11,"reasoning":2,"cache":{"read":25,"write":8}}});
        let data = json!({"status":"ready","daily":{"total":mixed,"rows":[mixed]},
            "thisMonth":{"status":"ready","monthly":{"total":mixed,"rows":[]}},
            "monthly":{"rows":[]}, "breakdown":{"rowCount":1}});
        let report = present(
            &Query {
                view: View::Stats,
                ..Default::default()
            },
            &data,
            utc_date("2026-09-22").unwrap() + 43_200_000,
        );
        assert!(
            lines(&report, "2026-09-22").contains(
                &"Tokens input ≥60 · output ≥11 · reasoning ≥2 · cache read ≥25 · cache write ≥8"
                    .into()
            )
        );
        let month = lines(&report, "This month");
        for line in [
            "Tokens ≥60 in · ≥11 out · ≥2 reasoning",
            "Cache hit 50% · incomplete",
            "Cache read ≥25 · written ≥8",
        ] {
            assert!(month.iter().any(|shown| shown == line), "{line}: {month:?}");
        }
    }

    #[test]
    fn cache_accounting_month_requires_an_actual_read_and_a_valid_reported_input() {
        for (read, input, hit) in [
            (None, Some(100), "not reported"),
            (Some(0), Some(100), "0%"),
            (Some(0), Some(0), "not reported"),
            (Some(25), None, "not reported"),
            (Some(25), Some(20), "not reported"),
            (Some(25), Some(125), "20%"),
        ] {
            let month = json!({"status":"ready","monthly":{"total":{
                "logical":1,"physical":1,"cacheReadReported":true,"cacheWriteReported":false,
                "tokens":{"input":100,"output":200,"reasoning":100,"cache":{"read":read,"write":0}},
                "cacheReportedInput":input},"rows":[]}});
            let report = performance_report(None, month);
            let shown = lines(&report, "This month");
            assert!(
                shown.contains(&format!("Cache hit {hit}")),
                "read={read:?}, input={input:?}: {shown:?}"
            );
        }
    }

    #[test]
    fn usage_rows_distinguish_missing_partial_complete_and_legacy_tokens() {
        let row = |label, reported, input| {
            json!({
                "label":label, "logical":2, "usageReportedRequests":reported,
                "tokens":{"input":input}, "cacheReadReported":true, "cost":1.0
            })
        };
        let breakdown = json!({"status":"ready","breakdown":{
            "rows":[row("No measure",Some(0),0),row("Partial",Some(1),12),
                row("Complete",Some(2),0),row("Legacy",None,12)],
            "total":row("Total",Some(2),24)
        }});
        let report = present(
            &Query {
                view: View::Models,
                ..Query::default()
            },
            &breakdown,
            0,
        );
        let lines = |index: usize| report.rows[index].lines.join(" · ");
        assert!(lines(1).contains("Responses in this scope did not include token counts"));
        assert!(!lines(1).contains("Input 0"));
        assert!(lines(1).contains("Cost $1.0000"));
        assert!(lines(2).contains("Token counts from 1 of 2 responses; totals are lower bounds"));
        assert!(lines(2).contains("Total tokens ≥12"));
        assert!(lines(2).contains("Input ≥12"));
        assert!(lines(3).contains("Total tokens 0"));
        assert!(lines(4).contains("Total tokens 12"));
        assert!(!lines(4).contains("Token usage"));
    }

    #[test]
    fn usage_range_sets_the_exact_window_and_clears_a_custom_range() {
        let mut query = Query {
            view: View::Daily,
            offset: 200,
            ..Query::default()
        };
        for days in [Some(1), Some(30), Some(7), None] {
            query.change(Control::SetRange(days), None).unwrap();
            assert_eq!((query.days, query.offset), (days, 0));
        }
        query
            .change(Control::CustomRange("2024-02-29..2024-03-01".into()), None)
            .unwrap();
        query.change(Control::SetRange(Some(7)), None).unwrap();
        assert_eq!((query.custom, query.days), (None, Some(7)));
        let now = 1_800_000_000_000;
        let tomorrow = (now / DAY + 1) * DAY;
        query.change(Control::SetRange(Some(1)), None).unwrap();
        let (_, input) = query.operation(false, now);
        assert_eq!(input["payload"]["breakdown"]["from"], json!(tomorrow - DAY));
        assert_eq!(input["payload"]["breakdown"]["to"], json!(tomorrow));
    }

    #[test]
    fn usage_preserves_absence_lower_bounds_and_measured_speed() {
        let value = json!({
            "status":"ready","breakdown":{
                "total":{"logical":2},
                "nextOffset":100,
                "rows":[{
                    "label":"display name","model":{"providerID":"openai","id":"model","profile":"work"},
                    "tokens":{"input":2,"output":3,"reasoning":4,"cache":{"read":5,"write":6}},
                    "cacheReadReported":false,
                    "cost":0.5,"costCoverage":{"pricedRequests":1,"unpricedRequests":1},
                    "speed":{"generationP50TokensPerSecond":12,"generationP90TokensPerSecond":20,
                             "generationSamples":2,"providerTimedSamples":1,"observedSamples":1}
                },{
                    "label":"Unpriced"
                }]
            }
        });
        let query = Query {
            view: View::Models,
            ..Query::default()
        };
        let report = present(&query, &value, 1_800_000_000_000);
        assert_eq!(report.next, Some(100));
        assert_eq!(report.rows[1].label, "openai/model · profile work");
        let lines = &report.rows[1].lines;
        for line in [
            "Cache read ≥5",
            "Total tokens ≥20",
            "Cost $0.50 recorded",
            "Measured median tok/s 12",
            "Measured p90 tok/s 20",
        ] {
            assert!(
                lines.contains(&line.to_owned()),
                "missing {line} in {lines:?}"
            );
        }
        assert!(report.rows[2].lines.is_empty());
        assert!(present(&query, &json!({"status":"preparing"}), 1_800_000_000_000).preparing);
    }

    #[test]
    fn usage_retained_rows_follow_bun_keyboard_selection_order() {
        let keys = ["Gamma", "Alpha", "Beta", "Delta"];
        let mut index = 0;
        for (key, selected) in [
            ("down", "Alpha"),
            ("end", "Delta"),
            ("home", "Gamma"),
            ("pagedown", "Delta"),
            ("pageup", "Gamma"),
            ("up", "Gamma"),
        ] {
            index = retained_row_target(index, keys.len(), 4, key).unwrap();
            assert_eq!(keys[index], selected);
        }
        assert_eq!(retained_row_target(0, keys.len(), 2, "pagedown"), Some(2));
        assert_eq!(retained_row_target(0, 0, 4, "down"), None);
        assert_eq!(retained_row_target(0, keys.len(), 4, "escape"), None);
    }

    #[test]
    fn usage_report_details_preserve_pinned_bun_measured_and_historical_profile_fields() {
        for view in [
            View::Models,
            View::Daily,
            View::Hourly,
            View::Monthly,
            View::Agents,
        ] {
            let mut query = Query {
                view,
                ..Default::default()
            };
            if view == View::Models {
                query.group = Some("provider-profile-model");
            }
            let mut data = json!({
                "status":"ready","breakdown":{"rows":[{
                    "key":"typed-group","label":"Measured model","logical":2,"physical":3,
                    "tokens":{"input":100,"output":10,"reasoning":2,"cache":{"read":20,"write":5}},
                    "cost":10,"costProvenance":"recorded","costCoverage":{"pricedRequests":2,"unpricedRequests":1},
                    "speed":{"generationSamples":4,"generationP50TokensPerSecond":30,
                        "generationP90TokensPerSecond":60,"providerTimedSamples":1,"observedSamples":3,"samples":2}
                }]}
            });
            if view == View::Models {
                data["breakdown"]["rows"][0]["dimensions"] = json!({
                    "group":"provider-profile-model","providerID":"openai","modelID":"shared","profileState":"provider-default"
                });
            }
            let report = present(&query, &data, 0);
            let detail = report.rows[1].detail.as_ref().unwrap();
            assert_eq!(detail.key, "typed-group");
            assert!(
                detail
                    .lines
                    .iter()
                    .any(|line| line.contains("median 30.0 tok/s"))
            );
            assert!(
                detail
                    .lines
                    .iter()
                    .any(|line| line.contains("4 measured requests"))
            );
            assert!(
                detail
                    .lines
                    .iter()
                    .any(|line| line == "Cost $10.00 recorded")
            );
            assert_eq!(
                detail
                    .lines
                    .iter()
                    .any(|line| line == "Provider default at request time"),
                view == View::Models,
            );
        }
    }

    #[test]
    fn stream_performance_usage_retains_at_most_the_requested_page() {
        let query = Query {
            view: View::Sessions,
            ..Default::default()
        };
        let rows = (0..101)
            .map(|i| json!({"key":format!("ses_{i}"),"logical":1}))
            .collect::<Vec<_>>();
        let report = present(
            &query,
            &json!({"status":"ready","breakdown":{"rows":rows,"rowCount":101}}),
            0,
        );
        assert_eq!(report.rows.len(), 101, "total and 100 retained rows");
        assert_eq!(report.rows[100].detail.as_ref().unwrap().key, "ses_99");
        assert_eq!(report.next, Some(100));
        assert_eq!(report.freshness, Freshness::Partial);
    }

    #[test]
    fn usage_session_and_project_details_keep_exact_retained_keys() {
        for (view, key, label, expected) in [
            (View::Sessions, "ses_deleted", "", "Session ses_deleted"),
            (
                View::Sessions,
                "ses_titleless",
                "ses_titleless",
                "Session ses_titleless",
            ),
            (
                View::Projects,
                "prj_example",
                "Measured project",
                "Measured project",
            ),
        ] {
            let query = Query {
                view,
                ..Default::default()
            };
            let data = json!({"status":"ready","breakdown":{"rows":[{
                "key":key,"label":label,"logical":2,"physical":3,
                "tokens":{"input":100,"output":10,"reasoning":2,"cache":{"read":20,"write":5}},
                "cost":10,"costCoverage":{"pricedRequests":2,"unpricedRequests":1},
                "costProvenance":"recorded","speed":{"generationSamples":4,"generationP50TokensPerSecond":30}
            }]}});
            let report = present(&query, &data, 0);
            let row = &report.rows[1];
            assert_eq!(row.label, expected);
            let detail = row.detail.as_ref().unwrap();
            assert_eq!(detail.key, key);
            assert!(
                detail
                    .lines
                    .iter()
                    .any(|line| line == "Cost $10.00 recorded")
            );
            assert!(detail.lines.iter().any(|line| line == "Total tokens ≥137"));
            assert!(
                detail
                    .lines
                    .iter()
                    .any(|line| line.starts_with("≥ marks a lower bound"))
            );
            assert!(report.rows[0].detail.is_none());
        }
    }

    #[test]
    fn usage_totals_follow_pricing_coverage_independently_of_token_coverage() {
        for view in [
            View::Models,
            View::Daily,
            View::Hourly,
            View::Monthly,
            View::Sessions,
            View::Projects,
            View::Agents,
            View::Prompts,
            View::Tasks,
        ] {
            let query = Query {
                view,
                ..Default::default()
            };
            for (total, label) in [
                (
                    json!({"cost":0.5,"costCoverage":{"pricedRequests":2,"unpricedRequests":1}}),
                    "Cost $0.50 recorded",
                ),
                (
                    json!({"costCoverage":{"pricedRequests":0,"unpricedRequests":1}}),
                    "Cost Not priced",
                ),
            ] {
                let data = json!({"status":"ready","breakdown":{"total":total,"rows":[]}});
                let report = present(&query, &data, 1_800_000_000_000);
                assert!(
                    report.rows[0].lines.iter().any(|line| line == label),
                    "{view:?}: {:?}",
                    report.rows[0].lines
                );
            }
        }
    }

    #[test]
    fn usage_unit_totals_qualify_known_cost_without_inventing_child_costs() {
        let mut unit: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/usage-accounting-drilldown.json"
        ))
        .unwrap();
        let lines = unit_cost_lines(&unit);
        assert!(
            lines.iter().any(|line| line == "Total $0.02 recorded"),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|line| line.starts_with("Children $")));
        unit["total"] = unit["children"].clone();
        assert!(
            unit_cost_lines(&unit)
                .iter()
                .any(|line| line == "Total Not priced")
        );
    }

    #[test]
    fn usage_stats_marks_partially_priced_totals_even_without_a_cost_field() {
        let query = Query {
            view: View::Stats,
            ..Default::default()
        };
        for (total, label) in [
            (
                json!({"cost":0.5,"costCoverage":{"pricedRequests":2,"unpricedRequests":1}}),
                "Total cost $0.50 recorded",
            ),
            (
                json!({"costCoverage":{"pricedRequests":0,"unpricedRequests":1}}),
                "Total cost Not priced",
            ),
        ] {
            let data = json!({"status":"ready","daily":{"total":total,"rows":[]},"monthly":{"rows":[]},"breakdown":{"rowCount":1}});
            let report = present(&query, &data, 1_800_000_000_000);
            let totals = lines(&report, "Total");
            assert!(
                totals.iter().any(|line| line == label),
                "expected {label}: {totals:?}"
            );
        }
    }

    #[test]
    fn usage_stats_matches_pinned_bun_prepared_graph_summary() {
        let metric = |input: u64, complete: bool| {
            json!({
                "tokens":{"input":input,"output":input / 10,"reasoning":input / 40,"cache":{"read":input / 5,"write":input / 20}},
                "cacheReadReported":complete
            })
        };
        let mut rows = [
            ("2026-09-16", 1_000, true),
            ("2026-09-21", 2_000, true),
            ("2026-09-22", 4_000, false),
        ]
        .map(|(day, tokens, complete)| {
            let mut row = metric(tokens, complete);
            row["key"] = json!(day);
            row
        })
        .to_vec();
        let mut total = metric(3_000, true);
        total["cost"] = json!(1.5);
        let query = Query {
            view: View::Stats,
            ..Default::default()
        };
        let now = utc_date("2026-09-22").unwrap() + 12 * 3_600_000;
        let build = |rows: &[Value]| {
            let mut report = present(
                &query,
                &json!({
                    "status":"ready", "daily":{"total":total,"rows":rows},
                    "monthly":{"rows":[{"model":{"providerID":"openai","id":"gpt-6-luna"}}]},
                    "breakdown":{"rowCount":7}
                }),
                now,
            );
            report.rows.retain(|row| {
                ["Total", "Activity", "History", "Favorite model", "Sessions"]
                    .contains(&row.label.as_str())
            });
            report
        };
        let report = build(&rows);
        assert_eq!(
            report.rows[0].lines,
            ["Total tokens 4,125", "Total cost $1.50"]
        );
        assert_eq!(
            report.rows[1].lines,
            [
                "Active days 3/360",
                "Current streak 2 days",
                "Longest streak 2 days",
                "Busiest day 2026-09-22 · ≥5,500 tokens",
            ]
        );
        assert_eq!(
            report.rows[2].lines,
            ["Retained history only; missing days do not prove inactivity."]
        );
        assert_eq!(report.rows[3].lines, ["openai/gpt-6-luna"]);
        assert_eq!(report.rows[4].lines, ["7"]);

        let mut tied = metric(4_000, true);
        tied["key"] = json!("2026-09-20");
        rows.insert(1, tied);
        let tied = build(&rows);
        assert!(
            tied.rows[1]
                .lines
                .iter()
                .any(|line| line == "Busiest day 2026-09-20 · 5,500 tokens")
        );
        let empty = build(&[]);
        assert_eq!(
            empty.rows[2].lines,
            ["No usage recorded in the last 52 weeks."]
        );
    }

    #[test]
    fn usage_stats_keep_utc_daily_activity_and_allow_an_idle_current_day() {
        let now = utc_date("2026-12-01").unwrap() + 1;
        let query = Query {
            view: View::Stats,
            ..Default::default()
        };
        let data = json!({
            "status":"ready",
            "daily": {
                "total":{"logical":2},
                "rows":[
                    {"key":"2026-11-29","tokens":{"input":40}},
                    {"key":"2026-11-30","tokens":{"input":10}}
                ]
            },
            "monthly":{"rows": []},
            "breakdown":{"rowCount":1}
        });
        let report = present(&query, &data, now);
        assert_eq!(report.activity[0].date, "2025-12-07");
        assert_eq!(report.activity.last().unwrap().date, "2026-12-01");
        assert_eq!(streaks(&report.activity), (2, 2));
        let active = report
            .activity
            .iter()
            .filter(|day| day.tokens > 0)
            .collect::<Vec<_>>();
        assert_eq!(
            active.iter().map(|day| day.level).collect::<Vec<_>>(),
            [4, 2]
        );
        assert!(
            report
                .rows
                .iter()
                .any(|row| row.label == "Sessions" && row.lines == ["1"])
        );
    }

    #[test]
    fn usage_direct_incident_lookups_keep_exact_targets_and_report_scope() {
        let mut query = Query {
            view: View::Incidents,
            incident_bounds: (Some(20), None),
            ..Query::default()
        };
        let fields = || [" openai ".to_owned(), "gpt-5.6".into(), " build ".into()];
        query
            .change(
                Control::ReadIncidentDetail(IncidentDetail::Recent, fields()),
                None,
            )
            .unwrap();
        assert_eq!(query.incident_detail, Some(IncidentDetail::Recent));
        let recent = query.incident.as_ref().unwrap();
        assert_eq!(
            incident_detail_query(recent, IncidentDetail::Recent),
            json!({"query":{"provider":"openai","model":"gpt-5.6","agent":"build","limit":50}})
        );
        assert_eq!(query.incident_bounds, (Some(20), None));
        let prior = query.clone();
        assert!(
            query
                .change(
                    Control::ReadIncidentDetail(
                        IncidentDetail::Recent,
                        ["openai".into(), "gpt-5.6".into(), "two words".into()]
                    ),
                    None
                )
                .is_err()
        );
        assert!(
            query
                .change(
                    Control::ReadIncidentDetail(
                        IncidentDetail::Recent,
                        ["é".repeat(129), "gpt-5.6".into(), "".into()]
                    ),
                    None
                )
                .is_err()
        );
        assert_eq!(query, prior);

        query
            .change(
                Control::ReadIncidentDetail(IncidentDetail::Guidance, fields()),
                None,
            )
            .unwrap();
        let guidance = query.incident.as_ref().unwrap();
        assert!(guidance.agent.is_none());
        assert_eq!(
            incident_detail_query(guidance, IncidentDetail::Guidance),
            json!({"query":{"provider":"openai","model":"gpt-5.6"}})
        );
        query.change(Control::Refresh, None).unwrap();
        assert_eq!(query.incident_detail, Some(IncidentDetail::Guidance));
        query
            .change(Control::ReadIncidentReport("".into(), "".into()), None)
            .unwrap();
        assert!(query.incident.is_none() && query.incident_detail.is_none());
    }

    #[test]
    fn usage_incident_report_keeps_exact_optional_utc_bounds_and_fifty_row_pages() {
        let mut query = Query {
            view: View::Incidents,
            offset: 100,
            group_incidents_by_agent: true,
            ..Query::default()
        };
        let read =
            |from: &str, through: &str| Control::ReadIncidentReport(from.into(), through.into());
        query
            .change(read("1970-01-02T00:00:00.125Z", ""), None)
            .unwrap();
        assert_eq!(
            query.operation(false, 0),
            (
                "incident.report",
                json!({"query":{"group":"agent","offset":0,"limit":50,"from":86_400_125}})
            )
        );
        query.change(Control::Next, Some(50)).unwrap();
        assert_eq!(query.operation(false, 0).1["query"]["offset"], 50);
        query.change(Control::Previous, None).unwrap();
        assert_eq!(query.offset, 0);
        query.change(read("", "1970-01-02T00:01Z"), None).unwrap();
        assert_eq!(
            query.operation(true, 0).1,
            json!({"query":{"group":"agent","offset":0,"limit":50,"to":86_460_000}})
        );

        let previous = query.clone();
        for (from, through) in [
            ("1970-01-02T00:01Z", "1970-01-02T00:01Z"),
            ("1970-01-02T00:02Z", "1970-01-02T00:01Z"),
            ("2023-02-29T00:00Z", ""),
            ("2026-12-01T10:00:00", ""),
        ] {
            assert_eq!(
                query.change(read(from, through), None),
                Err(INCIDENT_RANGE_ERROR)
            );
            assert_eq!(query, previous);
        }
        query.change(read("", ""), None).unwrap();
        assert_eq!(
            query.operation(false, 0).1,
            json!({"query":{"group":"agent","offset":0,"limit":50}})
        );
        let blank = present(&query, &json!({"groups":0,"rows":[]}), 0);
        assert_eq!(
            blank.status.as_deref(),
            Some("No incidents reported for this range.")
        );
        assert!(blank.next.is_none());
        let malformed = present(&query, &json!({"groups":0}), 0);
        assert_eq!(
            malformed.status.as_deref(),
            Some("Incidents could not be read. Refresh to retry.")
        );

        assert_eq!(utc_iso_timestamp(86_400_125), "1970-01-02T00:00:00.125Z");
        assert_eq!(
            incident_bounds("1970-01-02T00:00:00.1Z", "1970-01-02T00:00:00.2Z"),
            Ok((Some(86_400_100), Some(86_400_200)))
        );
    }

    #[test]
    fn usage_incident_rows_keep_exact_model_and_agent_for_detail_and_utc_last() {
        let query = Query {
            view: View::Incidents,
            group_incidents_by_agent: true,
            ..Default::default()
        };
        let data = json!({
            "groups":101,
            "rows":[{"providerID":"openai","modelID":"gpt-5.6","agent":"build","fallbacks":3,
                "escalated":2,"rejected":7,"last": 86_401_000}]
        });
        let report = present(&query, &data, 86_401_000);
        assert_eq!(report.next, Some(50));
        assert_eq!(
            report.rows[0].incident,
            Some(IncidentTarget {
                provider: "openai".into(),
                model: "gpt-5.6".into(),
                agent: Some("build".into())
            })
        );
        assert_eq!(
            report.rows[0].lines,
            [
                "Fallbacks 3",
                "Escalated 2",
                "Rejected 7",
                "Last 1970-01-02 00:00:01 UTC"
            ]
        );
    }

    #[test]
    fn usage_invalidation_accepts_index_notices_and_legacy_events() {
        assert!(invalidated(None));
        assert!(invalidated(Some(&json!({"type": "session.usage.updated"}))));
        assert!(invalidated(Some(
            &json!({"kind": "INDEX_NOTICE_USAGE_UPDATED"})
        )));
        assert!(invalidated(Some(
            &json!({"kind": "INDEX_NOTICE_QUOTA_PACE"})
        )));
        assert!(invalidated(Some(&json!({
            "kind": "INDEX_NOTICE_SESSION_STATE",
            "state": "INDEX_SESSION_STATE_COMPLETED"
        }))));
        assert!(!invalidated(Some(&json!({
            "kind": "INDEX_NOTICE_SESSION_STATE",
            "state": "INDEX_SESSION_STATE_IDLE"
        }))));
        assert!(!invalidated(Some(
            &json!({"kind": "INDEX_NOTICE_MCP_INVALIDATED"})
        )));
    }

    #[test]
    fn the_default_overview_request_is_the_canonical_prepared_query() {
        let now = 1_800_000_123_456;
        let usage_reports::Query::Dashboard(input) =
            usage_reports::default_query(usage_reports::View::Overview, now as i64)
        else {
            panic!("Overview is a dashboard query")
        };
        let canonical: Value =
            serde_json::from_str(&ycoding_schema::stringify_json(&input.encode())).unwrap();
        let (operation, request) = Query::default().operation(false, now);
        assert_eq!(operation, "usage.dashboard");
        assert_eq!(request["payload"], canonical);
        let (_, refreshed) = Query::default().operation(true, now);
        assert_eq!(refreshed["payload"]["refresh"], true);
        assert_eq!(refreshed["payload"]["daily"], canonical["daily"]);
    }

    #[test]
    fn wording_family_scope_reads_recorded_cost_with_one_price_coverage_line() {
        let family = json!({
            "scope":"family","logical":4022,"usageReportedRequests":4022,
            "tokens":{"input":1_000_000,"output":20_000,"reasoning":0,"cache":{"read":300_000,"write":0}},
            "cacheReadReported":true,"cost":167.6525095,
            "costCoverage":{"pricedRequests":927,"unpricedRequests":3095}
        });
        assert_eq!(scope_spend(&family).label(), "$167.65 recorded");
        assert_eq!(
            PriceCoverage::read(&family)
                .map(PriceCoverage::label)
                .as_deref(),
            Some("927 of 4,022 requests priced")
        );
        let rows = scope_usage(&family);
        let value = |label: &str| {
            rows.iter()
                .find(|(name, _)| *name == label)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(value("Recorded cost"), Some("$167.65 recorded"));
        assert_eq!(value("Prices"), Some("927 of 4,022 requests priced"));
        assert_eq!(value("Tokens"), Some("1,320,000"));
        assert_eq!(value("Cache read"), Some("300,000"));
        assert_eq!(
            rows.iter().filter(|(name, _)| *name == "Prices").count(),
            1,
            "coverage appears once per scope"
        );
        assert!(
            rows.iter()
                .all(|(name, value)| !name.contains("Coverage") && !value.contains('{')),
            "{rows:?}"
        );
        let session = json!({"scope":"session","logical":2,"usageReportedRequests":2,
            "tokens":{"input":1,"output":1,"reasoning":0,"cache":{"read":0,"write":0}},
            "cost":2.5,"costCoverage":{"pricedRequests":2,"unpricedRequests":0}});
        let rows = scope_usage(&session);
        assert!(rows.contains(&("Recorded cost", "$2.50".into())));
        assert!(rows.iter().all(|(name, _)| *name != "Prices"));
    }

    #[test]
    fn wording_cost_states_follow_the_state_table() {
        assert_eq!(Spend::Priced(167.6525095).label(), "$167.65");
        assert_eq!(Spend::Incomplete(167.6525095).label(), "$167.65 recorded");
        assert_eq!(Spend::Priced(0.).label(), "$0.00", "pricing confirmed zero");
        assert_eq!(Spend::Incomplete(0.).label(), "Not priced");
        assert_eq!(Spend::Unreported.label(), "No recorded cost");
        assert_eq!(
            PriceCoverage {
                priced: 0,
                total: 12
            }
            .label(),
            "No prices for these 12 requests."
        );
        let unpriced =
            json!({"logical":12,"costCoverage":{"pricedRequests":0,"unpricedRequests":12}});
        assert_eq!(
            PriceCoverage::read(&unpriced)
                .map(PriceCoverage::label)
                .as_deref(),
            Some("No prices for these 12 requests.")
        );
        assert!(
            !scope_usage(&unpriced)
                .iter()
                .any(|(_, value)| value.contains("$0.00"))
        );
        assert_eq!(
            PriceCoverage::read(&json!({"costCoverage":{"pricedRequests":3,"unpricedRequests":0}})),
            None
        );
        for spend in [
            Spend::Unreported,
            Spend::Incomplete(1.),
            Spend::Incomplete(0.),
        ] {
            let label = spend.label().to_lowercase();
            assert!(
                !label.contains("unreported") && !label.contains("incomplete"),
                "{label}"
            );
        }
    }

    #[test]
    fn a_failed_refresh_keeps_the_scoped_sample_time_and_names_the_cause() {
        let at = 1_800_000_000_000;
        let mut report = Report {
            freshness: Freshness::Snapshot(at),
            ..Report::default()
        };
        report.retain_sample();
        report.freshness = Freshness::Stale;
        report.retain_sample();
        assert_eq!(report.saved_at, Some(at));
        assert_eq!(
            report.freshness_label(Freshness::Stale, false),
            format!("Showing the last saved report · from {}", utc_timestamp(at))
        );
        assert_eq!(
            report.refresh_failure("Machine did not answer in 10 s."),
            format!(
                "Could not refresh this report: Machine did not answer in 10 s. The saved report from {} stays visible. Use Refresh to try again.",
                utc_timestamp(at)
            )
        );
        assert_eq!(
            Report::default().freshness_label(Freshness::Stale, false),
            "Showing the last saved report"
        );
    }

    #[test]
    fn wording_freshness_names_the_update_time_and_zone() {
        let at = 1_800_000_000_000;
        assert_eq!(
            Freshness::Snapshot(at).label(false),
            format!("Updated {}", utc_timestamp(at))
        );
        assert!(utc_timestamp(at).ends_with(" UTC"));
        assert_eq!(
            Freshness::Snapshot(at).label(true),
            format!("Updated {} · Updating", utc_timestamp(at))
        );
        for freshness in [
            Freshness::Unknown,
            Freshness::Loading,
            Freshness::Unavailable,
            Freshness::Stale,
            Freshness::Partial,
            Freshness::Empty,
        ] {
            let label = freshness.label(false);
            for banned in ["Loading…", "Unavailable", "Partial data", "Not reported"] {
                assert!(!label.contains(banned), "{freshness:?}: {label}");
            }
        }
    }

    #[test]
    fn a_rebuilding_store_shows_the_words_of_the_machine() {
        let notice = "Usage is being rebuilt after the update. Nothing was lost.";
        let report = present(
            &Query::default(),
            &json!({"status":"preparing","notice":notice}),
            10,
        );
        assert_eq!(report.status.as_deref(), Some(notice));
    }

    #[test]
    fn wording_preparation_names_its_place_and_next_action_and_no_cost_is_never_zero() {
        let report = present(&Query::default(), &json!({"status":"preparing"}), 10);
        let status = report.status.expect("a preparing report explains itself");
        assert!(
            status.contains("on this machine") && status.contains("Refresh"),
            "{status}"
        );
        assert!(!status.contains("runtime publishes"), "{status}");
        assert_eq!(Spend::Unreported.label(), NO_RECORDED_COST);
        assert_eq!(Spend::Unreported.amount(), None);
        assert_ne!(Spend::Unreported.label(), Spend::Priced(0.).label());
    }

    #[test]
    fn wording_an_empty_completed_period_names_its_dates() {
        let now = 1_800_000_000_000;
        let today = now / DAY;
        let query = Query {
            view: View::Daily,
            days: Some(7),
            ..Query::default()
        };
        let report = present(
            &query,
            &json!({"status":"ready","breakdown":{"rows":[],"rowCount":0,"total":{"logical":0}}}),
            now,
        );
        assert_eq!(
            report.status,
            Some(format!(
                "No requests from {} to {} UTC.",
                date_key((today - 6) * DAY),
                date_key(today * DAY)
            ))
        );
    }

    #[test]
    fn wording_provider_limits_follow_the_state_table_for_every_account() {
        let now = 1_800_000_000_000;
        let provider = |id: &str, label: &str, status: &str, source: &str, windows: Value| {
            json!({"providerID":id,"label":label,"status":status,"source":source,
                "stability":"stable","updatedAt":now - 60_000,"windows":windows})
        };
        let window = json!([{"id":"5h","label":"5 hours","unit":"percent","used":40.0}]);
        let providers = json!([
            provider(
                "openai",
                "OpenAI",
                "unauthorized",
                "provider_api",
                json!([])
            ),
            provider("zai", "Z.ai", "unsupported", "provider_api", json!([])),
            provider(
                "anthropic",
                "Anthropic",
                "available",
                "response_headers",
                json!([])
            ),
            provider("google", "Google", "stale", "provider_api", window),
        ]);
        let report = present(
            &Query {
                view: View::Usage,
                ..Query::default()
            },
            &json!({"status":"ready","quota":{"status":"ready","providers":providers,
                "forecast":{"localRates":[]}}}),
            now,
        );
        let message = |label: &str| {
            report
                .rows
                .iter()
                .find(|row| row.label == label && row.quota.is_some())
                .and_then(|row| row.lines.first().cloned())
        };
        assert_eq!(
            message("OpenAI").as_deref(),
            Some("Sign in to OpenAI to see limits")
        );
        assert_eq!(
            message("Z.ai").as_deref(),
            Some("Z.ai does not provide limits for this account type.")
        );
        assert_eq!(
            message("Anthropic").as_deref(),
            Some("Limits appear after the first response that includes quota data.")
        );
        assert_eq!(
            message("Google"),
            Some(format!(
                "Last checked successfully at {}. The latest check failed.",
                utc_timestamp(now - 60_000)
            ))
        );
        let google = report
            .rows
            .iter()
            .find(|row| row.label == "Google")
            .unwrap();
        assert_eq!(google.quota.as_ref().unwrap().windows.len(), 1);
    }

    #[test]
    fn wording_token_coverage_explains_its_lower_bound() {
        let unreported = json!({"logical":3,"usageReportedRequests":0});
        let partial = json!({"logical":3,"usageReportedRequests":1});
        assert_eq!(
            coverage(&unreported).and_then(Coverage::note).as_deref(),
            Some("Responses in this scope did not include token counts")
        );
        assert_eq!(
            coverage(&partial).and_then(Coverage::note).as_deref(),
            Some("Token counts from 1 of 3 responses; totals are lower bounds")
        );
    }

    #[test]
    fn ledger_bars_aggregate_real_tokens_and_cost_without_fabricating_missing_days() {
        let days = (0..7)
            .map(|index| SpendDay {
                date: format!("2026-12-{:02}", 13 + index),
                weekday: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][index],
                spend: (index > 0).then_some(Spend::Priced(10.0)),
                input_tokens: (index > 0).then_some(100_000),
                output_tokens: (index > 0).then_some(20_000),
                bounds: Default::default(),
            })
            .collect::<Vec<_>>();
        let tokens = build_ledger_bars(&days, LedgerRange::Days7, LedgerMetric::Tokens);
        assert_eq!(tokens.bars.len(), 7);
        assert_eq!(tokens.total_input, 600_000);
        assert_eq!(tokens.total_output, 120_000);
        assert_eq!(tokens.bars[0].cost, None);
        assert_eq!(tokens.axis_limit, 200_000.0);
        assert_eq!(compact_tokens(2_700_000), "2.7M");
        assert_eq!(compact_tokens(104_000), "104k");

        let weeks = build_ledger_bars(&days, LedgerRange::Weeks4, LedgerMetric::Cost);
        assert_eq!(weeks.bars.len(), 4);
        assert_eq!(weeks.bars[0].label, "W1");
        assert_eq!(weeks.bars[0].cost, None);
        assert_eq!(weeks.bars[3].label, "W4");
        assert_eq!(weeks.bars[3].cost, Some(60.0));
        assert_eq!(nice_axis_ceiling(0.0, LedgerMetric::Tokens), 100.0);
        assert_eq!(nice_axis_ceiling(145.5, LedgerMetric::Cost), 150.0);
    }

    #[test]
    fn screen_ids_map_bijectively_to_all_13_usage_views() {
        let mut seen = std::collections::BTreeSet::new();
        let mut descriptions = std::collections::BTreeSet::new();
        for id in 117..=129 {
            let view = View::for_screen(id).expect("screen ID in 117..=129 maps to a View");
            assert_eq!(view.screen_id(), id);
            assert!(seen.insert(view.label()));
            assert!(descriptions.insert(view.description()));
        }
        assert_eq!(seen.len(), View::ALL.len());
        assert_eq!(descriptions.len(), View::ALL.len());
        for invalid in [0, 1, 14, 15, 16, 17, 116, 130, usize::MAX] {
            assert_eq!(View::for_screen(invalid), None);
        }
        assert_eq!(
            ledger_preset_for_screen(16),
            Some((LedgerRange::Days7, LedgerMetric::Tokens, false))
        );
        assert_eq!(
            ledger_preset_for_screen(17),
            Some((LedgerRange::Weeks4, LedgerMetric::Cost, true))
        );
        assert_eq!(ledger_preset_for_screen(117), None);
    }

    #[test]
    fn ledger_quotas_toggle_and_screen_preset_control_quota_disclosure() {
        let mut query = Query::default();
        assert!(!query.ledger_quotas_open);
        query
            .change(Control::SetLedgerQuotasOpen(true), None)
            .unwrap();
        assert!(query.ledger_quotas_open);
        query.change(Control::ToggleLedgerQuotas, None).unwrap();
        assert!(!query.ledger_quotas_open);
        query.change(Control::ToggleLedgerQuotas, None).unwrap();
        assert!(query.ledger_quotas_open);
        query
            .change(Control::SetLedgerRange(LedgerRange::Weeks4), None)
            .unwrap();
        assert!(query.ledger_quotas_open);
    }

    #[test]
    fn ledger_bars_distinguish_measured_zero_from_unmeasured_days() {
        let days = vec![
            SpendDay {
                date: "2026-12-18".into(),
                weekday: "Fri",
                spend: None,
                input_tokens: None,
                output_tokens: None,
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-19".into(),
                weekday: "Sat",
                spend: Some(Spend::Priced(0.0)),
                input_tokens: Some(0),
                output_tokens: Some(0),
                bounds: Default::default(),
            },
        ];
        let series = build_ledger_bars(&days, LedgerRange::Days7, LedgerMetric::Cost);
        assert_eq!(series.bars[0].measured_days, 0);
        assert!(!series.bars[0].tokens_reported);
        assert_eq!(series.bars[0].cost, None);
        assert_eq!(series.bars[1].measured_days, 1);
        assert!(series.bars[1].tokens_reported);
        assert_eq!(series.bars[1].cost, Some(0.0));
        assert_eq!(series.total_cost, Some(0.0));
        assert!(series.any_priced);
        assert!(series.all_priced);

        let priced_without_tokens = vec![SpendDay {
            date: "2026-12-19".into(),
            weekday: "Sat",
            spend: Some(Spend::Priced(1.0)),
            input_tokens: None,
            output_tokens: None,
            bounds: Default::default(),
        }];
        let token_series = build_ledger_bars(
            &priced_without_tokens,
            LedgerRange::Days7,
            LedgerMetric::Tokens,
        );
        assert_eq!(token_series.bars[0].measured_days, 1);
        assert!(!token_series.bars[0].tokens_reported);
        assert_eq!(token_series.bars[0].input_tokens, 0);
        assert_eq!(token_series.bars[0].output_tokens, 0);
    }

    #[test]
    fn ledger_bars_preserve_partial_pricing_and_never_fabricate_unmeasured_buckets() {
        let days = vec![
            SpendDay {
                date: "2026-12-13".into(),
                weekday: "Sun",
                spend: None,
                input_tokens: None,
                output_tokens: None,
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-14".into(),
                weekday: "Mon",
                spend: Some(Spend::Unreported),
                input_tokens: Some(50_000),
                output_tokens: Some(10_000),
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-15".into(),
                weekday: "Tue",
                spend: Some(Spend::Incomplete(4.5)),
                input_tokens: Some(40_000),
                output_tokens: Some(5_000),
                bounds: Default::default(),
            },
            SpendDay {
                date: "2026-12-16".into(),
                weekday: "Wed",
                spend: Some(Spend::Priced(10.0)),
                input_tokens: Some(60_000),
                output_tokens: Some(15_000),
                bounds: Default::default(),
            },
        ];
        let cost = build_ledger_bars(&days, LedgerRange::Days7, LedgerMetric::Cost);
        assert_eq!(cost.bars[0].measured_days, 0);
        assert!(!cost.bars[0].tokens_reported);
        assert_eq!(cost.bars[0].cost, None);
        assert_eq!(cost.bars[1].measured_days, 1);
        assert!(cost.bars[1].tokens_reported);
        assert_eq!(cost.bars[1].unpriced_days, 1);
        assert_eq!(cost.bars[1].cost, None);
        assert!(!cost.bars[1].partial_cost);
        assert_eq!(cost.bars[2].cost, Some(4.5));
        assert!(cost.bars[2].partial_cost);
        assert_eq!(cost.bars[3].cost, Some(10.0));
        assert!(!cost.bars[3].partial_cost);
        assert_eq!(cost.measured_days, 3);
        assert_eq!(cost.unpriced_days, 2);
        assert!(cost.any_priced);
        assert!(!cost.all_priced);
        assert!(cost.partial_cost);
        assert_eq!(cost.total_cost, Some(14.5));
        assert_eq!(cost.total_input, 150_000);
        assert_eq!(cost.total_output, 30_000);

        let weeks = build_ledger_bars(&days, LedgerRange::Weeks4, LedgerMetric::Cost);
        assert_eq!(weeks.bars[0].measured_days, 0);
        assert_eq!(weeks.bars[0].cost, None);
        assert_eq!(weeks.bars[3].measured_days, 3);
        assert_eq!(weeks.bars[3].unpriced_days, 2);
        assert!(weeks.bars[3].partial_cost);
        assert_eq!(weeks.bars[3].cost, Some(14.5));
    }

    #[test]
    fn overview_ledger_requests_and_builds_28_days_for_weeks4_and_7_days_for_days7() {
        let now = 1_766_145_600_000_u64;
        let mut query = Query::default();
        let (_, seven_payload) = query.operation(false, now);
        assert_eq!(seven_payload["payload"]["daily"]["limit"], json!(7));
        let seven = ledger(
            &json!({ "daily": { "rows": [], "total": {} }, "breakdown": { "rows": [] } }),
            now,
            query.ledger_range,
        );
        assert_eq!(seven.days.len(), 7);

        query
            .change(Control::SetLedgerRange(LedgerRange::Weeks4), None)
            .unwrap();
        let (_, four_week_payload) = query.operation(false, now);
        assert_eq!(four_week_payload["payload"]["daily"]["limit"], json!(28));
        let four_week = ledger(
            &json!({ "daily": { "rows": [], "total": {} }, "breakdown": { "rows": [] } }),
            now,
            query.ledger_range,
        );
        assert_eq!(four_week.days.len(), 28);
    }

    #[test]
    fn usage_query_retains_filters_and_range_across_report_views() {
        let mut query = Query::default();
        query
            .change(Control::Select(View::for_screen(118).unwrap()), None)
            .unwrap();
        query.change(Control::SetRange(Some(30)), None).unwrap();
        query
            .change(Control::Filter(0, "openai".into()), None)
            .unwrap();
        for screen in [123, 119, 120, 121, 122, 124, 125, 126, 127] {
            query
                .change(Control::Select(View::for_screen(screen).unwrap()), None)
                .unwrap();
            assert_eq!(query.days, Some(30));
            assert_eq!(query.filters[0].as_deref(), Some("openai"));
        }
        query
            .change(Control::Select(View::for_screen(128).unwrap()), None)
            .unwrap();
        assert_eq!(query.days, None);
        assert_eq!(query.filters[0], None);
    }

    #[test]
    fn period_navigation_shifts_bounds_and_retains_offset_across_report_views() {
        let now = 1_766_145_600_000_u64;
        let mut query = Query::default();
        let (_, current_payload) = query.operation(false, now);
        assert_eq!(query.period_offset, 0);

        query.change(Control::ShiftPeriod(-1), None).unwrap();
        assert_eq!(query.period_offset, 1);
        let (_, prev_payload) = query.operation(false, now);
        let prev_from = prev_payload["payload"]["daily"]["from"].as_u64().unwrap();
        let prev_to = prev_payload["payload"]["daily"]["to"].as_u64().unwrap();
        assert_eq!(prev_to - prev_from, 7 * DAY);
        if let Some(cur_from) = current_payload["payload"]["daily"]["from"].as_u64() {
            assert_eq!(prev_to, cur_from);
        }
        let prev_report = present(
            &query,
            &json!({
                "status": "ready",
                "daily": { "rows": [], "total": { "logical": 0 } },
                "breakdown": { "rows": [], "total": { "logical": 0 } }
            }),
            now,
        );
        let prev_ledger = prev_report.ledger.as_ref().unwrap();
        assert_eq!(prev_ledger.days.len(), 7);
        assert_eq!(prev_ledger.days[0].date, date_key(prev_from));
        assert_eq!(prev_ledger.days[6].date, date_key(prev_to - DAY));

        query.change(Control::ResetPeriod, None).unwrap();
        assert_eq!(query.period_offset, 0);

        query.change(Control::Select(View::Models), None).unwrap();
        query.change(Control::SetRange(Some(7)), None).unwrap();
        query.change(Control::ShiftPeriod(-2), None).unwrap();
        assert_eq!(query.period_offset, 2);
        query.change(Control::Select(View::Daily), None).unwrap();
        assert_eq!(query.days, Some(7));
        assert_eq!(query.period_offset, 2);
        query.change(Control::ShiftPeriod(1), None).unwrap();
        assert_eq!(query.period_offset, 1);
        query.change(Control::SetRange(Some(30)), None).unwrap();
        assert_eq!(query.period_offset, 0);
    }

    #[test]
    fn scoped_report_summary_and_bars_preserve_real_totals_partial_pricing_and_drilldown_targets() {
        let now = 1_766_145_600_000_u64;
        let models = present(
            &Query {
                view: View::Models,
                ..Default::default()
            },
            &json!({
                "status": "ready",
                "breakdown": {
                    "rowCount": 2,
                    "total": {
                        "logical": 6,
                        "tokens": { "input": 120000, "output": 30000, "total": 150000 },
                        "cost": 4.25,
                        "costCoverage": { "pricedRequests": 4, "unpricedRequests": 2 }
                    },
                    "rows": [
                        {
                            "key": "openai/gpt-5",
                            "label": "GPT-5",
                            "logical": 4,
                            "tokens": { "input": 80000, "output": 20000, "total": 100000 },
                            "cost": 4.25,
                            "costCoverage": { "pricedRequests": 4, "unpricedRequests": 0 }
                        },
                        {
                            "key": "local/llama",
                            "label": "Llama",
                            "logical": 2,
                            "tokens": { "input": 40000, "output": 10000, "total": 50000 },
                            "costCoverage": { "pricedRequests": 0, "unpricedRequests": 2 }
                        }
                    ]
                }
            }),
            now,
        );
        let summary = models.summary.as_ref().expect("models summary");
        assert_eq!(summary.primary_value, "GPT-5");
        assert_eq!(summary.secondary_value, "2");
        assert!(
            summary
                .primary_note
                .as_deref()
                .is_some_and(|note| note.contains("$4.25") && note.contains("recorded"))
        );
        assert_eq!(models.bars.len(), 2);
        assert_eq!(models.bars[0].total_tokens, 100_000);
        assert_eq!(models.bars[0].requests, 4);
        assert_eq!(bar_value(&models.bars[0], ReportMetric::Cost), Some(4.25));
        assert_eq!(bar_value(&models.bars[1], ReportMetric::Cost), None);
        assert_eq!(
            bar_value_label(&models.bars[1], ReportMetric::Cost),
            "Not priced"
        );

        let projects = present(
            &Query {
                view: View::Projects,
                ..Default::default()
            },
            &json!({
                "status": "ready",
                "breakdown": {
                    "rowCount": 1,
                    "total": { "logical": 3, "tokens": { "input": 5000, "output": 1000, "total": 6000 }, "cost": 0.5 },
                    "rows": [{
                        "key": "/tmp/example-project",
                        "label": "Example",
                        "logical": 3,
                        "tokens": { "input": 5000, "output": 1000, "total": 6000 },
                        "cost": 0.5,
                        "dimensions": { "workspaceID": "ws_main" }
                    }]
                }
            }),
            now,
        );
        assert_eq!(projects.bars.len(), 1);
        assert_eq!(
            projects.bars[0].key.as_deref(),
            Some("/tmp/example-project")
        );
        assert_eq!(projects.bars[0].workspace.as_deref(), Some("ws_main"));

        let sessions = present(
            &Query {
                view: View::Sessions,
                ..Default::default()
            },
            &json!({
                "status": "ready",
                "breakdown": {
                    "rowCount": 1,
                    "total": { "logical": 2, "tokens": { "input": 3000, "output": 500, "total": 3500 }, "cost": 0.12 },
                    "rows": [{
                        "key": "ses_abc123",
                        "label": "Release audit",
                        "logical": 2,
                        "tokens": { "input": 3000, "output": 500, "total": 3500 },
                        "cost": 0.12
                    }]
                }
            }),
            now,
        );
        assert_eq!(sessions.bars.len(), 1);
        assert_eq!(sessions.bars[0].session_id.as_deref(), Some("ses_abc123"));
    }

    #[test]
    fn quota_snapshots_rank_active_and_windowed_providers_before_unsupported_catalog_entries() {
        let now = 1_800_000_000_000;
        let provider = |id: &str, label: &str, status: &str, windows: Value| {
            json!({
                "providerID": id,
                "label": label,
                "status": status,
                "source": "provider_api",
                "stability": "stable",
                "updatedAt": now - 60_000,
                "windows": windows,
            })
        };
        let window = json!([{"id": "5h", "label": "5 hours", "unit": "percent", "used": 27.0}]);
        let providers = json!([
            provider("302ai", "302ai", "unsupported", json!([])),
            provider("abacus", "Abacus", "unsupported", json!([])),
            provider("openai", "OpenAI", "available", window.clone()),
            provider("google", "Google", "stale", window),
            provider("anthropic", "Anthropic", "unauthorized", json!([])),
        ]);
        let report = present(
            &Query {
                view: View::Usage,
                ..Query::default()
            },
            &json!({
                "status": "ready",
                "quota": {
                    "status": "ready",
                    "providers": providers,
                    "forecast": { "localRates": [] }
                }
            }),
            now,
        );
        let labels: Vec<&str> = report
            .rows
            .iter()
            .filter(|row| row.quota.is_some())
            .map(|row| row.label.as_str())
            .collect();
        assert_eq!(
            labels,
            vec!["Anthropic", "Google", "OpenAI", "302ai", "Abacus"]
        );
    }

    #[test]
    fn view_titles_match_v3_usage_report_headings_for_screens_117_to_129() {
        let expected = [
            (117, "Usage overview"),
            (118, "Models"),
            (119, "Daily usage"),
            (120, "Hourly usage"),
            (121, "Monthly usage"),
            (122, "Session usage"),
            (123, "Project usage"),
            (124, "Performance stats"),
            (125, "Agent usage"),
            (126, "Prompt usage"),
            (127, "Task usage"),
            (128, "Model incidents"),
            (129, "Provider limits"),
        ];
        for (screen, title) in expected {
            let view = View::for_screen(screen).expect("screen maps to Usage view");
            assert_eq!(view.title(), title);
        }
    }

    #[test]
    fn usage_query_preserves_ledger_range_metric_and_quotas_across_view_switches() {
        let mut query = Query::default();
        query
            .change(Control::SetLedgerRange(LedgerRange::Weeks4), None)
            .unwrap();
        query
            .change(Control::SetLedgerMetric(LedgerMetric::Cost), None)
            .unwrap();
        query
            .change(Control::SetLedgerQuotasOpen(true), None)
            .unwrap();
        query.change(Control::Select(View::Projects), None).unwrap();
        query.change(Control::Select(View::Overview), None).unwrap();
        assert_eq!(query.ledger_range, LedgerRange::Weeks4);
        assert_eq!(query.ledger_metric, LedgerMetric::Cost);
        assert!(query.ledger_quotas_open);
    }

    fn hours(value: i64) -> u64 {
        value as u64 * 3_600_000
    }

    fn zoned(name: &str, offset: fn(i64) -> i64) -> Query {
        Query {
            zone: Zone {
                utc: false,
                name: Some(name.into()),
                offset,
            },
            view: View::Daily,
            days: Some(7),
            ..Query::default()
        }
    }

    #[test]
    fn a_zone_ahead_of_utc_after_local_midnight_counts_and_names_the_local_day() {
        let query = zoned("Asia/Bangkok", |_| 7 * 3_600);
        let now = utc_date("2026-12-25").unwrap() + hours(20);
        let local = |date: &str| utc_date(date).unwrap() - hours(7);
        assert_eq!(
            query.period_bounds(now),
            Some((local("2026-12-20"), local("2026-12-27")))
        );
        let (_, payload) = query.operation(false, now);
        assert_eq!(payload["payload"]["breakdown"]["timeZone"], "Asia/Bangkok");
        assert_eq!(payload["payload"]["breakdown"]["from"], local("2026-12-20"));
        assert_eq!(
            query.empty_period(now),
            "No requests from 2026-12-20 to 2026-12-26."
        );
        assert_eq!(query.zone.label(), "Asia/Bangkok");
        assert_eq!(query.zone.stamp(now), "2026-12-26 03:00:00");
    }

    #[test]
    fn a_half_hour_zone_starts_its_day_at_local_midnight() {
        let query = zoned("Asia/Kolkata", |_| 5 * 3_600 + 1_800);
        let midnight = utc_date("2026-12-26").unwrap() - 19_800_000;
        assert_eq!(query.zone.start(query.zone.day(midnight)), midnight);
        assert_ne!(query.zone.day(midnight - 1), query.zone.day(midnight));
    }

    #[test]
    fn calendar_reports_request_independent_period_totals_in_the_same_dashboard() {
        let now = utc_date("2026-12-26").unwrap();
        for (view, group, slot, comparison, limit) in [
            (View::Hourly, "hour", "daily", "hour", 1),
            (View::Monthly, "month", "monthly", "provider", 200),
        ] {
            let mut query = zoned("Asia/Bangkok", |_| 25_200);
            query.view = view;
            query.offset = 100;
            query.sort = Some("tokens");
            query.ascending = Some(true);
            query.filters = ["local", "editor", "small", "medium"].map(|s| Some(s.into()));
            let (from, to) = query.period_bounds(now).unwrap();
            let (operation, input) = query.operation(false, now);
            assert_eq!(operation, "usage.dashboard");
            let scope = json!({
                "timeZone":"Asia/Bangkok", "from":from, "to":to,
                "providerID":"local", "profile":"editor", "modelID":"small", "selectedEffort":"medium"
            });
            let mut primary = scope.clone();
            primary.as_object_mut().unwrap().extend(
                serde_json::from_value::<serde_json::Map<String, Value>>(
                    json!({"group":group,"offset":100,"limit":100,"sort":"tokens","order":"asc"}),
                )
                .unwrap(),
            );
            let mut auxiliary = scope;
            auxiliary.as_object_mut().unwrap().extend(serde_json::from_value::<serde_json::Map<String,Value>>(
                json!({"group":comparison,"offset":0,"limit":limit,"sort":"steps","order":"desc"})
            ).unwrap());
            assert_eq!(
                input,
                json!({"payload":{"breakdown":primary,(slot):auxiliary}})
            );
            query.group = Some("model");
            let (_, changed) = query.operation(false, now);
            assert!(changed["payload"].get(slot).is_none());
            assert_eq!(changed["payload"]["breakdown"]["group"], "model");
        }
    }

    #[test]
    fn calendar_reports_peak_uses_the_full_period_before_pagination_not_the_first_twelve_bars() {
        let now = utc_date("2026-12-26").unwrap();
        let winner = json!({"key":"2026-10-25T01:00:00+00:00","label":"2026-10-25T01:00 +00:00","logical":71});
        let repeated = json!({"key":"2026-10-25T01:00:00+01:00","label":"2026-10-25T01:00 +01:00","logical":3});
        for (count, offset) in [(13, 0), (101, 0), (101, 100)] {
            let mut query = zoned("Europe/London", |_| 0);
            query.view = View::Hourly;
            query.days = None;
            query.offset = offset;
            let mut rows:Vec<_>=(0..count-2).map(|index| {
                let stamp=format!("2026-10-{:02}T{:02}:00",20+index/24,index%24);
                json!({"label":format!("{stamp} +01:00"),"key":format!("{stamp}:00+01:00"),"logical":1})
            }).collect();
            rows.extend([repeated.clone(), winner.clone()]);
            let total = json!({"logical":count-2+3+71});
            let mut data = json!({"status":"ready","asOf":now,"revision":"scope-1",
                "breakdown":{"scope":"backend","group":"hour","rowCount":count,"total":total,
                    "rows":&rows[offset as usize..rows.len().min(offset as usize+100)]},
                "daily":{"scope":"backend","group":"hour","rowCount":count,"nextOffset":1,"total":total,"rows":[winner]}
            });
            if count > 100 && offset == 0 {
                data["breakdown"]["nextOffset"] = json!(100);
            }
            let report = present(&query, &data, now);
            assert_eq!(report.bars.len(), if offset == 0 { 12 } else { 1 });
            let shown = report.summary.unwrap();
            assert_eq!(shown.primary_value, "2026-10-25T01:00 +00:00");
            assert_eq!(shown.secondary_value, "71");
            assert_eq!(shown.secondary_caption, "Peak requests");
        }
    }

    #[test]
    fn calendar_reports_count_a_single_step_and_month() {
        for (view, group, slot, expected) in [
            (View::Monthly, "month", "monthly", "1 month · 1 step"),
            (View::Hourly, "hour", "daily", "1 total step"),
        ] {
            let query = Query {
                view,
                ..Default::default()
            };
            let total =
                json!({"logical":1,"costCoverage":{"pricedRequests":0,"unpricedRequests":1}});
            let key = if view == View::Hourly {
                "2026-12-31T03:00:00.000Z"
            } else {
                "2026-12"
            };
            let section = json!({"group":group,"scope":"backend","total":total,"rowCount":1,
                "rows":[{"key":key,"label":key,"logical":1}]});
            let mut data =
                json!({"status":"ready","asOf":5,"revision":"period","breakdown":section});
            data[slot] = if view == View::Hourly {
                section
            } else {
                json!({"group":"provider","scope":"backend","total":total,"rowCount":1,
                    "rows":[{"key":r#"["provider","local"]"#,"label":"local","logical":1,
                        "dimensions":{"group":"provider","providerID":"local"}}]})
            };
            let summary = present(&query, &data, 6).summary.unwrap();
            assert_eq!(summary.secondary_value, "1");
            assert_eq!(summary.secondary_note.as_deref(), Some(expected));
        }
    }

    #[test]
    fn calendar_reports_distinguish_a_partial_provider_page_from_invalid_and_empty_results() {
        let query = Query {
            view: View::Monthly,
            ..Default::default()
        };
        let providers: Vec<_> = (0..200)
            .map(|index| {
                let id = format!("service-{index:03}");
                json!({"key":format!(r#"["provider","{id}"]"#),"label":id,"logical":1,
                "dimensions":{"group":"provider","providerID":id}})
            })
            .collect();
        let mut data = json!({"status":"ready","asOf":5,"revision":"period",
            "breakdown":{"scope":"backend","group":"month","rowCount":1,"total":{"logical":201},
                "rows":[{"key":"2026-12","label":"2026-12","logical":201}]},
            "monthly":{"scope":"backend","group":"provider","total":{"logical":201},
                "rows":providers,"rowCount":201,"nextOffset":200}});
        let page = present(&query, &data, 6);
        assert_eq!(page.freshness, Freshness::Partial);
        assert_eq!(page.providers.len(), 200);
        assert_eq!(page.providers[199], ("service-199".into(), 1));
        assert_eq!(page.summary.unwrap().secondary_value, "201");
        assert_eq!(
            page.status.as_deref(),
            Some("Showing 200 of 201 providers for the selected period.")
        );
        for (path, replacement) in [
            ("/monthly/nextOffset", json!(199)),
            (
                "/monthly/rows/1/dimensions/providerID",
                json!("service-000"),
            ),
            ("/monthly/rows/1/logical", json!(0)),
            ("/monthly/total/logical", json!(200)),
        ] {
            let mut invalid = data.clone();
            *invalid.pointer_mut(path).unwrap() = replacement;
            let report = present(&query, &invalid, 6);
            assert_eq!(report.freshness, Freshness::Partial, "{path}");
            assert_eq!(report.bars.len(), 1);
            assert!(report.providers.is_empty());
            assert_eq!(report.summary.unwrap().secondary_value, NOT_REPORTED);
        }
        data["breakdown"] =
            json!({"scope":"backend","group":"month","rowCount":0,"total":{"logical":0},"rows":[]});
        data.as_object_mut().unwrap().remove("monthly");
        let waiting = present(&query, &data, 6);
        assert_eq!(waiting.freshness, Freshness::Partial);
        assert!(waiting.preparing);
        assert_eq!(waiting.summary.unwrap().secondary_value, NOT_REPORTED);
        data["monthly"] = json!({"scope":"backend","group":"provider","rowCount":0,"total":{"logical":0},"rows":[]});
        let confirmed = present(&query, &data, 6);
        assert_eq!(confirmed.freshness, Freshness::Empty);
        assert!(!confirmed.preparing);
        assert_eq!(confirmed.summary.unwrap().secondary_value, "0");
    }

    #[test]
    fn calendar_reports_preserve_rows_but_never_claim_a_peak_from_a_missing_or_unrelated_section() {
        let query = Query {
            view: View::Hourly,
            ..Default::default()
        };
        let total = json!({"logical":4});
        let mut data = json!({"status":"ready","asOf":10,"revision":"backend-1",
            "breakdown":{"scope":"backend","group":"hour","total":total,"rowCount":1,
            "rows":[{"key":"2026-10-25T00:00:00.000Z","label":"2026-10-25T00:00 UTC","logical":4}]}});
        let valid = data["breakdown"].clone();
        for (path, replacement) in [
            ("scope", json!("session")),
            ("group", json!("model")),
            ("rows", json!([])),
            ("total", json!({"logical":5})),
        ] {
            data["daily"] = valid.clone();
            data["daily"][path] = replacement;
            let partial = present(&query, &data, 10);
            assert_eq!(partial.bars.len(), 1);
            assert_eq!(partial.freshness, Freshness::Partial, "{path}");
            if let Some(summary) = partial.summary {
                assert_ne!(summary.primary_value, "2026-10-25T00:00 UTC");
                assert!(!matches!(summary.secondary_value.as_str(), "0" | "4"));
            }
        }
        data.as_object_mut().unwrap().remove("daily");
        let missing = present(&query, &data, 10);
        assert_eq!(missing.bars.len(), 1);
        assert_eq!(missing.freshness, Freshness::Partial);
        assert!(missing.preparing);
        data["daily"] = valid;
        let restored = present(&query, &data, 10);
        assert_eq!(restored.summary.unwrap().secondary_value, "4");
        data["backfilling"] = json!(true);
        assert_eq!(present(&query, &data, 10).freshness, Freshness::Stale);
    }

    #[test]
    fn revamp_usage_today_is_a_local_calendar_day_across_a_clock_change() {
        let mut query = zoned("Europe/London", |ms| {
            if ms >= 1_774_746_000_000 { 3_600 } else { 0 }
        });
        query.change(Control::Select(View::Hourly), None).unwrap();
        query.change(Control::SetRange(Some(1)), None).unwrap();
        let now = utc_date("2026-03-29").unwrap() + hours(12);
        let (from, to) = query.period_bounds(now).unwrap();
        assert_eq!(to - from, hours(23));
        assert_eq!(query.period_label(now), "Today");
        assert_eq!(query.chart_period_label(now), "Today · Europe/London");
        let (_, request) = query.operation(false, now);
        let group = &request["payload"]["breakdown"];
        assert_eq!(group["timeZone"], "Europe/London");
        assert_eq!(group["from"], from);
        assert_eq!(group["to"], to);
        query.change(Control::ShiftPeriod(-1), None).unwrap();
        assert_eq!(query.period_label(now), "2026-03-28 – 2026-03-28");
        assert_eq!(
            query.chart_period_label(now),
            "2026-03-28 – 2026-03-28 · Europe/London"
        );
        query.change(Control::Select(View::Monthly), None).unwrap();
        assert_eq!(query.zone.label(), "Europe/London");
        assert_eq!(query.period_bounds(now), Some((from - DAY, from)));
    }

    #[test]
    fn a_clock_change_day_is_one_local_day_of_twenty_three_hours() {
        let query = zoned("Europe/London", |ms| {
            if ms >= 1_774_746_000_000 { 3_600 } else { 0 }
        });
        let day = utc_date("2026-03-29").unwrap() / DAY;
        assert_eq!(query.zone.start(day + 1) - query.zone.start(day), hours(23));
    }

    #[test]
    fn the_overview_dashboard_asks_for_local_days_in_the_local_zone() {
        let query = Query {
            zone: zoned("Asia/Bangkok", |_| 7 * 3_600).zone,
            ..Query::default()
        };
        let now = utc_date("2026-12-25").unwrap() + hours(20);
        let (_, payload) = query.operation(false, now);
        assert_eq!(payload["payload"]["daily"]["timeZone"], "Asia/Bangkok");
        assert_eq!(payload["payload"]["breakdown"]["timeZone"], "Asia/Bangkok");
        assert_eq!(
            payload["payload"]["daily"]["to"],
            utc_date("2026-12-27").unwrap() - hours(7)
        );
    }

    #[test]
    fn the_prepared_overview_payload_moves_to_the_local_days() {
        let query = zoned("Asia/Bangkok", |_| 7 * 3_600);
        let at = |date: &str| utc_date(date).unwrap();
        let mut payload = json!({
            "daily": {"from": at("2026-12-19"), "to": at("2026-12-26")},
            "monthly": {"from": at("2026-07-01"), "to": at("2026-12-26")},
        });
        query.local_days(&mut payload, at("2026-12-25") + hours(20));
        assert_eq!(payload["daily"]["from"], at("2026-12-20") - hours(7));
        assert_eq!(payload["daily"]["to"], at("2026-12-27") - hours(7));
        assert_eq!(payload["monthly"]["from"], at("2026-07-01") - hours(7));
    }

    fn performance_report(days: Option<u64>, month: Value) -> Report {
        let query = Query {
            view: View::Stats,
            days,
            ..Default::default()
        };
        let data = json!({
            "status":"ready",
            "live":{"active":2,"streaming":1,"outputTokensPerSecond":41.25},
            "daily":{"total":{},"rows":[
                {"key":"2026-09-01","physical":9},
                {"key":"2026-09-22","physical":4,"logical":4,
                 "tokens":{"input":1500,"output":200,"reasoning":0,"cache":{"read":800,"write":50}},
                 "outcomes":{"completed":3,"failed":1,"cancelled":0},
                 "speed":{"firstOutputP50Ms":420,"firstOutputP95Ms":1250,"totalP50Ms":2000,"outputTokensPerSecond":33},
                 "concurrency":1.5}
            ]},
            "monthly":{"rows":[]},
            "breakdown":{"rowCount":1},
            "thisMonth":month
        });
        present(
            &query,
            &data,
            utc_date("2026-09-22").unwrap() + 12 * 3_600_000,
        )
    }

    fn lines<'a>(report: &'a Report, label: &str) -> &'a [String] {
        &report
            .rows
            .iter()
            .find(|row| row.label == label)
            .unwrap()
            .lines
    }

    #[test]
    fn performance_stats_show_the_chosen_window_and_name_missing_figures() {
        let report = performance_report(None, Value::Null);
        assert_eq!(
            lines(&report, "Live generation"),
            [
                "Active generations 2 · 1 streaming",
                "Live output ≈ 41.3 tok/s"
            ]
        );
        assert_eq!(
            lines(&report, "2026-09-22"),
            [
                "Requests 4",
                "Tokens input 1.5K · output 200 · reasoning 0 · cache read 800 · cache write 50",
                "Time to first output p50 420 ms · p95 1.3 s",
                "Request latency p50 2 s · p95 not reported",
                "Error rate 25%",
                "Output throughput 33 tok/s",
                "Average concurrency 1.5",
            ]
        );
        assert_eq!(lines(&report, "2026-09-21"), ["No requests on this day"]);
        assert_eq!(
            lines(&report, "2026-09-01"),
            [
                "Requests 9",
                "Tokens input not reported · output not reported · reasoning not reported · cache read not reported · cache write not reported",
                "Time to first output p50 not reported · p95 not reported",
                "Request latency p50 not reported · p95 not reported",
                "Error rate not reported",
                "Output throughput not reported",
                "Average concurrency not reported"
            ]
        );
        let week = performance_report(Some(7), Value::Null);
        assert!(week.rows.iter().all(|row| row.label != "2026-09-01"));
        assert!(week.rows.iter().any(|row| row.label == "2026-09-16"));
        assert!(week.rows.iter().all(|row| row.label != "2026-09-15"));
        let today = performance_report(Some(1), Value::Null);
        assert!(today.rows.iter().all(|row| row.label != "2026-09-21"));
    }

    #[test]
    fn performance_stats_name_an_empty_window_and_a_reported_cache_hit() {
        let query = Query {
            view: View::Stats,
            days: Some(7),
            ..Default::default()
        };
        let data = json!({
            "status":"ready",
            "daily":{"total":{},"rows":[]},
            "monthly":{"rows":[]},
            "breakdown":{"rowCount":0},
            "thisMonth":{"status":"ready","monthly":{
                "total":{"tokens":{"input":600,"cache":{"read":200}},"cacheReadReported":true,"cacheReportedInput":800},"speed":{},"rows":[]
            }}
        });
        let report = present(&query, &data, utc_date("2026-09-22").unwrap());
        assert_eq!(
            lines(&report, "Last 7 days"),
            ["No requests in this window"]
        );
        assert_eq!(
            lines(&report, "Live generation"),
            ["Live generation not reported"]
        );
        let month = lines(&report, "This month");
        assert!(month.iter().any(|line| line == "Cache hit 25%"));
        assert!(
            month
                .iter()
                .any(|line| line == "Average generation speed not reported")
        );
    }

    #[test]
    fn performance_stats_show_this_month_and_its_state() {
        let month = json!({"status":"ready","monthly":{
            "total":{"physical":12,"logical":12,"tokens":{"input":2000,"output":300,"reasoning":10,"cache":{"read":0,"write":0}},"cost":1.5,"costProvenance":"recorded"},
            "speed":{"generationSamples":2,"meanTokensPerSecond":120.4,"firstOutputP50Ms":300},
            "rows":[
                {"key":"a","model":{"providerID":"openai","id":"slow"},"physical":2,"speed":{"meanTokensPerSecond":10}},
                {"key":"b","model":{"providerID":"openai","id":"fast"},"physical":3,"speed":{"meanTokensPerSecond":90,"firstOutputP95Ms":500}}
            ]
        }});
        let report = performance_report(None, month);
        let shown = lines(&report, "This month");
        for line in [
            "Average generation speed 120 tok/s",
            "Time to first output p50 300 ms · p95 not reported",
            "Cache hit not reported",
            "Cache read not reported · written not reported",
            "Cost $1.50 · Recorded provider cost",
            "Request outcomes not reported",
        ] {
            assert!(shown.iter().any(|shown| shown == line), "{line}");
        }
        let models: Vec<_> = report
            .rows
            .iter()
            .filter(|row| row.label.starts_with("Model speed"))
            .map(|row| row.label.as_str())
            .collect();
        assert_eq!(
            models,
            [
                "Model speed this month · openai/fast",
                "Model speed this month · openai/slow"
            ]
        );
        assert_eq!(
            lines(
                &performance_report(None, json!({"status":"failed"})),
                "This month"
            ),
            ["Could not be read. Refresh to try again."]
        );
        assert_eq!(
            lines(
                &performance_report(None, json!({"status":"preparing"})),
                "This month"
            ),
            ["Still being prepared. Refresh to read it again."]
        );
    }

    #[test]
    fn a_month_counts_cache_reads_over_the_input_that_reported_them() {
        let month = |read: u64, write: u64, input: u64, complete: bool, reported: Option<u64>| {
            json!({"status":"ready","monthly":{
                "total":{"physical":3,"logical":3,"tokens":{"input":input,"output":10,"reasoning":5,"cache":{"read":read,"write":write}},"cacheReadReported":complete,"cacheWriteReported":complete,"cacheReportedInput":reported},
                "speed":{},"rows":[]
            }})
        };
        for (data, hit, counts) in [
            (
                month(700, 100, 600, true, Some(1400)),
                "Cache hit 50%",
                "Cache read 700 · written 100",
            ),
            (
                month(700, 100, 1600, false, Some(1400)),
                "Cache hit 50% · incomplete",
                "Cache read ≥700 · written ≥100",
            ),
            (
                month(0, 0, 1000, false, None),
                "Cache hit not reported",
                "Cache read not reported · written not reported",
            ),
            (
                month(0, 0, 1000, true, Some(1000)),
                "Cache hit 0%",
                "Cache read 0 · written 0",
            ),
        ] {
            let report = performance_report(None, data);
            let shown = lines(&report, "This month");
            for line in [hit, counts] {
                assert!(shown.iter().any(|shown| shown == line), "{line}: {shown:?}");
            }
        }
    }

    #[test]
    fn performance_stats_ask_for_this_calendar_month_by_model() {
        let now = utc_date("2026-09-22").unwrap() + 12 * 3_600_000;
        let input = Query {
            view: View::Stats,
            ..Default::default()
        }
        .month_input(now);
        assert_eq!(
            input,
            json!({"payload":{"monthly":{"group":"model","offset":0,"limit":200,"sort":"cost","order":"desc",
                "from":utc_date("2026-09-01").unwrap(),"to":utc_date("2026-09-23").unwrap()}}})
        );
    }

    #[test]
    fn cost_view_per_turn_names_every_figure_for_a_screen_reader() {
        let unit = json!({"total":{"tokens":{"input":1200,"output":80,"cache":{"read":0}},"cost":{"total":0.5}}});
        assert_eq!(
            spoken_cost_lines(&unit, &["Total $0.50".into(), "Main $0.50".into()]),
            [
                "Input 1200",
                "Output 80",
                "Cache read not reported",
                "Total cost $0.50",
                "Main $0.50",
            ]
        );
        assert_eq!(
            spoken_cost_lines(&json!({"total":{}}), &[]),
            [
                "Input not reported",
                "Output not reported",
                "Cache read not reported",
                "Cost not reported",
            ]
        );
    }
}
