use std::path::PathBuf;

use crate::keyboard::{self, Change, KeyInput, Overrides};
use crate::settings;

pub const PLACEHOLDER: &str = "Unassigned. Focus here and press a shortcut.";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    pub id: &'static str,
    pub label: &'static str,
    pub chords: Vec<String>,
    pub selected: bool,
}

#[derive(Clone, Debug)]
pub struct ShortcutEditor {
    file: PathBuf,
    overrides: Overrides,
    action: &'static str,
    chosen: bool,
    error: Option<String>,
    notice: Option<&'static str>,
    recording: bool,
}

impl ShortcutEditor {
    pub fn load(file: PathBuf) -> Self {
        let overrides = settings::load_shortcuts(&file);
        Self {
            file,
            overrides,
            action: keyboard::keyboard_actions()[0].id,
            chosen: false,
            error: None,
            notice: None,
            recording: false,
        }
    }

    pub fn overrides(&self) -> &Overrides {
        &self.overrides
    }

    pub fn action(&self) -> &'static str {
        self.action
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn notice(&self) -> Option<&'static str> {
        self.notice
    }

    pub fn recording(&self) -> bool {
        self.recording
    }

    pub fn options() -> Vec<(&'static str, String)> {
        keyboard::keyboard_actions()
            .into_iter()
            .map(|item| {
                let label = if item.id == "palette" {
                    item.label.to_owned()
                } else {
                    format!("/{} · {}", item.id, item.label)
                };
                (item.id, label)
            })
            .collect()
    }

    pub fn hint(mac: bool) -> String {
        format!(
            "Focus Shortcut and press {} with a key. Text editing and app menu shortcuts stay reserved.",
            if mac { "⌘ or Ctrl" } else { "Ctrl" }
        )
    }

    pub fn current(&self, mac: bool) -> String {
        chords(&self.overrides, self.action, mac).join(", ")
    }

    pub fn rows(&self, mac: bool) -> Vec<Row> {
        keyboard::keyboard_actions()
            .into_iter()
            .map(|item| Row {
                id: item.id,
                label: item.label,
                chords: chords(&self.overrides, item.id, mac),
                selected: self.chosen && item.id == self.action,
            })
            .collect()
    }

    pub fn select(&mut self, action: &str) -> bool {
        let Some(item) = keyboard::keyboard_actions()
            .into_iter()
            .find(|item| item.id == action)
        else {
            return false;
        };
        self.action = item.id;
        self.chosen = true;
        self.error = None;
        true
    }

    pub fn can_unbind(&self) -> bool {
        !self.current(true).is_empty()
    }

    pub fn can_use_default(&self) -> bool {
        self.overrides.contains_key(self.action)
    }

    pub fn can_reset_all(&self) -> bool {
        !self.overrides.is_empty()
    }

    pub fn start_recording(&mut self) {
        self.recording = true;
    }

    pub fn stop_recording(&mut self) {
        self.recording = false;
    }

    pub fn capture(&mut self, event: &KeyInput, mac: bool) -> bool {
        if !self.recording {
            return false;
        }
        if event.key == "Tab" || event.key == "Escape" {
            self.recording = false;
            return false;
        }
        match keyboard::binding_from_event(event, mac) {
            None => {}
            Some(Err(error)) => self.error = Some(error.to_owned()),
            Some(Ok(binding)) => self.apply(Change::Bind(binding)),
        }
        true
    }

    pub fn unbind(&mut self) {
        if self.can_unbind() {
            self.apply(Change::Unbind);
        }
    }

    pub fn use_default(&mut self) {
        if self.can_use_default() {
            self.apply(Change::Reset);
        }
    }

    pub fn reset_all(&mut self) {
        if !self.can_reset_all() {
            return;
        }
        self.error = None;
        let actions: Vec<_> = self.overrides.keys().copied().collect();
        let steps = actions
            .iter()
            .map(|action| (*action, Change::Unbind))
            .chain(actions.iter().map(|action| (*action, Change::Reset)));
        for (action, change) in steps {
            if !self.save(action, change) {
                return;
            }
        }
    }

    fn apply(&mut self, change: Change) {
        if self.save(self.action, change) {
            self.error = None;
        }
    }

    fn save(&mut self, action: &str, change: Change) -> bool {
        match settings::save_shortcut(&self.file, &self.overrides, action, change) {
            Ok((next, notice)) => {
                self.overrides = next;
                self.notice = notice;
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }
}

fn chords(overrides: &Overrides, action: &str, mac: bool) -> Vec<String> {
    keyboard::bindings(overrides)
        .iter()
        .filter(|entry| entry.action == action)
        .map(|entry| keyboard::shortcut_label(&entry.binding, mac))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{PLACEHOLDER, ShortcutEditor};
    use crate::keyboard::KeyInput;
    use std::{fs, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str, text: Option<&str>) -> Self {
            let directory = std::env::temp_dir().join(format!(
                "ycoding-desktop-shortcuts-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&directory);
            fs::create_dir_all(&directory).unwrap();
            if let Some(text) = text {
                fs::write(directory.join("settings.json"), text).unwrap();
            }
            Self(directory)
        }

        fn file(&self) -> PathBuf {
            self.0.join("settings.json")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn key(key: &str, meta: bool, ctrl: bool, shift: bool) -> KeyInput {
        KeyInput {
            key: key.into(),
            meta,
            ctrl,
            shift,
            ..KeyInput::default()
        }
    }

    #[test]
    fn the_editor_lists_every_action_with_its_bindings_and_select_labels() {
        let fixture = Fixture::new("list", None);
        let editor = ShortcutEditor::load(fixture.file());
        assert_eq!(editor.action(), "palette");
        assert_eq!(editor.current(true), "⌘+K, ⌘+P");
        assert_eq!(editor.current(false), "Ctrl+K, Ctrl+P");
        let rows = editor.rows(true);
        assert_eq!(rows.len(), 71);
        assert!(rows.iter().any(|row| row.id == "companion"));
        let live = rows.iter().find(|row| row.id == "live-control").unwrap();
        assert_eq!(
            (live.label, live.chords.clone()),
            ("Live control", vec!["⌘+Shift+O".to_owned()])
        );
        assert_eq!(
            (rows[0].id, rows[0].label, rows[0].selected),
            ("palette", "Commands", false)
        );
        let new = rows.iter().find(|row| row.id == "new").unwrap();
        assert_eq!(
            (new.label, new.chords.clone()),
            ("New chat", vec!["⌘+N".to_owned()])
        );
        let docs = rows.iter().find(|row| row.id == "docs").unwrap();
        assert_eq!(
            (docs.label, docs.chords.is_empty()),
            ("Open documentation", true)
        );
        let options = ShortcutEditor::options();
        assert_eq!(options[0], ("palette", "Commands".to_owned()));
        assert_eq!(options[1], ("new", "/new · New chat".to_owned()));
        assert_eq!(
            ShortcutEditor::hint(true),
            "Focus Shortcut and press ⌘ or Ctrl with a key. Text editing and app menu shortcuts stay reserved."
        );
        assert_eq!(
            ShortcutEditor::hint(false),
            "Focus Shortcut and press Ctrl with a key. Text editing and app menu shortcuts stay reserved."
        );
        assert!(!PLACEHOLDER.is_empty());
        assert!(editor.can_unbind());
        assert!(!editor.can_use_default());
        assert!(!editor.can_reset_all());
    }

    #[test]
    fn recording_binds_saves_and_reports_capture_and_conflict_errors() {
        let fixture = Fixture::new(
            "record",
            Some("{\n  // Desktop settings\n  \"keybindings\": {},\n}\n"),
        );
        let file = fixture.file();
        let mut editor = ShortcutEditor::load(file.clone());
        assert!(editor.select("docs"));
        assert!(!editor.select("missing"));
        assert_eq!(editor.action(), "docs");
        assert!(!editor.capture(&key("D", true, false, false), true));
        editor.start_recording();
        assert!(editor.capture(&key("Meta", true, false, false), true));
        assert_eq!(editor.error(), None);
        assert!(editor.capture(&key("d", false, false, false), true));
        assert_eq!(editor.error(), Some("Shortcuts need ⌘ or Ctrl."));
        assert!(editor.capture(&key("k", true, false, false), true));
        assert_eq!(
            editor.error(),
            Some("This shortcut is already assigned to Commands. Change or unbind it first.")
        );
        assert!(editor.capture(&key("c", true, false, false), true));
        assert_eq!(
            editor.error(),
            Some("This shortcut is reserved for text editing.")
        );
        assert!(editor.capture(&key("d", true, false, true), true));
        assert_eq!(editor.error(), None);
        assert_eq!(editor.current(true), "⌘+Shift+D");
        assert_eq!(editor.notice(), None);
        assert!(editor.recording());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "{\n  // Desktop settings\n  \"keybindings\": {\"docs\":{\"key\":\"D\",\"modifier\":\"primary-shift\"}},\n}\n"
        );
        assert!(!editor.capture(&key("Escape", false, false, false), true));
        assert!(!editor.recording());
        assert!(editor.can_use_default());
        assert!(editor.can_reset_all());
        assert!(!editor.capture(&key("x", true, false, false), true));
        assert_eq!(ShortcutEditor::load(file).overrides(), editor.overrides());
    }

    #[test]
    fn unbind_default_and_reset_all_restore_defaults_through_the_file() {
        let fixture = Fixture::new("reset", None);
        let file = fixture.file();
        let mut editor = ShortcutEditor::load(file.clone());
        editor.unbind();
        assert_eq!(editor.current(true), "");
        assert!(!editor.can_unbind());
        assert!(editor.can_use_default());
        editor.select("find");
        editor.start_recording();
        assert!(editor.capture(&key("k", true, false, false), true));
        assert_eq!(editor.error(), None);
        assert_eq!(editor.current(true), "⌘+K");
        editor.select("palette");
        editor.use_default();
        assert_eq!(
            editor.error(),
            Some(
                "This shortcut is already assigned to Find in conversation (/find). Change or unbind it first."
            )
        );
        editor.select("new");
        editor.unbind();
        assert_eq!(editor.overrides().len(), 3);
        editor.reset_all();
        assert_eq!(editor.error(), None);
        assert!(editor.overrides().is_empty());
        assert!(!editor.can_reset_all());
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "{\n  \"keybindings\": {}\n}\n"
        );
        assert!(ShortcutEditor::load(file).overrides().is_empty());
    }

    #[test]
    fn a_failed_save_keeps_the_change_and_surfaces_the_notice() {
        let fixture = Fixture::new("unsaved", Some("{ broken"));
        let mut editor = ShortcutEditor::load(fixture.file());
        editor.unbind();
        assert_eq!(editor.current(true), "");
        assert_eq!(
            editor.notice(),
            Some("Shortcuts apply to this window but could not be saved.")
        );
        assert_eq!(fs::read_to_string(fixture.file()).unwrap(), "{ broken");
    }
}
