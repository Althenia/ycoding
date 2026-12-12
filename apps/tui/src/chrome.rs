use crate::style::{Color, ContentStyle};
use crate::{
    dialog::style,
    terminal::{self, Ink, Line},
    wire::field,
};
use serde_json::Value;

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

pub(crate) const CHROME: Color = rgb(15, 17, 21);
pub(crate) const BACKGROUND: Color = rgb(21, 24, 29);
pub(crate) const TEXT: Color = rgb(242, 244, 247);
pub(crate) const BACKGROUND_TEXT: Color = TEXT;
pub(crate) const SUBDUED: Color = rgb(152, 162, 179);
pub(crate) const LABEL: Color = rgb(111, 120, 133);
pub(crate) const BAND: Color = rgb(37, 42, 51);
pub(crate) const BORDER: Color = rgb(59, 66, 77);
const SEPARATOR: Color = rgb(75, 83, 95);
pub(crate) const SUCCESS: Color = rgb(103, 215, 164);
pub(crate) const WARNING: Color = rgb(240, 190, 98);
pub(crate) const ERROR: Color = rgb(239, 125, 132);
pub(crate) const INFO: Color = rgb(121, 184, 255);
pub(crate) const FAST: Color = rgb(128, 188, 255);
pub(crate) const ULTRAFAST: Color = rgb(184, 153, 245);
pub(crate) const DESTRUCTIVE_TEXT: Color = rgb(10, 10, 10);
const AGENT_COLORS: [Color; 5] = [
    rgb(92, 156, 245),
    rgb(157, 124, 216),
    rgb(127, 216, 143),
    rgb(245, 167, 66),
    rgb(224, 108, 117),
];

pub(crate) struct Identity<'a> {
    pub version: &'a str,
    pub path: Option<&'a str>,
    pub home: Option<&'a str>,
    pub branch: Option<&'a str>,
    pub agent: Option<(String, Color)>,
    pub profile: Option<&'a str>,
    pub model: Option<String>,
    pub model_speed_ink: Option<Color>,
    pub variant: Option<&'a str>,
    pub pending: Vec<String>,
    pub leader: bool,
}

pub(crate) struct Status {
    pub label: String,
    pub color: Color,
    pub spinner: Option<&'static str>,
}

pub(crate) fn agent_color(agents: &[Value], id: &str) -> Color {
    let visible = agents
        .iter()
        .filter(|agent| agent["hidden"] != true && agent["mode"] != "subagent")
        .collect::<Vec<_>>();
    let Some(index) = visible
        .iter()
        .position(|agent| field(agent, "id") == Some(id))
    else {
        return AGENT_COLORS[0];
    };
    match field(visible[index], "color") {
        Some(hex) if hex.starts_with('#') && hex.len() == 7 => {
            let part = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or(0);
            rgb(part(1), part(3), part(5))
        }
        Some("primary") => INFO,
        Some("secondary") => AGENT_COLORS[0],
        Some("accent") => SUCCESS,
        Some("success") => SUCCESS,
        Some("warning") => WARNING,
        Some("error") => ERROR,
        Some("info") => INFO,
        _ => AGENT_COLORS[index % AGENT_COLORS.len()],
    }
}

pub(crate) fn titlecase(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut previous_word = false;
    for ch in value.chars() {
        let word = ch.is_ascii_alphanumeric() || ch == '_';
        result.push(if word && !previous_word {
            ch.to_ascii_uppercase()
        } else {
            ch
        });
        previous_word = word;
    }
    result
}

pub(crate) fn model_label(model: &Value, catalog: &[Value], providers: &[Value]) -> Option<String> {
    let provider = field(model, "providerID")?;
    let id = field(model, "id")?;
    let name = catalog_model(catalog, provider, id)
        .and_then(|item| crate::model::display_name(item, catalog))
        .map(str::to_owned)
        .unwrap_or_else(|| titlecase(&id.replace('-', " ")));
    let entry = providers
        .iter()
        .find(|item| field(item, "id") == Some(provider))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"id": provider}));
    let provider_name = crate::connect::name(&entry);
    let provider_name = if provider_name.is_empty() {
        provider
    } else {
        &provider_name
    };
    Some(format!("{provider_name}/{name}"))
}

fn catalog_model<'a>(catalog: &'a [Value], provider: &str, id: &str) -> Option<&'a Value> {
    catalog
        .iter()
        .find(|item| field(item, "providerID") == Some(provider) && field(item, "id") == Some(id))
}

pub(crate) fn model_speed_ink(model: &Value, catalog: &[Value]) -> Option<Color> {
    let entry = catalog_model(catalog, field(model, "providerID")?, field(model, "id")?)?;
    match crate::model::speed_tier(entry)? {
        "fast" => Some(FAST),
        "ultrafast" => Some(ULTRAFAST),
        _ => None,
    }
}

#[cfg(test)]
#[test]
fn antigravity_model_label_uses_display_name() {
    let model = serde_json::json!({"providerID":"antigravity","id":"gemini-neon","variant":"low"});
    assert_eq!(
        model_label(&model, &[], &[]).as_deref(),
        Some("Antigravity/Gemini Neon")
    );
}

fn truncate_path(value: &str, home: Option<&str>, width: usize) -> String {
    let display = match home {
        Some(home) if value.starts_with(&format!("{home}/")) => {
            format!("~/{}", &value[home.len() + 1..])
        }
        _ => value.to_owned(),
    };
    if width >= 160 {
        return display;
    }
    let parts = display
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if width >= 140 {
        return parts[parts.len().saturating_sub(2)..].join("/");
    }
    parts
        .last()
        .map(|part| (*part).to_owned())
        .unwrap_or_default()
}

fn take_start(value: &str, width: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;
    let mut used = 0;
    let mut kept = String::new();
    for part in value.graphemes(true) {
        let cells = terminal::cell_width(part);
        if used + cells > width {
            break;
        }
        used += cells;
        kept.push_str(part);
    }
    kept
}

fn take_end(value: &str, width: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation as _;
    let mut used = 0;
    let mut kept = Vec::new();
    for part in value.graphemes(true).rev() {
        let cells = terminal::cell_width(part);
        if used + cells > width {
            break;
        }
        used += cells;
        kept.push(part);
    }
    kept.into_iter().rev().collect()
}

fn truncate_basename(value: &str, width: usize) -> String {
    if terminal::cell_width(value) <= width {
        return value.to_owned();
    }
    if width <= 1 {
        return take_start("…", width);
    }
    let dot = value.rfind('.').filter(|dot| *dot > 0);
    let extension = dot.map_or("", |dot| &value[dot..]);
    let extension_width = terminal::cell_width(extension);
    if extension_width >= width {
        return format!("…{}", take_end(extension, width - 1));
    }
    let stem = dot.map_or(value, |dot| &value[..dot]);
    format!(
        "{}…{extension}",
        take_start(stem, width - extension_width - 1)
    )
}

pub(crate) fn truncate_file_path(value: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if terminal::cell_width(value) <= width {
        return value.to_owned();
    }
    let root = if value.starts_with('/') { "/" } else { "" };
    let segments = value[root.len()..]
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    let basename = segments.last().copied().unwrap_or(value);
    if segments.len() < 2 {
        let root_width = terminal::cell_width(root);
        if root_width >= width {
            return take_start(root, width);
        }
        return format!("{root}{}", truncate_basename(basename, width - root_width));
    }
    let prefix = format!("{root}…/");
    let prefix_width = terminal::cell_width(&prefix);
    if width <= prefix_width {
        return take_start(&prefix, width);
    }
    let compact = truncate_basename(basename, width - prefix_width);
    if compact != basename {
        return prefix + &compact;
    }
    let mut selected = vec![basename];
    let mut used = terminal::cell_width(&prefix) + terminal::cell_width(basename);
    for segment in segments[..segments.len() - 1].iter().rev() {
        let next = terminal::cell_width(segment) + 1;
        if used + next > width {
            break;
        }
        selected.insert(0, segment);
        used += next;
    }
    prefix + &selected.join("/")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Segment {
    Path,
    Branch,
    Agent,
    Profile,
    Model,
    SpeedIcon,
    Variant,
}

fn separator(before: Segment, after: Segment) -> &'static str {
    if before == Segment::SpeedIcon || after == Segment::SpeedIcon {
        " "
    } else {
        " · "
    }
}

pub(crate) fn header(identity: &Identity, status: &Status, width: usize) -> Vec<Line> {
    let inset = 1;
    let gap = 2;
    let brand = format!("v{}", identity.version);
    let brand_width = terminal::cell_width(&brand) + 3;
    let label_width = terminal::cell_width(&status.label);
    let spinner_width = status
        .spinner
        .map_or(0, |frame| terminal::cell_width(frame) + 1);
    let available =
        width.saturating_sub(inset + 3 + gap * 2 + brand_width + label_width + spinner_width);
    let mut segments: Vec<(Segment, String, Color)> = Vec::new();
    if width >= 120
        && let Some(path) = identity.path
    {
        segments.push((
            Segment::Path,
            truncate_path(path, identity.home, width),
            SUBDUED,
        ));
    }
    if width >= 100
        && let Some(branch) = identity.branch
    {
        segments.push((Segment::Branch, branch.to_owned(), INFO));
    }
    if let Some((agent, color)) = &identity.agent {
        segments.push((Segment::Agent, agent.clone(), *color));
    }
    if width >= 100
        && let Some(profile) = identity.profile
    {
        segments.push((Segment::Profile, profile.to_owned(), SUBDUED));
    }
    if let Some(model) = &identity.model {
        segments.push((Segment::Model, model.clone(), SUBDUED));
        if let Some(ink) = identity.model_speed_ink {
            segments.push((Segment::SpeedIcon, "⚡︎".into(), ink));
        }
    }
    if let Some(variant) = identity.variant {
        segments.push((Segment::Variant, variant.to_owned(), SUCCESS));
    }
    let joined = |items: &[(Segment, String, Color)]| {
        items
            .iter()
            .map(|(_, label, _)| terminal::cell_width(label))
            .sum::<usize>()
            + items
                .windows(2)
                .map(|pair| terminal::cell_width(separator(pair[0].0, pair[1].0)))
                .sum::<usize>()
    };
    let others = segments
        .iter()
        .filter(|(key, ..)| *key != Segment::Path)
        .cloned()
        .collect::<Vec<_>>();
    let path_width = (width / 3).min(
        available
            .saturating_sub(joined(&others))
            .saturating_sub(if segments.len() > 1 { 3 } else { 0 }),
    );
    segments = segments
        .into_iter()
        .filter_map(|(key, label, color)| {
            if key != Segment::Path {
                return Some((key, label, color));
            }
            (path_width >= 4).then(|| (key, truncate_file_path(&label, path_width), color))
        })
        .collect();
    for drop in [
        Segment::Path,
        Segment::Branch,
        Segment::Profile,
        Segment::Variant,
        Segment::Agent,
        Segment::SpeedIcon,
    ] {
        if joined(&segments) > available {
            segments.retain(|(key, ..)| *key != drop);
        }
    }
    let chrome = |fg| style(fg, CHROME, false);
    let mut spans: Vec<(ContentStyle, String)> = vec![
        (chrome(TEXT), " ".repeat(inset)),
        (chrome(SUCCESS), "▌▐".into()),
        (chrome(TEXT), " ".into()),
        (chrome(SUBDUED), brand),
        (chrome(TEXT), " ".repeat(gap)),
    ];
    let middle_room = available;
    let mut middle = 0;
    let has_speed_icon = segments.iter().any(|(key, ..)| *key == Segment::SpeedIcon);
    for (index, (key, label, color)) in segments.iter().enumerate() {
        if index > 0 {
            let separator = separator(segments[index - 1].0, *key);
            spans.push((chrome(SEPARATOR), separator.into()));
            middle += terminal::cell_width(separator);
        }
        let bg = if identity.leader && *key != Segment::SpeedIcon {
            BAND
        } else {
            CHROME
        };
        spans.push((style(*color, bg, false), label.clone()));
        middle += terminal::cell_width(label);
        if !identity.leader {
            continue;
        }
        let hint = match key {
            Segment::Agent => Some("⌃x a change"),
            Segment::SpeedIcon => Some("⌃x m change"),
            Segment::Model if !has_speed_icon => Some("⌃x m change"),
            Segment::Variant => Some("⌃t cycle"),
            _ => None,
        };
        if let Some(hint) = hint {
            spans.push((chrome(LABEL), format!(" {hint}")));
            middle += 1 + terminal::cell_width(hint);
        }
    }
    for value in &identity.pending {
        spans.push((chrome(SUBDUED), format!(" · {value}")));
        middle += 3 + terminal::cell_width(value);
    }
    let fill = middle_room.saturating_sub(middle);
    spans.push((chrome(TEXT), " ".repeat(fill + gap)));
    if let Some(frame) = status.spinner {
        spans.push((chrome(status.color), frame.into()));
        spans.push((chrome(TEXT), " ".into()));
    }
    spans.push((chrome(status.color), status.label.clone()));
    spans.push((chrome(TEXT), "   ".into()));
    vec![
        blank(width, CHROME),
        line(spans, width, CHROME),
        blank(width, CHROME),
    ]
}

fn blank(width: usize, bg: Color) -> Line {
    line(vec![(style(TEXT, bg, false), String::new())], width, bg)
}

pub(crate) fn line(mut spans: Vec<(ContentStyle, String)>, width: usize, bg: Color) -> Line {
    let used = spans
        .iter()
        .map(|(_, text)| terminal::cell_width(text))
        .sum::<usize>();
    if used < width {
        spans.push((style(TEXT, bg, false), " ".repeat(width - used)));
    }
    let mut result = Line::new(
        spans
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<String>(),
        if bg == CHROME {
            Ink::Chrome
        } else {
            Ink::Normal
        },
    );
    result.spans = spans;
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Manual,
    ApproveForMe,
    Auto,
    Deferred,
    FullAccess,
}

fn tone_colors(tone: Tone) -> (Color, Color) {
    match tone {
        Tone::Manual => (CHROME, SUCCESS),
        Tone::ApproveForMe => (CHROME, INFO),
        Tone::Auto => (DESTRUCTIVE_TEXT, ERROR),
        Tone::Deferred => (CHROME, INFO),
        Tone::FullAccess => (CHROME, WARNING),
    }
}

pub(crate) fn execution_mode(autonomy: &Value) -> &'static str {
    match field(&autonomy["effective"], "execution").or_else(|| field(autonomy, "execution")) {
        Some("full_access") => "full_access",
        _ => "sandboxed",
    }
}

pub(crate) fn execution_label(autonomy: &Value) -> &'static str {
    if execution_mode(autonomy) == "full_access" {
        "Full Access"
    } else {
        "Sandboxed"
    }
}

pub(crate) fn approval_chip(autonomy: &Value) -> (&'static str, Option<Tone>) {
    let effective = &autonomy["effective"];
    let modes = ["permissions", "guardrails", "answers"].map(|cat| field(effective, cat));
    if modes.iter().any(Option::is_none) {
        return ("Unknown", None);
    }
    for (mode, title, tone) in [
        ("manual", "Always Ask", Tone::Manual),
        ("approve_for_me", "Approve for me", Tone::ApproveForMe),
        ("auto", "Auto", Tone::Auto),
    ] {
        if modes.iter().all(|value| *value == Some(mode)) {
            return (title, Some(tone));
        }
    }
    let tone = if modes.contains(&Some("auto")) {
        Tone::Auto
    } else {
        Tone::ApproveForMe
    };
    ("Mixed", Some(tone))
}

pub(crate) fn autonomy_accent(autonomy: &Value) -> Option<Color> {
    let effective = &autonomy["effective"];
    let modes = ["permissions", "guardrails", "answers"].map(|cat| field(effective, cat));
    if modes.iter().any(Option::is_none) {
        return None;
    }
    if modes.contains(&Some("auto")) {
        Some(ERROR)
    } else if modes.contains(&Some("approve_for_me")) {
        Some(INFO)
    } else {
        None
    }
}

pub(crate) fn automated(autonomy: &Value) -> Option<bool> {
    let effective = &autonomy["effective"];
    let modes = ["permissions", "guardrails", "answers"].map(|cat| field(effective, cat));
    if modes.iter().any(Option::is_none) {
        return None;
    }
    Some(modes.iter().any(|mode| *mode != Some("manual")))
}

fn autonomy_items(autonomy: &Value, level: usize, padded: bool) -> Vec<(String, Option<Tone>)> {
    let (label, tone) = approval_chip(autonomy);
    let deferred = autonomy["effective"]["deferred"].as_bool();
    let label = if level == 0 {
        format!("Approval: {label}")
    } else {
        label.to_owned()
    };
    let defer = match deferred {
        None if level >= 2 => "d?",
        None => "defer unknown",
        Some(true) if level >= 2 => "d*",
        Some(true) => "deferred",
        Some(false) if level >= 2 => "d",
        Some(false) => "defer off",
    };
    let full = execution_mode(autonomy) == "full_access";
    let execution = execution_label(autonomy);
    vec![
        (
            if padded && tone.is_some() {
                format!(" {label} ")
            } else {
                label
            },
            tone,
        ),
        (
            if padded && deferred == Some(true) {
                format!(" {defer} ")
            } else {
                defer.to_owned()
            },
            (deferred == Some(true)).then_some(Tone::Deferred),
        ),
        (
            if padded && full {
                format!(" {execution} ")
            } else {
                execution.to_owned()
            },
            full.then_some(Tone::FullAccess),
        ),
    ]
}

fn autonomy_gap(level: usize) -> usize {
    if level == 3 { 1 } else { 2 }
}

fn autonomy_width(autonomy: &Value, level: usize, padded: bool) -> usize {
    let items = autonomy_items(autonomy, level, padded);
    items
        .iter()
        .map(|(text, _)| terminal::cell_width(text))
        .sum::<usize>()
        + autonomy_gap(level) * items.len().saturating_sub(1)
}

#[derive(Clone, Copy)]
struct FooterState {
    gap: usize,
    level: usize,
    meta: u8,
    hints: u8,
    branch: bool,
    padded: bool,
}

pub(crate) struct FooterInput<'a> {
    pub branch: Option<&'a str>,
    pub subagents: usize,
    pub shells: usize,
    pub autonomy: &'a Value,
    pub hints: &'a [(&'a str, &'a str)],
}

pub(crate) fn footer(input: &FooterInput, width: usize) -> Vec<Line> {
    let available = width.saturating_sub(6);
    let mut state = FooterState {
        gap: 2,
        level: 0,
        meta: 0,
        hints: 0,
        branch: true,
        padded: true,
    };
    let steps: [fn(&mut FooterState); 10] = [
        |s| s.level = 1,
        |s| s.meta = 1,
        |s| s.level = 2,
        |s| s.branch = false,
        |s| s.level = 3,
        |s| s.gap = 1,
        |s| s.padded = false,
        |s| s.hints = 1,
        |s| s.hints = 2,
        |s| s.meta = 2,
    ];
    let measure = |state: &FooterState| {
        let meta = match state.meta {
            0 => vec![
                format!("subagents {}", input.subagents),
                format!("shells {}", input.shells),
            ],
            1 => vec![
                format!("sa{}", input.subagents),
                format!("sh{}", input.shells),
            ],
            _ => vec![format!("sh{}", input.shells)],
        };
        let hints = input
            .hints
            .iter()
            .filter(|(_, label)| state.hints != 2 || *label == "commands")
            .map(|(key, label)| {
                (
                    key.to_string(),
                    if state.hints == 0 {
                        label.to_string()
                    } else {
                        String::new()
                    },
                )
            })
            .collect::<Vec<_>>();
        let branch = match (state.branch, input.branch) {
            (true, Some(branch)) => terminal::cell_width(branch).min(8),
            _ => 0,
        };
        let autonomy = autonomy_width(input.autonomy, state.level, state.padded);
        let left = std::iter::once(branch)
            .chain(meta.iter().map(|item| terminal::cell_width(item)))
            .chain(std::iter::once(autonomy))
            .filter(|width| *width > 0)
            .collect::<Vec<_>>();
        let right = hints
            .iter()
            .map(|(key, label)| {
                terminal::cell_width(key)
                    + if label.is_empty() {
                        0
                    } else {
                        1 + terminal::cell_width(label)
                    }
            })
            .collect::<Vec<_>>();
        let fixed = left.iter().sum::<usize>()
            + state.gap * left.len().saturating_sub(1)
            + if right.is_empty() {
                0
            } else {
                state.gap * right.len() + right.iter().sum::<usize>()
            };
        (meta, hints, branch, fixed)
    };
    let mut chosen = (state, measure(&state));
    if chosen.1.3 > available {
        for step in steps {
            step(&mut state);
            chosen = (state, measure(&state));
            if chosen.1.3 <= available {
                break;
            }
        }
    }
    let (state, (meta, hints, branch_width, fixed)) = chosen;
    let spare = available.saturating_sub(fixed);
    let muted = |fg| style(fg, CHROME, false);
    let mut left: Vec<Vec<(ContentStyle, String)>> = Vec::new();
    if branch_width > 0
        && let Some(branch) = input.branch
    {
        left.push(vec![(
            muted(SUBDUED),
            truncate_width(branch, branch_width + spare),
        )]);
    }
    for item in meta {
        left.push(vec![(muted(SUBDUED), item)]);
    }
    let room = autonomy_width(input.autonomy, state.level, state.padded);
    let padded = autonomy_width(input.autonomy, 3, true) <= room;
    let level = [0, 1, 2]
        .into_iter()
        .find(|level| autonomy_width(input.autonomy, *level, padded) <= room)
        .unwrap_or(3);
    let mut chip = Vec::new();
    for (index, (text, tone)) in autonomy_items(input.autonomy, level, padded)
        .into_iter()
        .enumerate()
    {
        if index > 0 {
            chip.push((muted(TEXT), " ".repeat(autonomy_gap(level))));
        }
        chip.push(match tone {
            Some(tone) => {
                let (fg, bg) = tone_colors(tone);
                (style(fg, bg, false), text)
            }
            None => (muted(SUBDUED), text),
        });
    }
    left.push(chip);
    let mut spans = vec![(muted(TEXT), "   ".to_owned())];
    let mut used = 0;
    for (index, group) in left.into_iter().enumerate() {
        if index > 0 {
            spans.push((muted(TEXT), " ".repeat(state.gap)));
            used += state.gap;
        }
        for (style, text) in group {
            used += terminal::cell_width(&text);
            spans.push((style, text));
        }
    }
    let right_width = hints
        .iter()
        .map(|(key, label)| {
            state.gap
                + terminal::cell_width(key)
                + if label.is_empty() {
                    0
                } else {
                    1 + terminal::cell_width(label)
                }
        })
        .sum::<usize>();
    spans.push((
        muted(TEXT),
        " ".repeat(available.saturating_sub(used + right_width)),
    ));
    for (key, label) in hints {
        spans.push((muted(TEXT), " ".repeat(state.gap)));
        spans.push((muted(TEXT), key));
        if !label.is_empty() {
            spans.push((muted(SUBDUED), format!(" {label}")));
        }
    }
    spans.push((muted(TEXT), "   ".into()));
    vec![
        blank(width, CHROME),
        line(spans, width, CHROME),
        blank(width, CHROME),
    ]
}

pub(crate) fn landing_footer(autonomy: &Value, hints: &[(&str, &str)], width: usize) -> Vec<Line> {
    let muted = |fg| style(fg, CHROME, false);
    let (label, tone) = approval_chip(&serde_json::json!({ "effective": autonomy }));
    let chip = match tone {
        Some(Tone::Auto) => (style(CHROME, WARNING, false), format!(" {label} ")),
        Some(Tone::ApproveForMe) => (style(CHROME, INFO, false), format!(" {label} ")),
        _ => (muted(SUBDUED), label.to_owned()),
    };
    let execution = if execution_mode(autonomy) == "full_access" {
        (style(CHROME, WARNING, false), " Full Access ".to_owned())
    } else {
        (muted(SUBDUED), "Sandboxed".to_owned())
    };
    let gap = || (muted(TEXT), "   ".to_owned());
    let left = vec![
        (muted(SUBDUED), "main".to_owned()),
        gap(),
        (muted(SUBDUED), "goal off".to_owned()),
        gap(),
        chip,
        gap(),
        execution,
        gap(),
        (muted(SUBDUED), "subagents 0".to_owned()),
    ];
    let mut right = Vec::new();
    for (key, label) in hints {
        if !right.is_empty() {
            right.push(gap());
        }
        right.push((muted(TEXT), format!("{key} ")));
        right.push((muted(SUBDUED), (*label).to_owned()));
    }
    let measure = |spans: &[(ContentStyle, String)]| {
        spans
            .iter()
            .map(|(_, text)| terminal::cell_width(text))
            .sum::<usize>()
    };
    let pad = |spans: &mut Vec<(ContentStyle, String)>, cells: usize| {
        spans.push((muted(TEXT), " ".repeat(cells)));
    };
    let mut start = Vec::new();
    pad(&mut start, 3);
    if width < 120 {
        start.extend(left);
        let mut end = Vec::new();
        pad(&mut end, width.saturating_sub(measure(&right) + 3));
        end.extend(right);
        return vec![
            line(start, width, CHROME),
            blank(width, CHROME),
            line(end, width, CHROME),
        ];
    }
    let used = measure(&left) + measure(&right);
    start.extend(left);
    pad(&mut start, width.saturating_sub(used + 6));
    start.extend(right);
    vec![
        blank(width, CHROME),
        line(start, width, CHROME),
        blank(width, CHROME),
    ]
}

fn truncate_width(value: &str, width: usize) -> String {
    if terminal::cell_width(value) <= width {
        return value.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    format!("{}…", take_start(value, width - 1))
}

pub(crate) fn rule_color(autonomy: &Value) -> Color {
    match (automated(autonomy), autonomy_accent(autonomy)) {
        (None, _) => SUBDUED,
        (Some(true), Some(accent)) => accent,
        (Some(true), None) => ERROR,
        (Some(false), _) => SUCCESS,
    }
}

pub(crate) fn rule(width: usize, color: Color) -> Line {
    line(
        vec![(style(color, BACKGROUND, false), "─".repeat(width))],
        width,
        BACKGROUND,
    )
}

pub(crate) fn body(text: &str, fg: Color, column: usize, width: usize) -> Line {
    line(
        vec![
            (style(TEXT, BACKGROUND, false), " ".repeat(column)),
            (style(fg, BACKGROUND, false), text.to_owned()),
        ],
        width,
        BACKGROUND,
    )
}

pub(crate) fn empty(width: usize) -> Line {
    blank(width, BACKGROUND)
}

pub(crate) const PLACEHOLDER: Color = SUBDUED;
pub(crate) const DRAFT: Color = TEXT;

#[cfg(test)]
mod tests {
    use crate::{
        session::App,
        testing::{compare, encode, fixture},
        view,
    };
    use serde_json::json;
    use ycoding_client::Location;

    fn app(autonomy: serde_json::Value) -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_palette_keyboard".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({
            "id": "ses_palette_keyboard",
            "title": "Palette keyboard",
            "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
        });
        app.models = vec![json!({"providerID": "test", "id": "test-model", "name": "Test Model"})];
        app.agents =
            vec![json!({"id": "build", "name": "Build", "mode": "primary", "hidden": false})];
        app.branch = Some("main".into());
        app.autonomy = autonomy;
        app
    }

    fn view_of(
        permissions: &str,
        guardrails: &str,
        answers: &str,
        deferred: bool,
    ) -> serde_json::Value {
        json!({
            "mode": "normal",
            "permissions": permissions,
            "guardrails": guardrails,
            "answers": answers,
            "effective": {
                "permissions": permissions,
                "guardrails": guardrails,
                "answers": answers,
                "inherited": {},
                "deferred": deferred,
                "guardrailsEnabled": true,
            },
        })
    }

    #[test]
    fn model_speed_icons_render_in_session_and_landing_headers() {
        let mut app = app(view_of("manual", "manual", "manual", false));
        app.models = vec![
            json!({"providerID":"openai","id":"solver","name":"Solver","enabled":true}),
            json!({"providerID":"openai","id":"solver-fast","name":"Solver Fast","enabled":true,"speed":{"base":"solver","tier":"fast"}}),
            json!({"providerID":"openai","id":"solver-ultrafast","name":"Solver Ultrafast","enabled":true,"speed":{"base":"solver","tier":"ultrafast"}}),
            json!({"providerID":"openai","id":"other-fast","name":"Other","enabled":true}),
            json!({"providerID":"anthropic","id":"a-model","name":"A Model","enabled":true}),
            json!({"providerID":"anthropic","id":"accelerated","name":"A Model Fast","enabled":true,"speed":{"base":"a-model","tier":"fast"}}),
        ];
        app.transcript.info["model"] =
            json!({"providerID":"openai","id":"solver-fast","profile":"work","variant":"high"});

        for size in [(80, 24), (110, 50)] {
            let frame = view::session_frame(&app, size, "local", None, &[], 0);
            let grid = crate::testing::grid(&frame);
            let row = grid.row(1);
            let text: String = row.iter().map(crate::testing::GridCell::symbol).collect();
            assert!(text.contains("OpenAI/Solver ⚡︎ high"), "{text}");
            let bolt = row.iter().find(|cell| cell.symbol() == "⚡︎").unwrap();
            assert_eq!(bolt.bg, crate::testing::rgb(super::CHROME));
            assert_eq!(
                bolt.fg,
                iocraft::Color::Rgb {
                    r: 128,
                    g: 188,
                    b: 255
                }
            );
        }

        for (provider, id, label, dark, light) in [
            (
                "openai",
                "solver-ultrafast",
                "OpenAI/Solver",
                (184, 153, 245),
                (109, 57, 180),
            ),
            (
                "anthropic",
                "accelerated",
                "Anthropic/A Model",
                (128, 188, 255),
                (31, 97, 166),
            ),
        ] {
            app.preferred_models.insert(
                app.id.clone(),
                json!({"providerID":provider,"id":id,"variant":"high"}),
            );
            let mut frame = view::session_frame(&app, (110, 50), "local", None, &[], 0);
            assert!(frame.lines[1].text.contains(&format!("{label} ⚡︎ high")));
            for (index, (r, g, b)) in [dark, light].into_iter().enumerate() {
                if index != 0 {
                    crate::theme::apply_light(&mut frame, crate::theme::DEFAULT);
                }
                let grid = crate::testing::grid(&frame);
                let bolt = grid
                    .row(1)
                    .iter()
                    .find(|cell| cell.symbol() == "⚡︎")
                    .unwrap();
                assert_eq!(bolt.fg, iocraft::Color::Rgb { r, g, b });
            }
        }

        for id in ["solver", "other-fast", "unknown-fast"] {
            app.preferred_models.insert(
                app.id.clone(),
                json!({"providerID":"openai","id":id,"variant":"high"}),
            );
            let frame = view::session_frame(&app, (110, 50), "local", None, &[], 0);
            let text = &frame.lines[1].text;
            assert!(!text.contains('⚡'), "{id}: {text}");
            assert!(text.contains(" · high"), "{id}: {text}");
        }

        app.preferred_models.clear();
        app.id = None;
        app.preferred_models.insert(
            None,
            json!({"providerID":"openai","id":"solver-fast","profile":"work"}),
        );
        let frame = view::landing_frame(&app, (80, 24), &[]);
        assert!(frame.lines[1].text.contains("OpenAI/Solver ⚡︎"));
    }

    #[test]
    fn session_chrome_cells_match_the_bun_oracle() {
        let hints = [("⌃x ⇧u", "usage"), ("⌃p", "commands")];
        let manual = view_of("manual", "manual", "manual", false);
        let cases = [
            ("session-empty-110x50", (110, 50), manual.clone()),
            ("session-empty-100x30", (100, 30), manual.clone()),
            ("session-empty-80x24", (80, 24), manual.clone()),
            (
                "session-auto-110x50",
                (110, 50),
                view_of("auto", "auto", "auto", false),
            ),
            (
                "session-mixed-110x50",
                (110, 50),
                view_of("auto", "manual", "manual", false),
            ),
            (
                "session-deferred-110x50",
                (110, 50),
                view_of("manual", "manual", "manual", true),
            ),
            (
                "session-deferred-80x24",
                (80, 24),
                view_of("manual", "manual", "manual", true),
            ),
        ];
        let mut failures = Vec::new();
        for (name, size, autonomy) in cases {
            let app = app(autonomy);
            let frame = view::session_frame(&app, size, "local", None, &hints, 0);
            let actual = encode(&frame, (0, 0, size.0, size.1));
            failures.extend(compare(
                name,
                &fixture(&format!("screen-{name}.panel")),
                &actual,
            ));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn live_session_footer_matches_the_bun_oracle() {
        let app = app(view_of("manual", "manual", "manual", false));
        for size in [(110, 50), (80, 24)] {
            // Compare only the footer: the live header carries the real version.
            let footer = |panel: &str| {
                let lines = panel.lines().collect::<Vec<_>>();
                lines[lines.len() - 4..].join("\n")
            };
            let failure = compare(
                &format!("live-session-footer-{}x{}", size.0, size.1),
                &footer(&fixture(&format!(
                    "screen-session-empty-{}x{}.panel",
                    size.0, size.1
                ))),
                &footer(&encode(&view::frame(&app, size), (0, 0, size.0, size.1))),
            );
            assert!(failure.is_none(), "{}", failure.unwrap_or_default());
        }
    }

    #[test]
    fn session_rail_cells_match_the_bun_oracle() {
        let hints = [("⌃x ⇧u", "usage"), ("⌃p", "commands")];
        let manual = view_of("manual", "manual", "manual", false);
        let mut goal = manual.clone();
        goal["goal"] = json!({
            "text": "Ship the native rail",
            "status": "active",
            "iteration": 1,
            "noProgress": 0,
            "maxNoProgress": 3,
            "phase": "rework",
            "rework": 2,
            "reworkOpen": [{"unit": "tui", "reason": "rail drift"}],
        });
        type Case<'a> = (
            &'a str,
            (usize, usize),
            serde_json::Value,
            fn(&mut App),
            usize,
        );
        let none: fn(&mut App) = |_| {};
        let cases: Vec<Case> = vec![
            ("session-empty-189x69", (189, 69), manual.clone(), none, 0),
            ("session-empty-220x69", (220, 69), manual.clone(), none, 0),
            ("session-empty-150x40", (150, 40), manual.clone(), none, 0),
            ("session-empty-140x40", (140, 40), manual.clone(), none, 0),
            ("session-empty-130x40", (130, 40), manual.clone(), none, 0),
            ("session-empty-125x40", (125, 40), manual.clone(), none, 0),
            ("session-empty-120x40", (120, 40), manual.clone(), none, 0),
            ("session-goal-140x40", (140, 40), goal.clone(), none, 0),
            (
                "session-goal-open-140x40",
                (140, 40),
                goal.clone(),
                |app| app.rail.toggle_section(crate::rail::Section::Goal),
                0,
            ),
            (
                "session-collapsed-140x40",
                (140, 40),
                manual.clone(),
                |app| app.rail.toggle_section(crate::rail::Section::Session),
                0,
            ),
            (
                "session-leader-140x40",
                (140, 40),
                manual.clone(),
                |app| app.leader = Some(std::time::Instant::now()),
                0,
            ),
            (
                "session-sidebar-110x50",
                (110, 50),
                manual.clone(),
                |app| crate::rail::toggle(app, 110),
                7,
            ),
        ];
        let mut failures = Vec::new();
        for (name, size, autonomy, setup, skip) in cases {
            let mut app = app(autonomy);
            app.usage = Some(json!({"cost": 0}));
            setup(&mut app);
            let frame = view::session_frame(&app, size, "local", None, &hints, 0);
            let actual = encode(&frame, (0, 0, size.0, size.1));
            let tail = |text: &str| text.lines().skip(skip).collect::<Vec<_>>().join("\n");
            failures.extend(compare(
                name,
                &tail(&fixture(&format!("screen-{name}.panel"))),
                &tail(&actual),
            ));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn rail_sections(app: &mut App) {
        app.todos = vec![
            json!({"content": "Verify baseline", "status": "completed", "priority": "high"}),
            json!({"content": "Port the MCP servers dialog and the rail sections to the native renderer", "status": "in_progress", "priority": "high"}),
            json!({"content": "Capture oracle fixtures", "status": "pending", "priority": "medium"}),
            json!({"content": "Drop the legacy path", "status": "cancelled", "priority": "low"}),
        ];
        app.mcp = vec![
            json!({"name": "browser", "status": {"status": "connected"}}),
            json!({"name": "linear", "status": {"status": "failed", "error": "spawn npx ENOENT"}}),
            json!({"name": "github", "status": {"status": "needs_auth"}}),
            json!({"name": "a-very-long-model-context-protocol-server-name", "status": {"status": "needs_client_registration", "error": "Server requires a pre-registered client ID"}}),
        ];
    }

    #[test]
    fn rail_todo_and_mcp_sections_match_the_bun_oracle() {
        use crate::rail::Section;
        let hints = [("⌃x ⇧u", "usage"), ("⌃p", "commands")];
        type Case<'a> = (&'a str, (usize, usize), fn(&mut App), usize);
        let cases: Vec<Case> = vec![
            ("rail-140x40", (140, 40), rail_sections, 0),
            ("rail-189x69", (189, 69), rail_sections, 0),
            (
                "rail-110x50",
                (110, 50),
                |app| {
                    rail_sections(app);
                    crate::rail::toggle(app, 110);
                },
                7,
            ),
            (
                "rail-todo-140x40",
                (140, 40),
                |app| {
                    rail_sections(app);
                    app.rail.toggle_section(Section::Todo);
                },
                0,
            ),
            (
                "rail-mcp-140x40",
                (140, 40),
                |app| {
                    rail_sections(app);
                    app.rail.toggle_section(Section::Todo);
                    app.rail.toggle_section(Section::Mcp);
                },
                0,
            ),
            (
                "rail-mcp-189x69",
                (189, 69),
                |app| {
                    rail_sections(app);
                    app.rail.toggle_section(Section::Mcp);
                },
                0,
            ),
            (
                "rail-done-140x40",
                (140, 40),
                |app| {
                    rail_sections(app);
                    for todo in &mut app.todos {
                        todo["status"] = json!("completed");
                    }
                },
                0,
            ),
        ];
        let mut failures = Vec::new();
        for (name, size, setup, skip) in cases {
            let mut app = app(view_of("manual", "manual", "manual", false));
            app.usage = Some(json!({"cost": 0}));
            setup(&mut app);
            let frame = view::session_frame(&app, size, "local", None, &hints, 0);
            let actual = encode(&frame, (0, 0, size.0, size.1));
            let tail = |text: &str| text.lines().skip(skip).collect::<Vec<_>>().join("\n");
            failures.extend(compare(
                name,
                &tail(&fixture(&format!("screen-{name}.panel"))),
                &tail(&actual),
            ));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn an_overflowing_rail_shows_the_bun_scrollbar_thumb() {
        let hints = [("⌃x ⇧u", "usage"), ("⌃p", "commands")];
        let size = (140, 24);
        let mut app = app(view_of("manual", "manual", "manual", false));
        app.transcript.info["cost"] = json!(0);
        rail_sections(&mut app);
        app.rail.toggle_section(crate::rail::Section::Mcp);
        let frame = view::session_frame(&app, size, "local", None, &hints, 0);
        let rows = |text: &str| text.lines().skip(7).take(22).collect::<Vec<_>>().join("\n");
        let failure = compare(
            "screen-rail-overflow-140x24",
            &rows(&fixture("screen-rail-overflow-140x24.panel")),
            &rows(&encode(&frame, (0, 0, size.0, size.1))),
        );
        assert!(failure.is_none(), "{}", failure.unwrap_or_default());
        app.rail.toggle_section(crate::rail::Section::Mcp);
        let tall = view::session_frame(&app, (140, 40), "local", None, &hints, 0);
        assert!(frame.lines[3].text.trim_end().ends_with('▀'));
        assert!(!tall.lines[3].text.trim_end().ends_with('▀'));
    }

    fn bun_slash_catalog() -> Vec<crate::slash::Entry> {
        let aliases = fixture("palette-catalog-session.tsv")
            .lines()
            .filter_map(|line| {
                let keywords = line.split('\t').nth(4)?;
                let mut names = keywords
                    .split(' ')
                    .filter_map(|name| name.strip_prefix('/'));
                let first = names.next()?.to_owned();
                Some((first, names.map(str::to_owned).collect::<Vec<_>>()))
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        fixture("slash-catalog.tsv")
            .lines()
            .map(|line| {
                let (name, description) = line.split_once('\t').unwrap();
                let name = name.trim_start_matches('/').to_owned();
                crate::slash::Entry {
                    aliases: aliases.get(&name).cloned().unwrap_or_default(),
                    name,
                    description: description.into(),
                    command: None,
                }
            })
            .collect()
    }

    #[test]
    fn slash_menu_cells_match_the_bun_oracle() {
        let hints = [("⌃x ⇧u", "usage"), ("⌃p", "commands")];
        let entries = bun_slash_catalog();
        assert_eq!(entries.len(), 43);
        let cases = [
            ("slash-all-110x50", (110, 50), "/", 0),
            ("slash-mo-110x50", (110, 50), "/mo", 0),
            ("slash-se-110x50", (110, 50), "/se", 0),
            ("slash-none-110x50", (110, 50), "/zzqx", 0),
            ("slash-down12-110x50", (110, 50), "/", 12),
            ("slash-up-110x50", (110, 50), "/", 42),
            ("slash-all-80x24", (80, 24), "/", 0),
            ("slash-all-140x40", (140, 40), "/", 0),
        ];
        let mut failures = Vec::new();
        for (name, size, text, selected) in cases {
            let mut app = app(view_of("manual", "manual", "manual", false));
            app.usage = Some(json!({"cost": 0}));
            app.draft.insert(text);
            let mut frame = view::session_frame(&app, size, "local", None, &hints, 0);
            let main = match crate::rail::placement(&app, size.0) {
                Some(crate::rail::Placement::Docked) => {
                    size.0 - crate::rail::columns(crate::rail::Placement::Docked, size.0)
                }
                _ => size.0,
            };
            let rule = size.1 - 8 - ((size.1 / 16).clamp(1, 4) - 1);
            view::overlay_slash(
                &mut frame.lines,
                &app,
                size.0,
                main,
                rule,
                &entries,
                selected,
            );
            let actual = encode(&frame, (0, 0, size.0, size.1));
            failures.extend(compare(name, &fixture(&format!("{name}.panel")), &actual));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn header_drops_profile_and_variant_before_agent() {
        let identity = super::Identity {
            version: "0.2.21",
            path: Some("/workspace/project/ycoding"),
            home: None,
            branch: Some("fix-session-switch"),
            agent: Some(("God".into(), super::INFO)),
            profile: Some("work-account"),
            model: Some("Anthropic/Claude Opus 4.6".into()),
            model_speed_ink: None,
            variant: Some("high"),
            pending: Vec::new(),
            leader: false,
        };
        let status = super::Status {
            label: "Synchronizing session…".into(),
            color: super::SUBDUED,
            spinner: None,
        };
        let tight_line = &super::header(&identity, &status, 74)[1].text;
        assert!(
            tight_line.contains("God"),
            "agent should remain visible when variant drops: {tight_line}"
        );
        assert!(
            tight_line.contains("Anthropic/Claude Opus 4.6"),
            "model should remain visible: {tight_line}"
        );
        assert!(
            !tight_line.contains("high"),
            "variant should drop before agent: {tight_line}"
        );

        let wide_status = super::Status {
            label: "deferred · Synchronizing session…".into(),
            color: super::SUBDUED,
            spinner: None,
        };
        let wide_constrained = &super::header(&identity, &wide_status, 100)[1].text;
        assert!(
            wide_constrained.contains("God"),
            "agent should remain visible at 100 cols: {wide_constrained}"
        );
        assert!(
            !wide_constrained.contains("work-account"),
            "profile should drop before agent at 100 cols: {wide_constrained}"
        );
    }
}
