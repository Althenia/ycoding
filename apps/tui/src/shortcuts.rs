use crate::{
    dialog::{CompactOption, CompactPanel},
    keymap::{Chord, Keymap, Refusal},
    session::{App, Modal},
    terminal::{self, Key},
};
use serde_json::Value;

const FIRST: [&str; 10] = [
    "session_interrupt",
    "interaction_stop",
    "command_list",
    "command_search",
    "session_new",
    "session_list",
    "help_show",
    "view_board",
    "view_focus",
    "view_timeline",
];

#[derive(Debug)]
pub(crate) struct State {
    filter: String,
    selected: usize,
    recording: Option<bool>,
    confirm_reset_all: bool,
    notice: Option<(String, bool)>,
    pub(crate) macos: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            filter: String::new(),
            selected: 0,
            recording: None,
            confirm_reset_all: false,
            notice: None,
            macos: cfg!(target_os = "macos"),
        }
    }
}

fn title(name: &str) -> String {
    let fixed = match name {
        "session_interrupt" => "Stop running turn",
        "interaction_stop" => "Stop Live Control",
        "command_list" => "All screens",
        "command_search" => "Search commands",
        "session_new" => "New session",
        "session_list" => "Sessions",
        "help_show" => "Help",
        "view_board" => "Board view",
        "view_focus" => "Focus view",
        "view_timeline" => "Timeline view",
        "app_exit" => "Exit",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.to_owned();
    }
    let words = name.replace(['.', '_'], " ");
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

fn rows(filter: &str) -> Vec<&'static str> {
    let needle = filter.to_lowercase();
    FIRST
        .into_iter()
        .chain(Keymap::names().filter(|name| !FIRST.contains(name)))
        .filter(|name| name.contains(&needle) || title(name).to_lowercase().contains(&needle))
        .collect()
}

fn current(app: &App, state: &State, name: &str) -> String {
    let keys = app.keymap.platform(name, state.macos);
    if keys.is_empty() {
        "no key".into()
    } else {
        keys
    }
}

pub(crate) fn panel(app: &App, state: &State, size: (usize, usize)) -> CompactPanel {
    let names = rows(&state.filter);
    let selected = state.selected.min(names.len().saturating_sub(1));
    let options = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let invalid = app.keymap.is_invalid(name);
            let value = match state.recording {
                Some(leader) if index == selected => (
                    match app.keymap.leader_label(state.macos) {
                        Some(label) if leader => format!("{label} …"),
                        _ => "Press keys…".into(),
                    },
                    crate::chrome::WARNING,
                ),
                _ => (
                    current(app, state, name),
                    if invalid || app.keymap.platform(name, state.macos).is_empty() {
                        crate::chrome::WARNING
                    } else {
                        crate::chrome::SUBDUED
                    },
                ),
            };
            CompactOption {
                title: title(name),
                description: Some(if invalid {
                    "invalid saved key, using default".into()
                } else {
                    (*name).to_owned()
                }),
                value: Some(value),
                detail: None,
            }
        })
        .collect::<Vec<_>>();
    let width = crate::dialog::compact_geometry(size).2.saturating_sub(10);
    let notice = state.notice.as_ref().map(|(text, error)| {
        (
            crate::rail::words(&terminal::safe(text), width.max(1)),
            *error,
        )
    });
    let mut footer = notice
        .as_ref()
        .map_or_else(Vec::new, |(lines, _)| lines.clone());
    if !state.filter.is_empty() {
        footer.push(format!("Find: {}", terminal::safe(&state.filter)));
    }
    footer.push(if state.recording.is_some() {
        "Press the new keys · Esc cancel".into()
    } else {
        "Enter record · ^R reset · ^A reset all · Del unbind · Esc close".into()
    });
    let mut panel = crate::dialog::compact_panel(
        "Keyboard shortcuts",
        &options,
        selected,
        "No matching commands",
        &footer,
        size,
    );
    if let Some((text, error)) = notice {
        let ink = if error {
            crate::chrome::ERROR
        } else {
            crate::chrome::SUCCESS
        };
        for line in &mut panel.panel.lines {
            for (style, span) in &mut line.spans {
                if text.iter().any(|row| row == span) {
                    style.foreground_color = Some(ink);
                }
            }
        }
    }
    panel
}

fn refusal(app: &App, state: &State, chord: &Chord, refusal: Refusal) -> String {
    let keys = app.keymap.chord_label(chord, state.macos);
    match refusal {
        Refusal::Held(name) => format!("{keys} is held by {}. Nothing saved.", title(name)),
        Refusal::Reserved(owner) => format!("{keys} is reserved for {owner}. Nothing saved."),
        Refusal::Leader => format!("{keys} is the leader key. Nothing saved."),
        Refusal::Typed => {
            format!("{keys} would type into the prompt. Add Ctrl or Alt, or start with the leader.")
        }
        Refusal::Unsaveable => format!("{keys} cannot be saved as a shortcut. Nothing saved."),
    }
}

fn save(app: &mut App, path: &[&str], value: Value) -> Result<(), String> {
    app.settings.update(path, value)?;
    app.keymap = Keymap::new(app.settings.keybinds());
    Ok(())
}

fn store(app: &mut App, state: &mut State, name: &str, value: Value, done: &str) {
    let before = current(app, state, name);
    state.notice = Some(match save(app, &["keybinds", name], value) {
        Ok(()) => (
            format!("{} {done}: {}", title(name), current(app, state, name)),
            false,
        ),
        Err(error) => (
            format!("Could not save. {} stays {before}. {error}", title(name)),
            true,
        ),
    });
}

fn record(app: &mut App, state: &mut State, name: &str, key: &Key) {
    let prefixed = state.recording == Some(true);
    if *key == Key::Escape {
        state.recording = None;
        state.notice = Some(("Recording cancelled".into(), false));
        return;
    }
    if !prefixed && app.keymap.leader(key) {
        state.recording = Some(true);
        return;
    }
    state.recording = None;
    let Some(chord) = app.keymap.capture(prefixed, key) else {
        state.notice = Some(("That key cannot be bound. Nothing saved.".into(), true));
        return;
    };
    match app.keymap.plan_record(name, &chord) {
        Ok(value) => store(app, state, name, value, "saved"),
        Err(reason) => state.notice = Some((refusal(app, state, &chord, reason), true)),
    }
}

fn reset(app: &mut App, state: &mut State, name: &str) {
    if app.settings.keybinds()[name].is_null() {
        state.notice = Some((format!("{} already uses the default", title(name)), false));
        return;
    }
    if let Some((chord, reason)) = app.keymap.blocks_reset(name) {
        state.notice = Some((refusal(app, state, &chord, reason), true));
        return;
    }
    store(app, state, name, Value::Null, "reset");
}

fn reset_all(app: &mut App, state: &mut State) {
    let saved = app.settings.keybinds();
    let kept: serde_json::Map<String, Value> = saved
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| !Keymap::names().any(|known| known == name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let custom = Keymap::names().any(|name| !saved[name].is_null());
    if !custom {
        state.notice = Some(("All shortcuts already use the defaults".into(), false));
        return;
    }
    if !state.confirm_reset_all {
        state.confirm_reset_all = true;
        state.notice = Some(("Press ^A again to reset every shortcut".into(), false));
        return;
    }
    state.confirm_reset_all = false;
    state.notice = Some(match save(app, &["keybinds"], Value::Object(kept)) {
        Ok(()) => ("All shortcuts reset to the defaults".into(), false),
        Err(error) => (
            format!("Could not save. Shortcuts are unchanged. {error}"),
            true,
        ),
    });
}

fn handle(app: &mut App, state: &mut State, key: Key, size: (usize, usize)) -> bool {
    let names = rows(&state.filter);
    state.selected = state.selected.min(names.len().saturating_sub(1));
    let name = names.get(state.selected).copied();
    let last = names.len().saturating_sub(1);
    if state.recording.is_some() {
        if let Some(name) = name
            && !matches!(key, Key::Repeat(_) | Key::Click { .. } | Key::Wheel { .. })
        {
            record(app, state, name, &key);
        }
        return true;
    }
    let key = match key {
        Key::Repeat(key) if *key != Key::Enter => *key,
        key => key,
    };
    if key != Key::Ctrl('a') {
        state.confirm_reset_all = false;
    }
    match key {
        Key::Escape => return false,
        Key::Up | Key::Wheel { up: true, .. } => state.selected = state.selected.saturating_sub(1),
        Key::Down | Key::Wheel { up: false, .. } => state.selected = (state.selected + 1).min(last),
        Key::PageUp => state.selected = state.selected.saturating_sub(10),
        Key::PageDown => state.selected = (state.selected + 10).min(last),
        Key::Home => state.selected = 0,
        Key::End => state.selected = last,
        Key::Enter if name.is_some() => {
            state.recording = Some(false);
            state.notice = None;
        }
        Key::Ctrl('r') => {
            if let Some(name) = name {
                reset(app, state, name);
            }
        }
        Key::Ctrl('a') => reset_all(app, state),
        Key::Delete => {
            if let Some(name) = name {
                match app.keymap.plan_unbind(name) {
                    Some(value) => store(app, state, name, value, "unbound"),
                    None => {
                        state.notice =
                            Some((format!("{} must keep a working key", title(name)), true));
                    }
                }
            }
        }
        Key::Backspace => {
            state.filter.pop();
            state.selected = 0;
        }
        Key::Char(letter) => {
            state.filter.push(letter);
            state.selected = 0;
        }
        Key::Click { col, row } => {
            let panel = panel(app, state, size);
            let right = panel.panel.x + panel.panel.width;
            if row == panel.panel.y + panel.close_row && col + 8 >= right && col < right {
                return false;
            }
            if (panel.panel.x..right).contains(&col)
                && let Some((_, index)) = panel
                    .options
                    .iter()
                    .find(|(line, _)| panel.panel.y + line == row)
            {
                state.selected = *index;
                state.recording = Some(false);
                state.notice = None;
            }
        }
        _ => {}
    }
    true
}

pub(crate) fn key(app: &mut App, key: Key, size: (usize, usize)) {
    match std::mem::take(&mut app.modal) {
        Modal::Shortcuts(mut state) => {
            if handle(app, &mut state, key, size) {
                app.modal = Modal::Shortcuts(state);
            }
        }
        other => app.modal = other,
    }
}

pub(crate) fn editing(state: &State) -> bool {
    state.recording.is_some() || state.confirm_reset_all
}

pub(crate) fn captures(state: &State, key: &Key) -> bool {
    match key {
        Key::Click { .. } | Key::Wheel { .. } => true,
        Key::Newline | Key::Paste(_) => true,
        Key::CtrlCPress | Key::Ctrl('c') => state.recording.is_some(),
        key => key.stroke().is_some(),
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        launch::Selection,
        session::{App, Modal},
        settings::Settings,
        terminal::{Key, Mods, chord},
    };
    use serde_json::json;
    use std::{fs, path::PathBuf};
    use ycoding_client::Location;

    const SIZE: (usize, usize) = (110, 40);
    const SMALL: (usize, usize) = (80, 24);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str, text: &str) -> Self {
            let directory = std::env::temp_dir().join(format!(
                "ycoding-tui-shortcuts-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&directory);
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("cli.json"), text).unwrap();
            Self(directory)
        }

        fn app(&self) -> App {
            let mut app = App::new(
                Location {
                    directory: "/tmp/ycoding/shortcuts".into(),
                    workspace_id: None,
                },
                Selection::Exact("ses_shortcuts".into()),
            );
            app.online = true;
            app.transcript.info =
                json!({"id": "ses_shortcuts", "title": "Shortcuts", "agent": "build"});
            app.apply_settings(Settings::read(Some(self.0.join("cli.json"))));
            app
        }

        fn text(&self) -> String {
            fs::read_to_string(self.0.join("cli.json")).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn press(app: &mut App, keys: impl IntoIterator<Item = Key>) {
        for key in keys {
            app.probe(key, SIZE);
        }
    }

    fn open(app: &mut App, find: &str) {
        press(app, [Key::Ctrl('x'), Key::Char('?'), Key::Enter]);
        assert!(matches!(app.modal, Modal::Shortcuts(_)));
        if let Modal::Shortcuts(state) = &mut app.modal {
            state.macos = false;
        }
        press(app, find.chars().map(Key::Char));
    }

    fn shown(app: &App, size: (usize, usize)) -> String {
        crate::view::frame(app, size)
            .lines
            .iter()
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn help_opens_the_editor_with_stop_first_and_platform_keys() {
        let fixture = Fixture::new("platform", "{}");
        let mut app = fixture.app();
        press(&mut app, [Key::Ctrl('x'), Key::Char('?')]);
        assert!(shown(&app, SIZE).contains("Enter edit shortcuts"));
        press(&mut app, [Key::Escape]);
        open(&mut app, "");
        let text = shown(&app, SIZE);
        let (header, text) = text
            .split_once("Keyboard shortcuts")
            .expect("shortcut editor");
        assert!(header.contains("All screens"));
        let at = |needle: &str| {
            text.find(needle)
                .unwrap_or_else(|| panic!("{needle}\n{text}"))
        };
        assert!(at("Stop running turn") < at("Stop Live Control"));
        assert!(at("Stop Live Control") < at("All screens"));
        assert!(text.contains("Ctrl+P"), "{text}");
        assert!(text.contains("Ctrl+X H"), "{text}");
        if let Modal::Shortcuts(state) = &mut app.modal {
            state.macos = true;
        }
        let text = shown(&app, SIZE);
        assert!(text.contains("⌃P") && text.contains("⌃X H"), "{text}");
    }

    #[test]
    fn a_recorded_chord_is_saved_beside_comments_invoked_and_kept_after_restart() {
        let fixture = Fixture::new("record", "{\n  // mine\n  \"mouse\": true\n}\n");
        let mut app = fixture.app();
        open(&mut app, "command_list");
        press(&mut app, [Key::Enter]);
        assert!(shown(&app, SIZE).contains("Press the new keys · Esc cancel"));
        press(&mut app, [Key::Ctrl('y')]);
        assert!(shown(&app, SIZE).contains("All screens saved: Ctrl+Y"));
        assert!(fixture.text().contains("// mine"));
        assert!(fixture.text().contains("\"ctrl+y\""));
        for mut app in [app, fixture.app()] {
            app.modal = Modal::None;
            press(&mut app, [Key::Ctrl('p')]);
            assert!(matches!(app.modal, Modal::None));
            press(&mut app, [Key::Ctrl('y')]);
            assert!(app.finder_open());
        }
    }

    #[test]
    fn a_leader_sequence_is_recorded_and_invoked() {
        let fixture = Fixture::new("leader", "{}");
        let mut app = fixture.app();
        open(&mut app, "command_list");
        press(&mut app, [Key::Enter, Key::Ctrl('x')]);
        assert!(shown(&app, SIZE).contains("Ctrl+X …"));
        press(&mut app, [Key::Char('z'), Key::Escape]);
        assert!(fixture.text().contains("\"<leader>z\""));
        press(&mut app, [Key::Ctrl('x'), Key::Char('z')]);
        assert!(app.finder_open());
    }

    #[test]
    fn a_collision_names_the_holder_and_saves_nothing() {
        let fixture = Fixture::new("collision", "{}");
        let mut app = fixture.app();
        open(&mut app, "command_list");
        press(&mut app, [Key::Enter, Key::Ctrl('t')]);
        let text = shown(&app, SMALL);
        assert!(
            text.contains("Ctrl+T is held by Variant cycle. Nothing saved."),
            "{text}"
        );
        assert_eq!(fixture.text(), "{}");
        assert_eq!(app.keymap.display("command_list"), "f2, ⌃p");
    }

    #[test]
    fn escape_cancels_recording_and_leaves_the_binding() {
        let fixture = Fixture::new("cancel", "{}");
        let mut app = fixture.app();
        open(&mut app, "command_list");
        press(&mut app, [Key::Enter, Key::Escape]);
        assert!(matches!(app.modal, Modal::Shortcuts(_)));
        assert!(shown(&app, SIZE).contains("Recording cancelled"));
        press(&mut app, [Key::Enter, Key::Ctrl('x'), Key::Escape]);
        assert!(matches!(app.modal, Modal::Shortcuts(_)));
        assert_eq!(fixture.text(), "{}");
        press(&mut app, [Key::Escape]);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn reset_restores_one_binding_or_all() {
        let fixture = Fixture::new(
            "reset",
            r#"{"keybinds":{"command_list":"ctrl+y","session_new":"alt+n","leader":"ctrl+o","other":"f9"}}"#,
        );
        let mut app = fixture.app();
        press(&mut app, [Key::Ctrl('o'), Key::Char('?'), Key::Enter]);
        press(&mut app, "command_list".chars().map(Key::Char));
        press(&mut app, [Key::Ctrl('r')]);
        assert_eq!(app.keymap.display("command_list"), "f2, ⌃p");
        assert_eq!(app.keymap.display("session_new"), "alt+n");
        press(&mut app, [Key::Ctrl('a')]);
        assert!(shown(&app, SIZE).contains("Press ^A again"));
        assert_eq!(app.keymap.display("session_new"), "alt+n");
        press(&mut app, [Key::Ctrl('a')]);
        let app = fixture.app();
        assert_eq!(app.keymap.display("session_new"), "⌃o n");
        let text = fixture.text();
        assert!(
            text.contains("\"leader\"") && text.contains("\"other\""),
            "{text}"
        );
    }

    #[test]
    fn reset_is_refused_while_another_command_holds_the_default() {
        let text = r#"{"keybinds":{"command_list":"ctrl+y","session_new":"ctrl+p"}}"#;
        let fixture = Fixture::new("blocked", text);
        let mut app = fixture.app();
        open(&mut app, "command_list");
        press(&mut app, [Key::Ctrl('r')]);
        assert!(shown(&app, SIZE).contains("Ctrl+P is held by New session. Nothing saved."));
        assert_eq!(fixture.text(), text);
    }

    #[test]
    fn stop_never_loses_its_last_working_key() {
        for name in ["session_interrupt", "interaction_stop"] {
            let fixture = Fixture::new(name, "{}");
            let mut app = fixture.app();
            open(&mut app, name);
            press(&mut app, [Key::Delete]);
            assert!(shown(&app, SIZE).contains("must keep a working key"));
            press(&mut app, [Key::Enter, Key::Char('z')]);
            assert!(shown(&app, SIZE).contains("would type into the prompt"));
            assert_eq!(fixture.text(), "{}");
        }
        for value in [r#""none""#, "false", r#""z""#, r#""ctrl+bogus""#] {
            let fixture = Fixture::new(
                "stop-config",
                &format!(r#"{{"keybinds":{{"session_interrupt":{value}}}}}"#),
            );
            let app = fixture.app();
            assert_eq!(app.keymap.display("session_interrupt"), "escape", "{value}");
            assert!(app.keymap.is_invalid("session_interrupt"), "{value}");
        }
    }

    #[test]
    fn an_optional_binding_can_be_unbound() {
        let fixture = Fixture::new("unbind", "{}");
        let mut app = fixture.app();
        open(&mut app, "command_list");
        press(&mut app, [Key::Delete]);
        assert!(shown(&app, SIZE).contains("All screens unbound: no key"));
        assert!(fixture.text().contains("\"none\""));
    }

    #[test]
    fn a_failed_save_keeps_the_old_binding_and_says_so() {
        let fixture = Fixture::new("failed", "{ \"keybinds\": ");
        let mut app = fixture.app();
        open(&mut app, "command_list");
        press(&mut app, [Key::Enter, Key::Ctrl('y')]);
        let text = shown(&app, SIZE);
        assert!(
            text.contains("Could not save. All screens stays F2, Ctrl+P."),
            "{text}"
        );
        assert_eq!(fixture.text(), "{ \"keybinds\": ");
        app.modal = Modal::None;
        press(&mut app, [Key::Ctrl('p')]);
        assert!(app.finder_open());
    }

    #[test]
    fn an_invalid_saved_chord_shows_the_default_at_80x24() {
        let fixture = Fixture::new("invalid", r#"{"keybinds":{"command_list":"ctrl+,,x"}}"#);
        let mut app = fixture.app();
        open(&mut app, "command_list");
        let text = shown(&app, SMALL);
        for expected in [
            "Keyboard shortcuts",
            "invalid saved key, using default",
            "Ctrl+P",
            "Enter record · ^R reset · ^A reset all · Del unbind · Esc close",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        assert!(text.lines().count() <= SMALL.1);
        press(&mut app, [Key::Ctrl('r')]);
        assert!(!app.keymap.is_invalid("command_list"));
    }

    #[test]
    fn a_recorded_alt_chord_round_trips_through_the_file() {
        let fixture = Fixture::new("alt", "{}");
        let mut app = fixture.app();
        open(&mut app, "command_list");
        let key = chord(
            ",",
            Mods {
                alt: true,
                ..Mods::default()
            },
        )
        .unwrap();
        press(&mut app, [Key::Enter, key.clone()]);
        let mut app = fixture.app();
        press(&mut app, [key]);
        assert!(app.finder_open());
    }

    #[test]
    fn settings_open_the_editor() {
        let fixture = Fixture::new("settings", "{}");
        let mut app = fixture.app();
        press(&mut app, [Key::Ctrl('p')]);
        press(&mut app, "settings".chars().map(Key::Char));
        press(&mut app, [Key::Enter, Key::Char('/')]);
        press(&mut app, "shortcut".chars().map(Key::Char));
        press(&mut app, [Key::Enter, Key::End, Key::Enter]);
        assert!(matches!(app.modal, Modal::Shortcuts(_)));
    }
}
