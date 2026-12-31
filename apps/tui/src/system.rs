use crate::{
    actions::{Variant, toast},
    palette::Command,
    session::App,
};
use serde_json::{Value, json};
use std::time::Duration;
use ycoding_client::{Client, Location, Scope};

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq)]
pub(crate) enum Op {
    Refresh(Location),
    Telemetry(bool),
}

pub(crate) enum Outcome {
    Refreshed(Result<(), String>),
    Telemetry {
        toggle: bool,
        result: Result<Value, String>,
    },
}

#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    None,
    Op(Op),
    Suspend,
}

pub(crate) fn run(app: &mut App, command: Command) -> Next {
    match command {
        Command::RefreshProviders => Next::Op(Op::Refresh(app.location.clone())),
        Command::Telemetry => Next::Op(Op::Telemetry(true)),
        Command::ThemeMode => {
            let next = if mode(app) == "dark" { "light" } else { "dark" };
            if supports(next) {
                save(app, &["theme", "mode"], json!(next));
            }
            Next::None
        }
        Command::ThemeLock => {
            let next = if app.settings.theme_mode().is_some() {
                "system"
            } else {
                mode(app)
            };
            save(app, &["theme", "mode"], json!(next));
            Next::None
        }
        Command::Suspend => Next::Suspend,
        Command::TerminalTitle => {
            let next = !app.settings.terminal_title();
            save(app, &["terminal", "title"], json!(next));
            Next::None
        }
        Command::Animations => {
            let next = !app.settings.animations();
            save(app, &["animations"], json!(next));
            Next::None
        }
        Command::FileContext => {
            let next = !app.settings.file_context();
            save(app, &["prompt", "editor"], json!(next));
            Next::None
        }
        Command::DiffWrap => {
            let next = if app.settings.diff_wrap() {
                "none"
            } else {
                "word"
            };
            save(app, &["diffs", "wrap"], json!(next));
            Next::None
        }
        Command::PasteSummary => {
            let next = if app.settings.paste_summary() {
                "full"
            } else {
                "compact"
            };
            save(app, &["prompt", "paste"], json!(next));
            Next::None
        }
        _ => Next::None,
    }
}

pub(crate) fn title(app: &App, command: Command) -> Option<String> {
    let toggle = |enabled: bool, subject: &str| {
        format!("{} {subject}", if enabled { "Disable" } else { "Enable" })
    };
    Some(match command {
        Command::Telemetry => format!(
            "Telemetry: {}",
            if app.services.telemetry { "on" } else { "off" }
        ),
        Command::ThemeMode if mode(app) == "dark" => "Switch to light mode".into(),
        Command::ThemeMode => "Switch to dark mode".into(),
        Command::ThemeLock if app.settings.theme_mode().is_some() => "Unlock theme mode".into(),
        Command::ThemeLock => "Lock theme mode".into(),
        Command::TerminalTitle => toggle(app.settings.terminal_title(), "terminal title"),
        Command::LandscapeMotion => if app.settings.landscape("motion") {
            "Pause landscapes"
        } else {
            "Resume landscapes"
        }
        .into(),
        Command::WorkspaceIndex => if app.landscape_home() {
            "Return to Chat with sidebar"
        } else if app.settings.landscape("index") {
            "Collapse workspace sidebar"
        } else {
            "Expand workspace sidebar"
        }
        .into(),
        Command::Landscape => if app.landscape_home() && app.settings.landscape("home")
            || !app.landscape_home()
                && app.settings.landscape("sidebar")
                && app.settings.landscape("index")
        {
            "Fold landscape"
        } else {
            "Show landscape"
        }
        .into(),
        Command::Animations => toggle(app.settings.animations(), "animations"),
        Command::FileContext => toggle(app.settings.file_context(), "file context"),
        Command::DiffWrap => toggle(app.settings.diff_wrap(), "diff wrapping"),
        Command::PasteSummary => toggle(app.settings.paste_summary(), "paste summary"),
        _ => return None,
    })
}

pub(crate) fn listed(app: &App, command: Command) -> bool {
    command != Command::ThemeMode || supports(if mode(app) == "dark" { "light" } else { "dark" })
}

pub(crate) fn mode(app: &App) -> &'static str {
    match app.settings.theme_mode() {
        Some("light") => "light",
        None if app.system_light => "light",
        _ => "dark",
    }
}

fn supports(mode: &str) -> bool {
    matches!(mode, "dark" | "light")
}

pub(crate) fn startup() -> Op {
    Op::Telemetry(false)
}

pub(crate) fn terminal_title(app: &App) -> Option<String> {
    if !app.settings.terminal_title() {
        return None;
    }
    let Some(title) = app
        .id
        .as_ref()
        .and(app.transcript.info["title"].as_str())
        .filter(|title| !title.is_empty() && !default_title(title))
    else {
        return Some("YCoding".into());
    };
    let title = if title.chars().count() > 40 {
        format!("{}...", title.chars().take(37).collect::<String>())
    } else {
        title.to_owned()
    };
    Some(format!("YC | {title}"))
}

pub(crate) fn default_title(title: &str) -> bool {
    let Some(stamp) = title
        .strip_prefix("New session - ")
        .or_else(|| title.strip_prefix("Child session - "))
    else {
        return false;
    };
    let pattern = "dddd-dd-ddTdd:dd:dd.dddZ";
    stamp.len() == pattern.len()
        && stamp.chars().zip(pattern.chars()).all(|(ch, shape)| {
            if shape == 'd' {
                ch.is_ascii_digit()
            } else {
                ch == shape
            }
        })
}

fn save(app: &mut App, path: &[&str], value: Value) {
    if app.settings.update(path, value).is_err() {
        toast(
            app,
            Variant::Error,
            None,
            "Failed to update CLI config",
            5000,
        );
    }
}

pub(crate) async fn perform(client: &Client, op: Op) -> Outcome {
    match op {
        Op::Refresh(location) => Outcome::Refreshed(
            call(
                client,
                "provider.refresh",
                Scope::Location(location),
                json!({"query":{}}),
            )
            .await
            .map(drop),
        ),
        Op::Telemetry(toggle) => Outcome::Telemetry {
            toggle,
            result: telemetry(client, toggle).await,
        },
    }
}

async fn telemetry(client: &Client, toggle: bool) -> Result<Value, String> {
    let state = call(client, "telemetry.consent.get", Scope::Machine, json!({})).await?;
    let consent = state["data"]["consent"].clone();
    if !toggle {
        return Ok(consent);
    }
    let enabled = consent["enabled"] == true;
    call(
        client,
        "telemetry.consent.set",
        Scope::Machine,
        json!({"payload":{"enabled":!enabled,"noticeVersion":1}}),
    )
    .await
    .map(|mut value| value["data"].take())
}

async fn call(
    client: &Client,
    operation: &'static str,
    scope: Scope,
    request: Value,
) -> Result<Value, String> {
    crate::services::call(client, operation, scope, request, TIMEOUT).await
}

pub(crate) fn apply(app: &mut App, outcome: Outcome) -> bool {
    match outcome {
        Outcome::Refreshed(Ok(())) => {
            app.catalog_asked = true;
            toast(
                app,
                Variant::Success,
                None,
                "Models and providers refreshed",
                5000,
            );
            true
        }
        Outcome::Refreshed(Err(error))
        | Outcome::Telemetry {
            toggle: true,
            result: Err(error),
        } => {
            toast(app, Variant::Error, None, error, 5000);
            false
        }
        Outcome::Telemetry {
            toggle: false,
            result: Err(_),
        } => false,
        Outcome::Telemetry {
            result: Ok(consent),
            ..
        } => {
            app.services.telemetry = consent["enabled"] == true;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{launch::Selection, settings::Settings, testing::encode, view};
    use std::path::PathBuf;

    struct Directory(PathBuf);

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn directory(name: &str, text: &str) -> (Directory, PathBuf) {
        let path =
            std::env::temp_dir().join(format!("ycoding-tui-system-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        let file = path.join("cli.json");
        std::fs::write(&file, text).unwrap();
        (Directory(path), file)
    }

    fn app() -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/palette-keyboard".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_palette_keyboard".into()),
        );
        app.online = true;
        app.fresh = true;
        app.transcript.info = json!({
            "id": "ses_palette_keyboard",
            "title": "Palette keyboard",
            "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
        });
        app
    }

    fn titles(app: &App) -> Vec<String> {
        crate::palette::options(app)
            .0
            .into_iter()
            .map(|option| option.title)
            .collect()
    }

    fn palette(app: &mut App, title: &str) {
        let size = (110, 50);
        app.press(crate::terminal::Key::Ctrl('x'), size);
        app.press(crate::terminal::Key::Char('/'), size);
        for letter in title.chars() {
            app.press(crate::terminal::Key::Char(letter), size);
        }
        app.press(crate::terminal::Key::Enter, size);
    }

    #[test]
    fn toggles_save_their_cli_fields_and_flip_their_titles() {
        let (_guard, file) = directory("toggles", "{\n  // keep\n}\n");
        let mut app = app();
        app.apply_settings(Settings::read(Some(file.clone())));
        let before = titles(&app);
        for title in [
            "Disable terminal title",
            "Disable animations",
            "Disable file context",
            "Disable diff wrapping",
            "Disable paste summary",
            "Lock theme mode",
            "Telemetry: off",
        ] {
            assert!(before.iter().any(|item| item == title), "{title}");
        }
        for title in [
            "Disable terminal title",
            "Disable animations",
            "Disable file context",
            "Disable diff wrapping",
            "Disable paste summary",
        ] {
            palette(&mut app, title);
        }
        assert_eq!(mode(&app), "dark");
        assert_eq!(app.settings.theme_mode(), None);
        app.press(crate::terminal::Key::ThemeMode(true), (110, 50));
        assert_eq!(mode(&app), "light");
        assert!(titles(&app).iter().any(|item| item == "Lock theme mode"));
        palette(&mut app, "Lock theme mode");
        assert_eq!(app.settings.theme_mode(), Some("light"));
        app.press(crate::terminal::Key::ThemeMode(false), (110, 50));
        assert_eq!(mode(&app), "light");
        palette(&mut app, "Switch to dark mode");
        assert_eq!(mode(&app), "dark");
        let saved: Value = serde_json::from_str(&ycoding_schema::stringify_json(
            &ycoding_jsonc::parse(&std::fs::read_to_string(&file).unwrap()).unwrap(),
        ))
        .unwrap();
        assert_eq!(
            saved,
            json!({
                "terminal": {"title": false},
                "animations": false,
                "prompt": {"editor": false, "paste": "full"},
                "diffs": {"wrap": "none"},
                "theme": {"mode": "dark"},
            })
        );
        assert!(std::fs::read_to_string(&file).unwrap().contains("// keep"));
        let after = titles(&app);
        for title in [
            "Enable terminal title",
            "Enable animations",
            "Enable file context",
            "Enable diff wrapping",
            "Enable paste summary",
            "Unlock theme mode",
        ] {
            assert!(after.iter().any(|item| item == title), "{title}");
        }
        assert_eq!(terminal_title(&app), None);
        palette(&mut app, "Unlock theme mode");
        assert_eq!(app.settings.theme_mode(), None);
        assert!(titles(&app).iter().any(|item| item == "Lock theme mode"));
    }

    #[test]
    fn invalid_cli_config_reports_the_save_failure() {
        let (_guard, file) = directory("invalid", "{ not json");
        let mut app = app();
        app.apply_settings(Settings::read(Some(file.clone())));
        palette(&mut app, "Disable animations");
        assert_eq!(
            app.actions
                .toast
                .as_ref()
                .map(|toast| toast.message.as_str()),
            Some("Failed to update CLI config")
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json");
    }

    #[test]
    fn animations_off_freezes_spinners() {
        let size = (110, 50);
        let mut app = crate::browse::sample();
        app.transcript.still = false;
        app.transcript.running = true;
        app.transcript.messages.push(json!({
            "id": "msg_running", "type": "assistant", "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
            "content": [{"type": "tool", "id": "prt_run", "name": "bash",
                "state": {"status": "running", "input": {"command": "sleep 5"}}}],
            "time": {"created": 90_000},
        }));
        let render = |app: &mut App, clock: u64| {
            app.transcript.clock = Some(clock);
            encode(&view::frame(app, size), (0, 0, size.0, size.1))
        };
        assert_ne!(
            render(&mut app, 100_100),
            render(&mut app, 100_100 + crate::ink::STEP_MS)
        );
        app.apply_settings(Settings::with(json!({"animations": false})));
        assert_eq!(
            render(&mut app, 100_100),
            render(&mut app, 100_100 + crate::ink::STEP_MS)
        );
    }

    #[test]
    fn diff_wrapping_off_clips_inline_diff_rows() {
        let size = (110, 50);
        let mut app = crate::browse::sample();
        let long = format!("{} TAILMARK", "word ".repeat(40));
        app.transcript.messages.push(json!({
            "id": "msg_edit", "type": "assistant", "agent": "build",
            "model": {"providerID": "test", "id": "test-model"},
            "content": [{"type": "tool", "id": "prt_edit", "name": "edit",
                "state": {"status": "completed", "input": {"path": "/tmp/ycoding/palette-keyboard/src/a.rs"},
                    "content": [{"type": "text", "text": format!("--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+{long}")}],
                    "structured": {}}}],
            "finish": "stop", "time": {"created": 90_000, "completed": 91_000},
        }));
        let hits = view::frame(&app, size)
            .lines
            .into_iter()
            .filter_map(|line| line.hit)
            .filter(|hit| {
                matches!(hit, crate::terminal::Hit::Toggle { target, .. } if target.starts_with("file:"))
            })
            .collect::<Vec<_>>();
        assert!(!hits.is_empty());
        app.expanded_changes.extend(hits);
        let shown = |app: &App| {
            view::frame(app, size)
                .lines
                .iter()
                .any(|line| line.text.contains("TAILMARK"))
        };
        assert!(shown(&app));
        app.apply_settings(Settings::with(json!({"diffs": {"wrap": "none"}})));
        assert!(!shown(&app));
    }

    #[test]
    fn new_rows_follow_the_bun_catalog() {
        let bun = crate::testing::fixture("palette-catalog-session.tsv");
        let mut app = crate::browse::sample();
        app.apply_settings(Settings::with(json!({"theme": {"mode": "system"}})));
        let options = crate::palette::options(&app).0;
        for title in [
            "Find in active history",
            "Session skills",
            "Copy last assistant message",
            "Refresh models and providers",
            "Telemetry: off",
            "Lock theme mode",
            "Suspend terminal",
            "Disable terminal title",
            "Disable animations",
            "Disable file context",
            "Disable diff wrapping",
            "Disable paste summary",
        ] {
            let option = options
                .iter()
                .find(|option| option.title == title)
                .unwrap_or_else(|| panic!("{title} is missing"));
            let row = bun
                .lines()
                .map(|line| line.split('\t').collect::<Vec<_>>())
                .find(|cells| cells[1] == title)
                .unwrap_or_else(|| panic!("{title} is not in the Bun catalog"));
            assert_eq!(row[0], option.category, "{title}");
            assert_eq!(
                row[2],
                option.description.as_deref().unwrap_or_default(),
                "{title}"
            );
            assert_eq!(
                row.get(4).copied().unwrap_or_default(),
                option.keywords,
                "{title}"
            );
            if title != "Find in active history" {
                assert_eq!(row[3], option.footer, "{title}");
            }
        }
    }

    #[test]
    fn terminal_titles_follow_the_bun_format() {
        let mut app = app();
        assert_eq!(
            terminal_title(&app).as_deref(),
            Some("YC | Palette keyboard")
        );
        app.transcript.info["title"] = json!("New session - 2026-11-30T12:00:00.000Z");
        assert_eq!(terminal_title(&app).as_deref(), Some("YCoding"));
        app.transcript.info["title"] = json!("x".repeat(45));
        assert_eq!(
            terminal_title(&app),
            Some(format!("YC | {}...", "x".repeat(37)))
        );
        app.id = None;
        assert_eq!(terminal_title(&app).as_deref(), Some("YCoding"));
    }

    #[test]
    fn telemetry_and_refresh_settle_like_bun() {
        let mut app = app();
        assert_eq!(
            run(&mut app, Command::RefreshProviders),
            Next::Op(Op::Refresh(app.location.clone()))
        );
        assert_eq!(
            run(&mut app, Command::Telemetry),
            Next::Op(Op::Telemetry(true))
        );
        assert_eq!(run(&mut app, Command::Suspend), Next::Suspend);
        assert!(!apply(
            &mut app,
            Outcome::Telemetry {
                toggle: true,
                result: Ok(json!({"enabled": true})),
            }
        ));
        assert!(titles(&app).iter().any(|item| item == "Telemetry: on"));
        let size = (110, 50);
        let mut app = crate::browse::sample();
        assert!(apply(&mut app, Outcome::Refreshed(Ok(()))));
        let failure = crate::browse::check("refresh-providers", &app, size);
        assert!(failure.is_none(), "{}", failure.unwrap_or_default());
        assert!(!apply(
            &mut app,
            Outcome::Refreshed(Err("provider.refresh timed out".into()))
        ));
        assert_eq!(
            app.actions
                .toast
                .as_ref()
                .map(|toast| toast.message.as_str()),
            Some("provider.refresh timed out")
        );
        assert_eq!(app.probe(crate::terminal::Key::Ctrl('z'), size), "suspend");
    }

    #[test]
    fn startup_telemetry_failure_does_not_toast_while_explicit_toggle_does() {
        let mut app = app();
        assert!(!apply(
            &mut app,
            Outcome::Telemetry {
                toggle: false,
                result: Err("The request was sent but no settlement was received".into()),
            }
        ));
        assert!(app.actions.toast.is_none());
        assert!(!apply(
            &mut app,
            Outcome::Telemetry {
                toggle: true,
                result: Err("telemetry.consent.set failed".into()),
            }
        ));
        assert_eq!(
            app.actions
                .toast
                .as_ref()
                .map(|toast| toast.message.as_str()),
            Some("telemetry.consent.set failed")
        );
    }
}
