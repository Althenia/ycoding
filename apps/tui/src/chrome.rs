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

pub(crate) const BACKGROUND: Color = rgb(13, 14, 19);
pub(crate) const CHROME: Color = rgb(18, 19, 25);
pub(crate) const SHEET: Color = rgb(24, 25, 34);
pub(crate) const SELECTED: Color = rgb(38, 40, 53);
pub(crate) const PROMPT: Color = rgb(21, 26, 36);
pub(crate) const PROMPT_LABEL: Color = rgb(161, 204, 246);
pub(crate) const PROMPT_TEXT: Color = rgb(242, 245, 252);
pub(crate) const PROMPT_TIME: Color = rgb(168, 180, 199);
pub(crate) const PROMPT_DOT: Color = rgb(105, 123, 145);
pub(crate) const PROMPT_EDGE: Color = rgb(133, 179, 222);
pub(crate) const PROMPT_HOVER: Color = rgb(28, 37, 51);
pub(crate) const PROMPT_SELECTED: Color = rgb(36, 55, 75);
pub(crate) const BODY: Color = rgb(210, 212, 225);
pub(crate) const EDGE: Color = rgb(65, 68, 87);
pub(crate) const BORDER: Color = rgb(42, 43, 54);
pub(crate) const TEXT: Color = rgb(242, 242, 250);
pub(crate) const SUBDUED: Color = rgb(180, 182, 199);
pub(crate) const LABEL: Color = rgb(152, 153, 172);
pub(crate) const ACTIVE: Color = Color::Accent;
pub(crate) const INFO: Color = rgb(156, 197, 232);
pub(crate) const SUCCESS: Color = rgb(115, 227, 189);
pub(crate) const TOOL: Color = rgb(138, 218, 208);
pub(crate) const ERROR: Color = rgb(255, 180, 161);
pub(crate) const WARNING: Color = rgb(246, 195, 107);
pub(crate) const BAD: Color = rgb(56, 30, 27);
pub(crate) const GOOD: Color = rgb(23, 48, 42);
pub(crate) const BAND: Color = rgb(18, 19, 28);
pub(crate) const NOTE: Color = rgb(205, 181, 244);
pub(crate) const RAISED: Color = rgb(34, 35, 46);
pub(crate) const TRACE: Color = rgb(103, 215, 164);
pub(crate) const FUNCTION: Color = rgb(173, 198, 255);
pub(crate) const CODE: Color = rgb(224, 226, 237);
pub(crate) const BAR: Color = rgb(141, 187, 227);
pub(crate) const SHADOW: Color = rgb(61, 97, 133);
pub(crate) const NOTE_LINE: Color = rgb(97, 78, 137);
pub(crate) const NOTE_TONE: Color = rgb(42, 33, 64);
pub(crate) const TOOL_LINE: Color = rgb(47, 107, 101);
pub(crate) const INFO_TONE: Color = rgb(26, 43, 63);
pub(crate) const TOOL_TONE: Color = rgb(21, 48, 47);
pub(crate) const WARNING_TONE: Color = rgb(56, 43, 20);
pub(crate) const FOCUS_EDGE: Color = rgb(63, 140, 117);
pub(crate) const SUN: Color = Color::Sun;
pub(crate) const RIDGE: Color = rgb(132, 118, 184);
pub(crate) const PEAK: Color = rgb(71, 69, 114);
pub(crate) const SKY: Color = rgb(36, 39, 70);
pub(crate) const ON_ACCENT: Color = Color::OnAccent;
pub(crate) const BACKGROUND_TEXT: Color = TEXT;
pub(crate) const SEPARATOR: Color = LABEL;
pub(crate) const FAST: Color = rgb(128, 188, 255);
pub(crate) const ULTRAFAST: Color = rgb(184, 153, 245);
pub(crate) const DESTRUCTIVE_TEXT: Color = ON_ACCENT;
const AGENT_COLORS: [Color; 5] = [NOTE, INFO, TOOL, WARNING, ACTIVE];

pub(crate) struct Identity<'a> {
    pub agent: Option<(String, Color)>,
    pub model: Option<String>,
    pub model_speed_ink: Option<Color>,
    pub profile: Option<&'a str>,
    pub variant: Option<&'a str>,
    pub pending: Vec<String>,
}

pub(crate) struct Status {
    pub label: String,
    pub color: Color,
}

pub(crate) fn agent_color(agents: &[Value], id: &str) -> Color {
    let Some((index, agent)) = agents
        .iter()
        .filter(|agent| agent["hidden"] != true && agent["mode"] != "subagent")
        .enumerate()
        .find(|(_, agent)| field(agent, "id") == Some(id))
    else {
        return AGENT_COLORS[0];
    };
    match field(agent, "color") {
        Some(hex) if hex.starts_with('#') && hex.len() == 7 && hex.is_ascii() => {
            let part = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or(0);
            rgb(part(1), part(3), part(5))
        }
        Some("primary") => INFO,
        Some("secondary") => rgb(92, 156, 245),
        Some("accent") => ACTIVE,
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

pub(crate) use ycoding_schema::model::grok_name_is_stale;

pub(crate) fn model_id_label(provider: &str, id: &str) -> String {
    if provider == "grok" {
        ycoding_schema::model::grok_display_name(id)
    } else {
        format!("{provider}/{id}")
    }
}

pub(crate) fn model_label(model: &Value, catalog: &[Value], providers: &[Value]) -> Option<String> {
    let provider = field(model, "providerID")?;
    let id = field(model, "id")?;
    let display = catalog_model(catalog, provider, id)
        .and_then(|item| crate::model::display_name(item, catalog));
    if provider == "grok" {
        return Some(
            display
                .filter(|name| !grok_name_is_stale(name, id))
                .map_or_else(
                    || ycoding_schema::model::grok_display_name(id),
                    str::to_owned,
                ),
        );
    }
    let name = display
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

#[cfg(test)]
#[test]
fn grok_model_label_refreshes_stale_names_and_preserves_aliases() {
    let selection = serde_json::json!({"providerID":"grok","id":"grok-4.7","variant":"medium"});
    for stale in ["", "grok-4.7", "grok/grok-4.7", "Grok/grok-4.7"] {
        let catalog = [serde_json::json!({
            "providerID":"grok","id":"grok-4.7","name":stale
        })];
        assert_eq!(
            model_label(&selection, &catalog, &[]).as_deref(),
            Some("Grok 4.7"),
            "stale name {stale:?}"
        );
    }
    let aliased = [serde_json::json!({
        "providerID":"grok","id":"grok-4.7","name":"Work Grok"
    })];
    assert_eq!(
        model_label(&selection, &aliased, &[]).as_deref(),
        Some("Work Grok")
    );
    let build = serde_json::json!({"providerID":"grok","id":"grok-build-0.1"});
    assert_eq!(
        model_label(&build, &[], &[]).as_deref(),
        Some("Grok Build 0.1")
    );
    let decimal = serde_json::json!({"providerID":"grok","id":"grok-4.20"});
    assert_eq!(
        model_label(&decimal, &[], &[]).as_deref(),
        Some("Grok 4.20")
    );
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

pub(crate) const PLACEHOLDER: Color = LABEL;
pub(crate) const DRAFT: Color = TEXT;

/// A section label in small-caps style: upper case, each letter set apart by a thin space.
pub(crate) fn small_caps(text: &str) -> String {
    text.to_uppercase()
        .chars()
        .map(String::from)
        .collect::<Vec<_>>()
        .join("\u{2009}")
}

#[cfg(test)]
mod tests {
    use crate::{
        session::App,
        testing::{encode, fixture},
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

    fn chip_row(grid: &crate::testing::Grid, needle: &str) -> (usize, String) {
        (0..grid.height)
            .map(|row| {
                let text = grid
                    .row(row)
                    .iter()
                    .map(crate::testing::GridCell::symbol)
                    .collect::<String>();
                (row, text)
            })
            .find(|(_, text)| text.contains(needle))
            .unwrap_or_else(|| panic!("no row shows {needle}"))
    }

    #[test]
    fn the_answer_footer_rotates_visible_agent_roles_without_overriding_a_color() {
        use super::{ACTIVE, ERROR, INFO, NOTE, SUCCESS, TOOL, WARNING, rgb};
        let mut agents = vec![
            json!({"id":"hidden","hidden":true}),
            json!({"id":"worker","mode":"subagent"}),
        ];
        for (color, expected) in [
            (None, NOTE),
            (None, INFO),
            (None, TOOL),
            (None, WARNING),
            (None, ACTIVE),
            (None, NOTE),
            (Some("#9ad0F3"), rgb(154, 208, 243)),
            (Some("primary"), INFO),
            (Some("secondary"), rgb(92, 156, 245)),
            (Some("accent"), ACTIVE),
            (Some("success"), SUCCESS),
            (Some("warning"), WARNING),
            (Some("error"), ERROR),
            (Some("info"), INFO),
        ] {
            let mut app = crate::browse::sample();
            app.agents = agents.clone();
            app.agents
                .push(json!({"id":"build","mode":"primary","color":color}));
            let grid = crate::testing::grid(&view::frame(&app, (110, 50)));
            let (row, line) = chip_row(&grid, "Build · test/Test Model · 2s");
            let col = line.find("Build").unwrap();
            assert_eq!(
                grid.row(row)[col].fg,
                crate::testing::rgb(expected),
                "{color:?} at {}",
                agents.len() - 2
            );
            agents.push(json!({"id":format!("agent{}",agents.len()),"mode":"primary"}));
        }
    }

    fn bolt(grid: &crate::testing::Grid, row: usize) -> crate::testing::GridCell {
        grid.row(row)
            .iter()
            .find(|cell| cell.symbol() == "ϟ")
            .cloned()
            .expect("the bolt")
    }

    #[test]
    fn the_status_footer_bolt_takes_the_speed_tier_colour_in_sessions_and_landing() {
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

        for size in [(80, 24), (110, 50), (160, 48), (200, 52)] {
            let frame = view::session_frame(&app, size, "local", None, 0);
            let grid = crate::testing::grid(&frame);
            let (row, text) = chip_row(&grid, "Solver · work · high ▾");
            assert_eq!(row, size.1 - 6, "model belongs on the composer action line");
            let full = if size.0 == 80 {
                "ϟ Solver · work · high ▾"
            } else {
                "ϟ OpenAI/Solver · work · high ▾"
            };
            assert!(text.contains(full), "{text}");
            assert!(!grid.rows()[size.1 - 3].contains("Solver"));
            let bolt = bolt(&grid, row);
            assert_eq!(bolt.bg, crate::testing::rgb(super::SHEET), "no chip fill");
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
            let mut frame = view::session_frame(&app, (110, 50), "local", None, 0);
            assert!(
                chip_row(&crate::testing::grid(&frame), label)
                    .1
                    .contains(&format!("ϟ {label} · high ▾"))
            );
            for (index, (r, g, b)) in [dark, light].into_iter().enumerate() {
                if index != 0 {
                    crate::theme::apply_light(&mut frame, crate::theme::DEFAULT);
                }
                let grid = crate::testing::grid(&frame);
                let (row, _) = chip_row(&grid, label);
                assert_eq!(bolt(&grid, row).fg, iocraft::Color::Rgb { r, g, b });
            }
        }

        for id in ["solver", "other-fast", "unknown-fast"] {
            app.preferred_models.insert(
                app.id.clone(),
                json!({"providerID":"openai","id":id,"variant":"high"}),
            );
            let frame = view::session_frame(&app, (110, 50), "local", None, 0);
            let grid = crate::testing::grid(&frame);
            let (row, text) = chip_row(&grid, "OpenAI");
            assert!(
                text.contains(" · high ▾") && !text.contains("work"),
                "{id}: {text}"
            );
            assert_eq!(
                bolt(&grid, row).fg,
                crate::testing::rgb(super::LABEL),
                "{id}: a standard model keeps a quiet bolt"
            );
        }

        app.preferred_models.clear();
        app.id = None;
        app.preferred_models.insert(
            None,
            json!({"providerID":"openai","id":"solver-fast","profile":"work"}),
        );
        let frame = crate::home::frame(&app, (80, 24), &[]).0;
        let grid = crate::testing::grid(&frame);
        let (row, text) = chip_row(&grid, "OpenAI/Solver");
        assert!(text.contains("ϟ OpenAI/Solver · work ▾"), "{text}");
        assert_eq!(
            bolt(&grid, row).fg,
            iocraft::Color::Rgb {
                r: 128,
                g: 188,
                b: 255
            }
        );
    }

    #[test]
    fn session_chrome_cells_match_the_bun_oracle() {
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
            let frame = view::session_frame(&app, size, "local", None, 0);
            let actual = encode(&frame, (0, 0, size.0, size.1));
            failures.extend(crate::testing::shell::check(
                &format!("screen-{name}"),
                &actual,
            ));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn live_session_footer_matches_the_bun_oracle() {
        let app = app(view_of("manual", "manual", "manual", false));
        for size in [(110, 50), (80, 24)] {
            let actual = encode(&view::frame(&app, size), (0, 0, size.0, size.1));
            let failure = crate::testing::shell::check(
                &format!("screen-session-empty-{}x{}", size.0, size.1),
                &actual,
            );
            assert!(failure.is_none(), "{}", failure.unwrap_or_default());
        }
    }

    #[test]
    fn session_rail_cells_match_the_bun_oracle() {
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
                |app| crate::rail::toggle(app),
                0,
            ),
        ];
        let mut failures = Vec::new();
        for (name, size, autonomy, setup, skip) in cases {
            let mut app = app(autonomy);
            app.usage = Some(json!({"cost": 0}));
            app.rail.open = size.0 >= 120;
            setup(&mut app);
            let frame = view::session_frame(&app, size, "local", None, 0);
            let actual = encode(&frame, (0, 0, size.0, size.1));
            assert_eq!(skip, 0);
            failures.extend(crate::testing::shell::check(
                &format!("screen-{name}"),
                &actual,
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
        type Case<'a> = (&'a str, (usize, usize), fn(&mut App), usize);
        let cases: Vec<Case> = vec![
            ("rail-140x40", (140, 40), rail_sections, 0),
            ("rail-189x69", (189, 69), rail_sections, 0),
            (
                "rail-110x50",
                (110, 50),
                |app| {
                    rail_sections(app);
                    crate::rail::toggle(app);
                },
                0,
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
            app.rail.open = size.0 >= 120;
            setup(&mut app);
            let frame = view::session_frame(&app, size, "local", None, 0);
            let actual = encode(&frame, (0, 0, size.0, size.1));
            assert_eq!(skip, 0);
            failures.extend(crate::testing::shell::check(
                &format!("screen-{name}"),
                &actual,
            ));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn an_overflowing_rail_shows_the_bun_scrollbar_thumb() {
        let size = (140, 24);
        let mut app = app(view_of("manual", "manual", "manual", false));
        app.transcript.info["cost"] = json!(0);
        app.rail.open = true;
        rail_sections(&mut app);
        app.rail.toggle_section(crate::rail::Section::Mcp);
        let frame = view::session_frame(&app, size, "local", None, 0);
        let failure = crate::testing::shell::check(
            "screen-rail-overflow-140x24",
            &encode(&frame, (0, 0, size.0, size.1)),
        );
        assert!(failure.is_none(), "{}", failure.unwrap_or_default());
        app.rail.toggle_section(crate::rail::Section::Mcp);
        let tall = view::session_frame(&app, (140, 40), "local", None, 0);
        assert!(!frame.lines[2].text.contains("CHANGES"));
        assert!(frame.lines[4].text.contains("CHANGES"));
        assert!(!frame.lines[4].text.trim_end().ends_with('▀'));
        assert!(frame.lines[6].text.trim_end().ends_with('▀'));
        assert!(!tall.lines[3].text.trim_end().ends_with('▀'));
        assert!(tall.lines[6].text.trim_end().ends_with('▀'));
        let full = view::session_frame(&app, (140, 60), "local", None, 0);
        assert!(
            !full
                .lines
                .iter()
                .any(|line| line.text.trim_end().ends_with('▀'))
        );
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
            app.rail.open = size.0 >= 120;
            let mut frame = view::session_frame(&app, size, "local", None, 0);
            let area = view::composer_area(&app, size).expect("visible draft editor");
            let editor = view::editor(&app, size);
            assert_eq!(editor.first(), area.top);
            assert_eq!(editor.text_width(), area.width);
            app.slash = Some(selected);
            editor.completions(&app, &mut frame, &entries);
            let actual = encode(&frame, (0, 0, size.0, size.1));
            failures.extend(crate::testing::shell::check(name, &actual));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
