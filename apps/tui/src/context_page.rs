use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::chrome::{BACKGROUND, BORDER, LABEL, SUBDUED, TEXT, WARNING};
use crate::session::{App, context_estimate_prefix};
use crate::terminal::{self, Ink, Key, Line};

const CATEGORIES: [&str; 5] = [
    "Conversation",
    "Tool results",
    "Source files",
    "Memory",
    "Instructions",
];
const RING_COLS: usize = 17;
const RING_ROWS: usize = 7;
const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

#[derive(Debug, Default)]
pub(crate) struct Page {
    row: usize,
    open: BTreeSet<usize>,
    back: usize,
    scroll: usize,
    pub source: Option<Source>,
    pub earlier: Option<Earlier>,
}

#[derive(Debug)]
pub(crate) enum Earlier {
    Reading,
    Read(Vec<Value>),
    Failed,
}

pub(crate) enum Wanted {
    Page,
    All(String),
}

#[derive(Debug)]
pub(crate) struct Source {
    pub session: String,
    name: String,
    running: bool,
    pub data: Option<Result<Box<Child>, String>>,
}

#[derive(Debug)]
pub(crate) struct Child {
    pub messages: Vec<Value>,
    pub older: bool,
    pub diagnostics: Option<Value>,
}

struct Shown<'a> {
    messages: Cow<'a, [Value]>,
    older: bool,
    diagnostics: Option<&'a Value>,
    child: Option<&'a Source>,
    notice: Option<String>,
}

fn active(state: &str) -> bool {
    matches!(
        state,
        "starting" | "running" | "waiting" | "cancelling" | "supervising"
    )
}

fn subagents(app: &App) -> Vec<&Value> {
    app.composer
        .page
        .as_ref()
        .filter(|page| Some(page.parent.as_str()) == app.id.as_deref())
        .map_or_else(Vec::new, |page| {
            page.tasks
                .iter()
                .filter(|task| task["sessionID"].is_string())
                .collect()
        })
}

fn lost(app: &App, source: &Source) -> Option<&'static str> {
    app.composer
        .page
        .as_ref()
        .filter(|page| Some(page.parent.as_str()) == app.id.as_deref())?;
    let task = subagents(app)
        .into_iter()
        .find(|task| task["sessionID"] == source.session.as_str());
    match task {
        None => Some("is no longer available"),
        Some(task) if source.running && !task["state"].as_str().is_some_and(active) => {
            Some("ended")
        }
        Some(_) => None,
    }
}

fn compacted(messages: &[Value]) -> bool {
    messages
        .iter()
        .any(|message| message["type"] == "compaction" && message["status"] == "completed")
}

fn merged(all: &[Value], resident: &[Value]) -> Vec<Value> {
    let mut result = all.to_vec();
    let index = all
        .iter()
        .enumerate()
        .filter_map(|(at, message)| Some((message["id"].as_str()?, at)))
        .collect::<BTreeMap<_, _>>();
    for message in resident {
        match message["id"].as_str().and_then(|id| index.get(id)) {
            Some(at) => result[*at] = message.clone(),
            None => result.push(message.clone()),
        }
    }
    result
}

fn shown<'a>(app: &'a App, page: &'a Page) -> Shown<'a> {
    let mut shown = resident(app, page);
    match &page.earlier {
        Some(Earlier::Read(all)) => {
            shown.messages = Cow::Owned(merged(all, &shown.messages));
            shown.older = false;
        }
        state => {
            shown.older = shown.older || compacted(&shown.messages);
            let note = match state {
                Some(Earlier::Reading) => Some("Reading earlier turns…"),
                Some(Earlier::Failed) => Some("Earlier turns could not be read · ← tries again"),
                _ => None,
            };
            if let Some(note) = note {
                shown.notice = Some(note.into());
            }
        }
    }
    shown
}

fn resident<'a>(app: &'a App, page: &'a Page) -> Shown<'a> {
    let parent = |notice| Shown {
        messages: Cow::Borrowed(&app.transcript.messages),
        older: app.transcript.before.is_some(),
        diagnostics: app.diagnostics.as_ref(),
        child: None,
        notice,
    };
    let Some(source) = &page.source else {
        return parent(None);
    };
    if let Some(reason) = lost(app, source) {
        return parent(Some(format!(
            "{} {reason} · showing the parent Session",
            source.name
        )));
    }
    let data = source.data.as_ref().and_then(|data| data.as_ref().ok());
    Shown {
        messages: Cow::Borrowed(data.map_or(&[][..], |data| &data.messages)),
        older: data.is_some_and(|data| data.older),
        diagnostics: data.and_then(|data| data.diagnostics.as_ref()),
        child: Some(source),
        notice: match &source.data {
            None => Some("Reading this subagent's context…".into()),
            Some(Err(error)) => Some(format!(
                "Could not read this subagent's context: {} · s next source",
                terminal::safe(error)
            )),
            Some(Ok(_)) => None,
        },
    }
}

struct Window {
    used: Option<u64>,
    estimated: &'static str,
    limit: Option<u64>,
    split: Option<[u64; 7]>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    cost: Option<f64>,
    message: Option<usize>,
}

struct Point {
    message: usize,
    compacted: Option<(Option<u64>, Option<u64>)>,
}

struct Category {
    total: Option<u64>,
    children: Vec<(&'static str, Option<u64>, bool)>,
}

impl Page {
    pub(crate) fn next_source(&mut self, app: &App) -> Option<String> {
        let tasks = subagents(app);
        let at = self
            .source
            .as_ref()
            .filter(|source| lost(app, source).is_none())
            .and_then(|source| {
                tasks
                    .iter()
                    .position(|task| task["sessionID"] == source.session.as_str())
            });
        self.back = 0;
        self.scroll = 0;
        self.earlier = None;
        self.source = tasks.get(at.map_or(0, |at| at + 1)).and_then(|task| {
            let session = task["sessionID"].as_str()?;
            let agent = task["agent"].as_str().unwrap_or("Subagent");
            let name = match task["description"].as_str() {
                Some(description) => format!("{agent} · {description}"),
                None => agent.to_owned(),
            };
            Some(Source {
                session: session.to_owned(),
                name: terminal::safe(&name),
                running: task["state"].as_str().is_some_and(active),
                data: None,
            })
        });
        self.source.as_ref().map(|source| source.session.clone())
    }

    pub(crate) fn wanted(&mut self, app: &App) -> Option<Wanted> {
        if self.back + 1 < point_count(app, self) {
            return None;
        }
        if self.source.is_none() && app.transcript.before.is_some() {
            return Some(Wanted::Page);
        }
        if matches!(self.earlier, Some(Earlier::Reading | Earlier::Read(_)))
            || !shown(app, self).older
        {
            return None;
        }
        let session = match &self.source {
            Some(source) => source.session.clone(),
            None => app.id.clone()?,
        };
        self.earlier = Some(Earlier::Reading);
        Some(Wanted::All(session))
    }

    pub(crate) fn read(&mut self, app: &App, session: &str, result: Result<Vec<Value>, String>) {
        let current = self
            .source
            .as_ref()
            .map(|source| source.session.as_str())
            .or(app.id.as_deref());
        if current != Some(session) {
            return;
        }
        let before = point_count(app, self);
        self.earlier = Some(result.map_or(Earlier::Failed, Earlier::Read));
        let after = point_count(app, self);
        if after > before {
            self.back = (self.back + 1).min(after - 1);
        }
    }

    pub(crate) fn key(&mut self, app_points: usize, key: &Key, page: usize) -> bool {
        let last = CATEGORIES.len() - 1;
        match key {
            Key::Escape => return false,
            Key::Up if self.scroll > 0 => self.scroll -= 1,
            Key::Up => self.row = self.row.saturating_sub(1),
            Key::Down if self.row < last => self.row += 1,
            Key::Down => self.scroll += 1,
            Key::PageUp => self.scroll = self.scroll.saturating_sub(page),
            Key::PageDown => self.scroll += page,
            Key::Left => self.back = (self.back + 1).min(app_points.saturating_sub(1)),
            Key::Right => self.back = self.back.saturating_sub(1),
            Key::Enter => {
                if !self.open.remove(&self.row) {
                    self.open.insert(self.row);
                }
                self.scroll = 0;
            }
            _ => {}
        }
        true
    }
}

pub(crate) fn point_count(app: &App, page: &Page) -> usize {
    points(&shown(app, page).messages).len()
}

fn points(messages: &[Value]) -> Vec<Point> {
    let mut compacted = None;
    let mut result = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        match message["type"].as_str() {
            Some("compaction") if message["status"] == "completed" => {
                compacted = Some((
                    message["metrics"]["inputTokens"].as_u64(),
                    message["metrics"]["retainedTokens"].as_u64(),
                ));
            }
            Some("assistant") if used(message).0.is_some() || message["finish"].is_string() => {
                result.push(Point {
                    message: index,
                    compacted: compacted.take(),
                })
            }
            _ => {}
        }
    }
    if result
        .iter()
        .all(|point| used(&messages[point.message]).0.is_none())
    {
        result.clear();
    }
    result
}

type Compacted = (usize, String, String);

/// Each turn's window as bars, and the latest compaction with its turn and sizes.
pub(crate) fn turn_bars(messages: &[Value], width: usize) -> Option<(String, Option<Compacted>)> {
    let (mut values, mut compacted) = (Vec::new(), None);
    for message in messages {
        match message["type"].as_str() {
            Some("compaction") if message["status"] == "completed" => {
                compacted = Some((
                    values.len() + 1,
                    recorded(message["metrics"]["inputTokens"].as_u64()),
                    recorded(message["metrics"]["retainedTokens"].as_u64()),
                ));
            }
            Some("assistant") if used(message).0.is_some() || message["finish"].is_string() => {
                values.push(used(message).0);
            }
            _ => {}
        }
    }
    let peak = values.iter().copied().flatten().max();
    if peak.is_none() && compacted.is_none() {
        return None;
    }
    let peak = peak.unwrap_or(1).max(1);
    let bars = values
        .iter()
        .skip(values.len().saturating_sub(width))
        .map(|value| {
            value.map_or('·', |value| {
                BARS[(value * 7).div_ceil(peak).min(7) as usize]
            })
        })
        .collect();
    Some((bars, compacted))
}

fn used(message: &Value) -> (Option<u64>, &'static str) {
    if let Some(value) = message["diagnostics"]["contextUsed"].as_u64() {
        return (Some(value), "");
    }
    let tokens = &message["tokens"];
    let parts = [
        &tokens["input"],
        &tokens["output"],
        &tokens["reasoning"],
        &tokens["cache"]["read"],
        &tokens["cache"]["write"],
    ];
    if parts.iter().all(|part| part.as_u64().is_none()) {
        return (None, "");
    }
    (
        Some(parts.iter().filter_map(|part| part.as_u64()).sum()),
        "~",
    )
}

fn split(value: &Value) -> Option<[u64; 7]> {
    value.is_object().then(|| {
        [
            "system",
            "tools",
            "user",
            "assistant",
            "reasoning",
            "toolCalls",
            "other",
        ]
        .map(|key| value[key].as_u64().unwrap_or(0))
    })
}

fn window(shown: &Shown, points: &[Point], back: usize) -> Window {
    let selected = points
        .len()
        .checked_sub(back + 1)
        .and_then(|at| points.get(at));
    let message = selected.map(|point| &shown.messages[point.message]);
    if back == 0
        && let Some(diagnostics) = shown.diagnostics
    {
        let reported = |key: &str, flag: &str| {
            (diagnostics["cache"][flag] == true)
                .then(|| diagnostics["tokens"][key].as_u64())
                .flatten()
        };
        return Window {
            used: diagnostics["context"]["total"].as_u64(),
            estimated: context_estimate_prefix(diagnostics),
            limit: diagnostics["context"]["limit"].as_u64(),
            split: split(&diagnostics["contextBreakdown"]),
            cache_read: reported("cacheRead", "readReported"),
            cache_write: reported("cacheWrite", "writeReported"),
            cost: diagnostics["estimatedCost"].as_f64(),
            message: selected.map(|point| point.message),
        };
    }
    let Some(message) = message else {
        return Window {
            used: None,
            estimated: "",
            limit: None,
            split: None,
            cache_read: None,
            cache_write: None,
            cost: None,
            message: None,
        };
    };
    let (total, estimated) = used(message);
    Window {
        used: total,
        estimated,
        limit: message["diagnostics"]["contextLimit"].as_u64(),
        split: split(&message["diagnostics"]["contextBreakdown"]),
        cache_read: message["tokens"]["cache"]["read"].as_u64(),
        cache_write: message["tokens"]["cache"]["write"].as_u64(),
        cost: message["cost"].as_f64(),
        message: selected.map(|point| point.message),
    }
}

fn weights(messages: &[Value], end: Option<usize>) -> [u64; 5] {
    let mut weights = [0_u64; 5];
    for message in messages.iter().take(end.unwrap_or(0)) {
        if message["type"] == "compaction" && message["status"] == "completed" {
            weights = [0; 5];
        }
        for part in message["content"].as_array().into_iter().flatten() {
            if part["type"] != "tool" {
                continue;
            }
            let group = match part["name"].as_str().unwrap_or_default() {
                "shell" | "bash" => 0,
                "grep" | "glob" | "websearch" | "codesearch" => 1,
                "read" => 3,
                "memory" | "memory_search" => 4,
                _ => 2,
            };
            let size = part["state"]["input"].to_string().len()
                + part["state"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| item["text"].as_str())
                    .map(str::len)
                    .sum::<usize>();
            weights[group] += size as u64;
        }
    }
    weights
}

fn apportion(total: u64, weights: [u64; 5]) -> [u64; 5] {
    let sum = weights
        .iter()
        .map(|weight| u128::from(*weight))
        .sum::<u128>();
    let mut shares = [0_u64; 5];
    if sum == 0 {
        return shares;
    }
    let mut rest = [(0_u128, 0_usize); 5];
    for (index, weight) in weights.iter().enumerate() {
        let scaled = u128::from(total) * u128::from(*weight);
        shares[index] = (scaled / sum) as u64;
        rest[index] = (scaled % sum, index);
    }
    rest.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let left = total - shares.iter().sum::<u64>();
    for (_, index) in rest.iter().take(left as usize) {
        shares[*index] += 1;
    }
    shares
}

fn categories(messages: &[Value], window: &Window) -> [Category; 5] {
    let Some([system, tools, user, assistant, reasoning, calls, other]) = window.split else {
        return CATEGORIES.map(|_| Category {
            total: None,
            children: Vec::new(),
        });
    };
    let [shell, search, rest, read, memory] = apportion(calls, weights(messages, window.message));
    let unattributed = calls - shell - search - rest - read - memory;
    let mut results = vec![
        ("Shell output", Some(shell), true),
        ("Search results", Some(search), true),
        ("Other tool results", Some(rest), true),
    ];
    if unattributed > 0 {
        results.push(("Not attributed to a tool", Some(unattributed), false));
    }
    [
        Category {
            total: Some(user + assistant + reasoning),
            children: vec![
                ("Your messages", Some(user), false),
                ("Replies", Some(assistant), false),
                ("Reasoning", Some(reasoning), false),
            ],
        },
        Category {
            total: Some(shell + search + rest + unattributed),
            children: results,
        },
        Category {
            total: Some(read + other),
            children: vec![
                ("Workspace files", Some(read), true),
                ("Attached files and media", Some(other), false),
            ],
        },
        Category {
            total: Some(memory),
            children: vec![
                ("Notes and saved knowledge", Some(memory), true),
                ("Retrieved references", None, false),
            ],
        },
        Category {
            total: Some(system + tools),
            children: vec![
                ("System prompt and rules", Some(system), false),
                ("Tool definitions", Some(tools), false),
                ("Goal", None, false),
            ],
        },
    ]
}

fn count(value: Option<u64>) -> String {
    let Some(value) = value else {
        return "—".into();
    };
    let digits = value.to_string();
    let mut text = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            text.push(',');
        }
        text.push(ch);
    }
    text
}

fn recorded(value: Option<u64>) -> String {
    value.map_or_else(|| "not reported".into(), |value| count(Some(value)))
}

fn styled(spans: Vec<(crate::style::Color, String)>, width: usize) -> Line {
    let mut used = 0;
    let spans = spans
        .into_iter()
        .map(|(color, text)| {
            let text = terminal::trim_cells(&text, width.saturating_sub(used));
            used += terminal::cell_width(&text);
            (crate::dialog::style(color, BACKGROUND, false), text)
        })
        .collect();
    crate::chrome::line(spans, width, BACKGROUND)
}

fn ring(
    app: &App,
    messages: &[Value],
    window: &Window,
    percent: Option<f64>,
) -> Vec<Vec<(crate::style::Color, String)>> {
    let filled = percent.map_or(0.0, |value| value / 100.0);
    let shares = categories(messages, window).map(|category| category.total.unwrap_or(0));
    let sum = shares.iter().sum::<u64>();
    let color_at = |fraction: f64| {
        if fraction > filled {
            return BORDER;
        }
        let mut reached = 0.0;
        for (index, share) in shares.iter().enumerate() {
            reached += if sum == 0 {
                0.0
            } else {
                *share as f64 / sum as f64 * filled
            };
            if fraction <= reached {
                return crate::ink::hue(app, index);
            }
        }
        crate::ink::hue(app, 0)
    };
    let label = percent.map_or("—".to_owned(), |value| {
        format!("{}{value:.0}%", window.estimated)
    });
    let start = (RING_COLS - terminal::cell_width(&label)) / 2;
    (0..RING_ROWS)
        .map(|row| {
            let mut cells = Vec::with_capacity(RING_COLS);
            for col in 0..RING_COLS {
                let mut mask = 0_u8;
                let mut color = BORDER;
                for (dot, bit) in [[0x01_u8, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]]
                    .iter()
                    .enumerate()
                {
                    for (side, bit) in bit.iter().enumerate() {
                        let x = (col * 2 + side) as f64 - 16.5;
                        let y = (row * 4 + dot) as f64 - 13.5;
                        let radius = x.hypot(y);
                        let turn = x.atan2(-y) / std::f64::consts::TAU;
                        let fraction = turn.rem_euclid(1.0);
                        let tick = (8.0..9.2).contains(&radius)
                            && (fraction * 24.0 - (fraction * 24.0).round()).abs() < 0.12;
                        if (10.5..=14.0).contains(&radius) {
                            mask |= bit;
                            color = color_at(fraction);
                        } else if tick {
                            mask |= bit;
                            color = LABEL;
                        }
                    }
                }
                let cell = if mask == 0 {
                    ' '
                } else {
                    crate::wires::braille(mask)
                };
                cells.push((color, cell.to_string()));
            }
            if row == RING_ROWS / 2 {
                for (offset, ch) in label.chars().enumerate() {
                    cells[start + offset] = (TEXT, ch.to_string());
                }
            }
            cells
        })
        .collect()
}

fn history(app: &App, shown: &Shown, points: &[Point], back: usize, width: usize) -> Vec<Line> {
    if points.is_empty() {
        return vec![
            styled(vec![(LABEL, "Turn history".into())], width),
            styled(vec![(SUBDUED, "No measured turn yet".into())], width),
            styled(Vec::new(), width),
        ];
    }
    let selected = points.len() - 1 - back.min(points.len() - 1);
    let room = (width.saturating_sub(2) / 3).max(1);
    let first = selected
        .saturating_sub(room - 1)
        .min(points.len().saturating_sub(room));
    let messages = &shown.messages;
    let values = points
        .iter()
        .map(|point| used(&messages[point.message]).0)
        .collect::<Vec<_>>();
    let peak = values.iter().copied().flatten().max().unwrap_or(1).max(1);
    let (mut bars, mut marks) = (Vec::new(), Vec::new());
    for (index, point) in points.iter().enumerate().skip(first).take(room) {
        let gap = if point.compacted.is_some() {
            "┊"
        } else {
            " "
        };
        bars.push((WARNING, gap.to_owned()));
        marks.push((WARNING, gap.to_owned()));
        let Some(value) = values[index] else {
            bars.push((LABEL, "··".to_owned()));
            marks.push((TEXT, if index == selected { "▲ " } else { "  " }.to_owned()));
            continue;
        };
        let level = (value * 7).div_ceil(peak).min(7) as usize;
        let tone = crate::ink::mix(
            crate::ink::hue(app, 0),
            crate::ink::hue(app, 3),
            level as f64 / 7.0,
        );
        bars.push((tone, BARS[level].to_string().repeat(2)));
        marks.push((TEXT, if index == selected { "▲ " } else { "  " }.to_owned()));
    }
    let point = &points[selected];
    let note = match point.compacted {
        Some((before, after)) => format!(
            "┊ compaction before this turn: {} → {} tokens",
            recorded(before),
            recorded(after)
        ),
        None => format!(
            "tokens in this turn's window: {}",
            recorded(values[selected])
        ),
    };
    let older = if shown.older {
        " · older turns not loaded"
    } else {
        ""
    };
    vec![
        styled(
            vec![(
                LABEL,
                format!(
                    "Turn history · turn {} of {}{older}",
                    selected + 1,
                    points.len()
                ),
            )],
            width,
        ),
        styled(bars, width),
        styled(marks, width),
        styled(vec![(SUBDUED, note)], width),
    ]
}

pub(crate) fn lines(
    app: &App,
    page: &Page,
    details: Vec<String>,
    width: usize,
    height: usize,
) -> Vec<Line> {
    let shown = shown(app, page);
    let points = points(&shown.messages);
    let back = page.back.min(points.len().saturating_sub(1));
    let window = window(&shown, &points, back);
    let percent = window
        .used
        .zip(window.limit.filter(|limit| *limit > 0))
        .map(|(used, limit)| used as f64 * 100.0 / limit as f64);
    let split_total = window.split.map(|split| split.iter().sum::<u64>());
    let mark = window.estimated;
    let remaining = window
        .used
        .zip(window.limit)
        .map(|(used, limit)| limit.saturating_sub(used));
    let cache = window
        .cache_read
        .zip(window.used.filter(|used| *used > 0))
        .map_or("—".to_owned(), |(read, used)| {
            format!("{:.0}%", read as f64 * 100.0 / used as f64)
        });
    let count = |value: Option<u64>| {
        if back > 0 {
            recorded(value)
        } else {
            count(value)
        }
    };
    let facts = [
        format!("Used       {mark}{}", count(window.used)),
        format!("Limit      {}", count(window.limit)),
        format!("Remaining  {mark}{}", count(remaining)),
        format!(
            "Window     {}",
            if back == 0 {
                "latest step".to_owned()
            } else {
                format!("{back} steps back")
            }
        ),
        format!(
            "Cache      read {} · write {}",
            count(window.cache_read),
            count(window.cache_write)
        ),
        format!("Cache hit  {cache} of used"),
        format!(
            "Step cost  {}",
            window.cost.map_or_else(
                || if back > 0 { "not reported" } else { "—" }.to_owned(),
                |cost| format!("~{}", crate::rail::money(cost))
            )
        ),
    ];
    let mut body = ring(app, &shown.messages, &window, percent)
        .into_iter()
        .zip(facts)
        .map(|(mut spans, fact)| {
            spans.push((TEXT, format!("  {fact}")));
            styled(spans, width)
        })
        .collect::<Vec<_>>();
    body.extend(history(app, &shown, &points, back, width));
    body.push(styled(
        vec![(
            LABEL,
            format!(
                "Request split · estimated ~{}{}",
                count(split_total),
                if split_total.is_none() {
                    " · no measured step"
                } else {
                    ""
                }
            ),
        )],
        width,
    ));
    let bar = width.saturating_sub(40).min(24);
    let mut selected_line = 0;
    for (index, category) in categories(&shown.messages, &window).into_iter().enumerate() {
        let open = page.open.contains(&index);
        let share = category
            .total
            .zip(split_total.filter(|total| *total > 0))
            .map(|(value, total)| value as f64 / total as f64);
        if page.row == index {
            selected_line = body.len();
        }
        let filled = share.map_or(0, |share| (share * bar as f64).round() as usize);
        body.push(styled(
            vec![
                (
                    TEXT,
                    format!(
                        "{}{} {:<13}",
                        if page.row == index { "▌" } else { " " },
                        if open { "▾" } else { "▸" },
                        CATEGORIES[index]
                    ),
                ),
                (crate::ink::hue(app, index), "█".repeat(filled)),
                (BORDER, "░".repeat(bar - filled)),
                (
                    TEXT,
                    format!(
                        " {:>9}  {}",
                        count(category.total),
                        share.map_or("—".to_owned(), |share| format!("{:.1}%", share * 100.0))
                    ),
                ),
            ],
            width,
        ));
        if open {
            if category.children.is_empty() {
                body.push(styled(vec![(LABEL, "     Not measured".into())], width));
            }
            for (label, value, apportioned) in category.children {
                let value = match value {
                    Some(value) if apportioned => format!("~{}", count(Some(value))),
                    Some(value) => count(Some(value)),
                    None => "not measured separately".into(),
                };
                body.push(styled(
                    vec![(SUBDUED, format!("     {label:<28} {value}"))],
                    width,
                ));
            }
        }
    }
    body.push(styled(
        vec![(
            LABEL,
            "~ estimate · tool splits follow loaded tool output sizes".into(),
        )],
        width,
    ));
    body.push(styled(Vec::new(), width));
    let details = match shown.child {
        Some(source) => {
            let diagnostics = shown.diagnostics.unwrap_or(&Value::Null);
            let text = |value: &Value| value.as_str().map_or("—".to_owned(), terminal::safe);
            vec![
                format!("Subagent                {}", source.name),
                format!(
                    "Model                   {}",
                    text(&diagnostics["model"]["id"])
                ),
                format!(
                    "Context limit           {}",
                    count(diagnostics["context"]["limit"].as_u64())
                ),
                format!(
                    "Estimated total cost    {}",
                    diagnostics["estimatedCost"]
                        .as_f64()
                        .map_or("—".to_owned(), crate::rail::money)
                ),
            ]
        }
        None => details,
    };
    body.extend(
        details
            .into_iter()
            .map(|row| styled(vec![(TEXT, row)], width)),
    );
    let title = shown.child.map_or_else(
        || "Context breakdown".to_owned(),
        |source| format!("Context breakdown · {}", source.name),
    );
    let room = height.saturating_sub(3);
    let start = if page.scroll == 0 {
        (selected_line + 1).saturating_sub(room)
    } else {
        page.scroll.min(body.len().saturating_sub(room))
    };
    let mut lines = vec![
        Line::new(terminal::trim_cells(&title, width), Ink::Chrome),
        Line::new(
            terminal::trim_cells(shown.notice.as_deref().unwrap_or_default(), width),
            Ink::Subdued,
        ),
    ];
    lines.extend(body.into_iter().skip(start).take(room));
    if height >= 3 {
        lines.resize_with(height - 1, || Line::new("", Ink::Normal));
        lines.push(Line::new(
            "↑↓ select · Enter expand · ←→ turn · s source · Esc back",
            Ink::Subdued,
        ));
    }
    lines
}

#[cfg(test)]
mod history_tests {
    use serde_json::json;

    #[test]
    fn the_latest_compaction_is_reported_with_its_turn_and_both_sizes() {
        let turn = |used: u64| json!({"type":"assistant","diagnostics":{"contextUsed":used}});
        let messages = vec![
            turn(100),
            turn(200),
            json!({"type":"compaction","status":"completed","metrics":{"inputTokens":200}}),
            turn(50),
        ];
        let (bars, compacted) = super::turn_bars(&messages, 32).unwrap();
        assert_eq!(bars.chars().count(), 3);
        let (number, before, after) = compacted.unwrap();
        assert_eq!(number, 3);
        assert_ne!(before, "not reported");
        assert_eq!(after, "not reported");
        assert!(super::turn_bars(&[], 32).is_none());
    }
}
