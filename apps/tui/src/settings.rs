use serde_json::Value;
use std::{path::PathBuf, time::Duration};

const LEADER_TIMEOUT: u64 = 2000;

#[derive(Debug)]
pub(crate) struct Settings {
    file: Option<PathBuf>,
    value: Value,
    left_out: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            file: None,
            value: Value::Object(Default::default()),
            left_out: None,
        }
    }
}

impl Settings {
    pub(crate) fn load() -> Self {
        Self::read(Self::path_from(|name| std::env::var_os(name)))
    }

    pub(crate) fn read(file: Option<PathBuf>) -> Self {
        let read = file.as_deref().and_then(|file| match Self::parse(file) {
            Ok(value) => value.map(Ok),
            Err(problem) => Some(Err(format!("{}: {problem}", file.display()))),
        });
        let (value, left_out) = match read {
            Some(Ok(value)) => (value, None),
            Some(Err(problem)) => (Value::Object(Default::default()), Some(problem)),
            None => (Value::Object(Default::default()), None),
        };
        Self {
            file,
            value,
            left_out,
        }
    }

    fn parse(file: &std::path::Path) -> Result<Option<Value>, String> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && file.symlink_metadata().is_err() =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.to_string()),
        };
        if text.trim().is_empty() {
            return Ok(None);
        }
        let parsed = ycoding_jsonc::parse(text.trim_start_matches('\u{feff}'))?;
        serde_json::from_str::<Value>(&ycoding_schema::stringify_json(&parsed))
            .ok()
            .filter(Value::is_object)
            .map(Some)
            .ok_or_else(|| "it is not a JSON object".to_owned())
    }

    pub(crate) fn left_out(&self) -> Option<&str> {
        self.left_out.as_deref()
    }

    pub(crate) fn path_from(
        variable: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Option<PathBuf> {
        let present = |name: &str| variable(name).filter(|value| !value.is_empty());
        let directory = present("YCODING_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                present("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .filter(|config| config.is_absolute())
                    .map(|config| config.join("ycoding"))
                    .or_else(|| {
                        present("HOME").map(|home| PathBuf::from(home).join(".ycoding/config"))
                    })
            })?;
        Some(directory.join("cli.json"))
    }

    pub(crate) fn leader_timeout(&self) -> Duration {
        Duration::from_millis(
            self.value["leader"]["timeout"]
                .as_u64()
                .filter(|timeout| *timeout > 0)
                .unwrap_or(LEADER_TIMEOUT),
        )
    }

    pub(crate) fn builtin_enabled(&self, id: &str) -> bool {
        self.value["plugins"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .filter_map(|entry| entry.as_str().or_else(|| entry["package"].as_str()))
            .find_map(|target| {
                let disabled = target.strip_prefix('-');
                let selector = disabled.unwrap_or(target);
                let matches = selector == "*"
                    || selector == id
                    || selector
                        .strip_suffix('*')
                        .is_some_and(|prefix| prefix.ends_with('.') && id.starts_with(prefix));
                matches.then_some(disabled.is_none())
            })
            .unwrap_or(true)
    }

    pub(crate) fn frontend_manifest_specs(&self) -> Vec<String> {
        let mut seen = std::collections::BTreeSet::new();
        self.value["frontendManifests"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|spec| !spec.is_empty() && spec.len() <= 2048 && seen.insert(*spec))
            .take(8)
            .map(str::to_owned)
            .collect()
    }

    pub(crate) fn accent(&self) -> &str {
        self.value["theme"]["accent"].as_str().unwrap_or("theme")
    }

    pub(crate) fn panel_left(&self) -> bool {
        self.value["session"]["sidebar_side"] == "left"
    }

    pub(crate) fn sidebar_hidden(&self) -> bool {
        self.value["session"]["sidebar"] == "hide"
    }

    pub(crate) fn update(&mut self, path: &[&str], value: Value) -> Result<(), String> {
        self.update_fields(&[(path, value)])
    }

    pub(crate) fn update_theme(&mut self, name: &str, mode: &str) -> Result<(), String> {
        self.update_fields(&[
            (&["theme", "name"], name.into()),
            (&["theme", "mode"], mode.into()),
        ])
    }

    fn update_fields(&mut self, edits: &[(&[&str], Value)]) -> Result<(), String> {
        let Some(file) = &self.file else {
            for (path, value) in edits {
                set(&mut self.value, path, value.clone());
            }
            return Ok(());
        };
        let mut changes = Vec::with_capacity(edits.len());
        for (path, value) in edits {
            let value = ycoding_schema::parse_json(&value.to_string())
                .map_err(|error| error.to_string())?;
            let path = path.iter().map(|segment| (*segment).to_owned()).collect();
            changes.push((path, value));
        }
        let saved = ycoding_jsonc::edit_file(file, &changes)?;
        self.value = serde_json::from_str(&ycoding_schema::stringify_json(&saved))
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub(crate) fn directory(&self) -> Option<&std::path::Path> {
        self.file.as_deref()?.parent()
    }

    pub(crate) fn compact(&self) -> bool {
        self.value["appearance"]["density"] == "compact"
    }

    pub(crate) fn keybinds(&self) -> &Value {
        &self.value["keybinds"]
    }

    pub(crate) fn mouse(&self) -> bool {
        self.value["mouse"] != false
    }

    pub(crate) fn copy_on_select(&self) -> bool {
        self.value["terminal"]["copy_on_select"] != false
    }

    pub(crate) fn scroll_speed(&self) -> f64 {
        self.value["scroll"]["speed"]
            .as_f64()
            .filter(|value| value.is_finite() && *value >= 0.001)
            .unwrap_or(3.0)
    }

    pub(crate) fn scroll_acceleration(&self) -> bool {
        self.value["scroll"]["acceleration"] == true
    }

    pub(crate) fn coordination_notifications(&self) -> Value {
        self.value["attention"]["coordination"]
            .as_object()
            .map(|_| self.value["attention"]["coordination"].clone())
            .unwrap_or_else(|| serde_json::json!({"scope":"all"}))
    }
    pub(crate) fn coordination_takeover(&self) -> Option<Value> {
        self.value["attention"]["coordination"]
            .as_object()
            .map(|_| self.coordination_notifications())
    }
    pub(crate) fn attention(&self) -> &Value {
        &self.value["attention"]
    }
    pub(crate) fn editor_context(&self) -> bool {
        self.value["prompt"]["editor"] != false
    }

    pub(crate) fn thinking_hidden(&self) -> bool {
        self.value["session"]["thinking"] == "hide"
    }

    pub(crate) fn theme_name(&self) -> &str {
        self.value["theme"]["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .unwrap_or("ycoding")
    }

    pub(crate) fn scrollbar(&self) -> bool {
        self.value["session"]["scrollbar"] == true
    }

    pub(crate) fn grouping(&self) -> bool {
        self.value["session"]["grouping"] != "none"
    }

    pub(crate) fn terminal_title(&self) -> bool {
        self.value["terminal"]["title"] != false
    }

    pub(crate) fn braille_wires(&self) -> bool {
        self.value["terminal"]["braille"] != false
    }

    pub(crate) fn landscape(&self, name: &str) -> bool {
        self.value["landscape"][name] != false
    }

    pub(crate) fn update_landscape(&mut self, edits: &[(&str, bool)]) -> Result<(), String> {
        let paths = edits
            .iter()
            .map(|(name, _)| ["landscape", *name])
            .collect::<Vec<_>>();
        let changes = paths
            .iter()
            .zip(edits)
            .map(|(path, (_, on))| (path.as_slice(), Value::Bool(*on)))
            .collect::<Vec<_>>();
        self.update_fields(&changes)
    }

    pub(crate) fn animations(&self) -> bool {
        self.value["animations"] != false
    }

    pub(crate) fn file_context(&self) -> bool {
        self.value["prompt"]["editor"] != false
    }

    pub(crate) fn diff_viewer(&self) -> (bool, bool, Option<bool>) {
        let diffs = &self.value["diffs"];
        (
            diffs["tree"] != false,
            diffs["single"] == true,
            match diffs["view"].as_str() {
                Some("split") => Some(true),
                Some("unified") => Some(false),
                _ => None,
            },
        )
    }

    pub(crate) fn diff_wrap(&self) -> bool {
        self.value["diffs"]["wrap"] != "none"
    }

    pub(crate) fn paste_summary(&self) -> bool {
        self.value["prompt"]["paste"] != "full"
    }

    pub(crate) fn theme_mode(&self) -> Option<&str> {
        match self.value["theme"]["mode"].as_str() {
            Some("light") => Some("light"),
            Some("dark") => Some("dark"),
            _ => None,
        }
    }

    pub(crate) fn dot_thread_pinned_at(&self, thread_id: &str) -> Option<u64> {
        self.value["dots"]["pinnedThreads"][thread_id].as_u64()
    }

    pub(crate) fn dot_thread_archived(&self, thread_id: &str) -> bool {
        self.value["dots"]["archivedThreads"][thread_id].is_number()
            || self.value["dots"]["archivedThreads"][thread_id] == true
    }

    pub(crate) fn toggle_dot_thread_pin(
        &mut self,
        thread_id: &str,
        now: u64,
    ) -> Result<bool, String> {
        let mut map = self.value["dots"]["pinnedThreads"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let pinned = if map.remove(thread_id).is_some() {
            false
        } else {
            map.insert(thread_id.to_owned(), Value::from(now));
            true
        };
        self.update(&["dots", "pinnedThreads"], Value::Object(map))?;
        Ok(pinned)
    }

    pub(crate) fn toggle_dot_thread_archive(
        &mut self,
        thread_id: &str,
        now: u64,
    ) -> Result<bool, String> {
        let mut map = self.value["dots"]["archivedThreads"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let archived = if map.remove(thread_id).is_some() {
            false
        } else {
            map.insert(thread_id.to_owned(), Value::from(now));
            true
        };
        self.update(&["dots", "archivedThreads"], Value::Object(map))?;
        Ok(archived)
    }

    pub(crate) fn scrap_draft(&self, workspace: &str) -> String {
        self.value["scrap"]["drafts"][workspace]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    pub(crate) fn set_scrap_draft(&mut self, workspace: &str, text: &str) -> Result<(), String> {
        let mut map = self.value["scrap"]["drafts"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        if text.is_empty() {
            map.remove(workspace);
        } else {
            map.insert(workspace.to_owned(), Value::String(text.to_owned()));
        }
        self.update(&["scrap", "drafts"], Value::Object(map))
    }

    pub(crate) fn graphics_mode(&self) -> &str {
        match self.value["terminal"]["graphics"].as_str() {
            Some("text") => "text",
            _ => "kitty",
        }
    }

    pub(crate) fn snapshot(&self) -> Value {
        self.value.clone()
    }

    pub(crate) fn office_start_view(&self) -> &str {
        match self.value["office"]["start_view"].as_str() {
            Some("office") => "office",
            _ => "conversation",
        }
    }

    pub(crate) fn office_labels(&self) -> bool {
        self.value["office"]["labels"] != false
    }

    pub(crate) fn office_follow(&self) -> bool {
        self.value["office"]["follow"] != false
    }

    pub(crate) fn office_bubbles(&self) -> &str {
        match self.value["office"]["bubbles"].as_str() {
            Some("off") => "off",
            Some("excerpt") => "excerpt",
            _ => "status",
        }
    }

    pub(crate) fn office_quality(&self) -> &str {
        match self.value["office"]["quality"].as_str() {
            Some("battery") => "battery",
            _ => "standard",
        }
    }

    #[cfg(test)]
    pub(crate) fn with(value: Value) -> Self {
        Self {
            file: None,
            value,
            left_out: None,
        }
    }
}

fn set(root: &mut Value, path: &[&str], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let parent = parents.iter().fold(root, |node, segment| {
        if !node[*segment].is_object() {
            node[*segment] = Value::Object(Default::default());
        }
        &mut node[*segment]
    });
    parent[*last] = value;
}

#[cfg(test)]
mod tests {
    use super::Settings;
    use crate::{launch::Selection, session::App, terminal::Key};
    use serde_json::json;
    use std::{fs, path::PathBuf, time::Duration};
    use ycoding_client::Location;

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str, text: Option<&str>) -> Self {
            let directory = std::env::temp_dir().join(format!(
                "ycoding-tui-settings-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&directory);
            fs::create_dir_all(&directory).unwrap();
            if let Some(text) = text {
                fs::write(directory.join("cli.json"), text).unwrap();
            }
            Self(directory)
        }

        fn file(&self) -> PathBuf {
            self.0.join("cli.json")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn session(settings: Settings) -> App {
        let mut app = App::new(
            Location {
                directory: "/tmp/ycoding/settings".into(),
                workspace_id: None,
            },
            Selection::Exact("ses_settings".into()),
        );
        app.online = true;
        app.transcript.info = json!({"id": "ses_settings", "title": "Settings", "agent": "build"});
        app.apply_settings(settings);
        app
    }

    #[test]
    fn scrap_palette_honors_ordered_bundled_selectors_from_cli_config() {
        let size = (80, 24);
        for (name, plugins, visible) in [
            ("default", json!([]), true),
            ("unrelated", json!(["-scrap", "./extension.tsx"]), true),
            (
                "disabled",
                json!(["startup-fixture", "-diff-viewer", "*", "-ycoding.scrap"]),
                false,
            ),
            (
                "enabled",
                json!(["-ycoding.*", {"package": "ycoding.scrap"}]),
                true,
            ),
            ("wildcard", json!(["ycoding.scrap", "-*"]), false),
        ] {
            let raw = json!({"plugins": plugins}).to_string();
            let fixture = Fixture::new(name, Some(&raw));
            let mut app = session(Settings::read(Some(fixture.file())));
            let (options, _) = crate::palette::options(&app);
            assert_eq!(
                options.iter().any(|row| row.title == "Open scrap screen"),
                visible,
                "{name}"
            );
            app.probe(Key::Ctrl('x'), size);
            app.probe(Key::Char('/'), size);
            for ch in "Open scrap screen".chars() {
                app.probe(Key::Char(ch), size);
            }
            app.probe(Key::Enter, size);
            assert_eq!(
                matches!(app.modal, crate::session::Modal::Scrap),
                visible,
                "{name}"
            );
        }
    }

    #[test]
    fn the_global_file_follows_the_cli_config_directory() {
        let path = |pairs: &[(&str, &str)]| {
            Settings::path_from(|name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).into())
            })
        };
        assert_eq!(
            path(&[("HOME", "/home/a")]),
            Some(PathBuf::from("/home/a/.ycoding/config/cli.json"))
        );
        assert_eq!(
            path(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "/xdg")]),
            Some(PathBuf::from("/xdg/ycoding/cli.json"))
        );
        assert_eq!(
            path(&[("XDG_CONFIG_HOME", "/xdg"), ("YCODING_CONFIG_DIR", "/own")]),
            Some(PathBuf::from("/own/cli.json"))
        );
        assert_eq!(
            path(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")]),
            Some(PathBuf::from("/h/.ycoding/config/cli.json"))
        );
        assert_eq!(path(&[]), None);
    }

    #[test]
    fn jsonc_settings_supply_the_leader_timeout_and_sidebar_with_defaults() {
        let fixture = Fixture::new(
            "read",
            Some(
                "{\n  // wait longer\n  \"leader\": { \"timeout\": 450, },\n  \"session\": { \"sidebar\": \"hide\" },\n}\n",
            ),
        );
        let settings = Settings::read(Some(fixture.file()));
        assert_eq!(settings.leader_timeout(), Duration::from_millis(450));
        assert!(settings.sidebar_hidden());
        for text in [
            None,
            Some("not json"),
            Some("{\"leader\":{\"timeout\":0},\"session\":{\"sidebar\":\"never\"}}"),
            Some("{\"leader\":{\"timeout\":1.5}}"),
        ] {
            let fixture = Fixture::new("defaults", text);
            let settings = Settings::read(Some(fixture.file()));
            assert_eq!(
                settings.leader_timeout(),
                Duration::from_millis(2000),
                "{text:?}"
            );
            assert!(!settings.sidebar_hidden(), "{text:?}");
        }
    }

    #[test]
    fn the_configured_leader_timeout_expires_a_pending_leader() {
        let fixture = Fixture::new("leader", Some("{\"leader\":{\"timeout\":1}}"));
        let mut app = session(Settings::read(Some(fixture.file())));
        app.press(Key::Char('i'), (130, 40));
        app.press(Key::Ctrl('x'), (130, 40));
        std::thread::sleep(Duration::from_millis(5));
        app.press(Key::Char('?'), (130, 40));
        assert!(matches!(app.modal, crate::session::Modal::None));
        assert_eq!(app.draft.text(), "?");
    }

    #[test]
    fn a_hidden_sidebar_setting_starts_the_rail_hidden() {
        let fixture = Fixture::new("hidden", Some("{\"session\":{\"sidebar\":\"hide\"}}"));
        let app = session(Settings::read(Some(fixture.file())));
        assert!(app.rail.hidden);
        assert!(!crate::rail::visible(&app));
        let fixture = Fixture::new("auto", Some("{}"));
        let app = session(Settings::read(Some(fixture.file())));
        assert!(!app.rail.hidden);
        assert!(
            !crate::rail::visible(&app),
            "the rail opens on demand, never on its own"
        );
    }

    #[test]
    fn toggling_the_sidebar_saves_it_and_keeps_comments() {
        let fixture = Fixture::new(
            "toggle",
            Some(
                "{\n  // my layout\n  \"session\": {\n    \"sidebar\": \"auto\", // docked\n  },\n}\n",
            ),
        );
        let mut app = session(Settings::read(Some(fixture.file())));
        app.press(Key::Ctrl('x'), (130, 40));
        app.press(Key::Char('b'), (130, 40));
        assert!(crate::rail::visible(&app));
        assert_eq!(
            fs::read_to_string(fixture.file()).unwrap(),
            "{\n  // my layout\n  \"session\": {\n    \"sidebar\": \"auto\", // docked\n  },\n}\n"
        );
        app.press(Key::Ctrl('x'), (130, 40));
        app.press(Key::Char('b'), (130, 40));
        assert!(!crate::rail::visible(&app));
        assert_eq!(
            fs::read_to_string(fixture.file()).unwrap(),
            "{\n  // my layout\n  \"session\": {\n    \"sidebar\": \"hide\", // docked\n  },\n}\n"
        );
        let reopened = session(Settings::read(Some(fixture.file())));
        assert!(!crate::rail::visible(&reopened));
    }

    #[test]
    fn a_failed_save_keeps_the_file_and_reports_an_error_toast() {
        let fixture = Fixture::new("broken", Some("{ \"session\": "));
        let mut app = session(Settings::read(Some(fixture.file())));
        app.press(Key::Ctrl('x'), (130, 40));
        app.press(Key::Char('b'), (130, 40));
        assert!(crate::rail::visible(&app));
        assert_eq!(
            fs::read_to_string(fixture.file()).unwrap(),
            "{ \"session\": "
        );
        let toast = app.actions.toast.as_ref().unwrap();
        assert_eq!(toast.variant, crate::actions::Variant::Error);
        assert_eq!(toast.message, "Failed to update CLI config");
    }

    #[test]
    fn keybind_overrides_rebind_commands_and_remove_their_defaults() {
        use crate::{composer::Next, session::Modal};
        let fixture = Fixture::new(
            "keybinds",
            Some(
                "{\n  // native keymap\n  \"keybinds\": {\n    \"leader\": \"ctrl+o\",\n    \"command_list\": \"ctrl+k\",\n    \"command_search\": \"f12\",\n    \"help_show\": \"<leader>h\",\n    \"sidebar_toggle\": \"none\",\n    \"app_exit\": \"<leader>e\",\n    \"not_a_command\": \"ctrl+y\",\n  },\n}\n",
            ),
        );
        let size = (130, 40);
        let mut app = session(Settings::read(Some(fixture.file())));
        app.press(Key::Ctrl('p'), size);
        assert!(matches!(app.modal, Modal::None));
        assert!(!app.finder_open());
        app.press(Key::Function(2, false), size);
        assert!(!app.finder_open());
        app.press(Key::Ctrl('k'), size);
        assert!(app.finder_open());
        app.press(Key::Escape, size);
        app.press(Key::Ctrl('o'), size);
        app.press(Key::Char('/'), size);
        assert!(matches!(app.modal, Modal::None));
        app.press(Key::Function(12, false), size);
        assert!(matches!(app.modal, Modal::Commands(_)));
        let (options, _) = crate::palette::options(&app);
        let footer = |title: &str| {
            options
                .iter()
                .find(|option| option.title == title)
                .map(|option| option.footer.clone())
        };
        assert_eq!(footer("Help").as_deref(), Some("⌃o h"));
        assert_eq!(footer("Switch session").as_deref(), Some("⌃o l"));
        assert_eq!(footer("Exit the app").as_deref(), Some("⌃o e"));
        assert_eq!(footer("Pending prompts").as_deref(), Some("⌃o shift+q"));
        assert_eq!(footer("Pending decisions").as_deref(), Some("⌃o r"));
        app.modal = Modal::None;

        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('?'), size);
        assert!(matches!(app.modal, Modal::None));
        app.press(Key::Ctrl('o'), size);
        app.press(Key::Char('?'), size);
        assert!(matches!(app.modal, Modal::None));
        app.press(Key::Ctrl('o'), size);
        app.press(Key::Char('b'), size);
        assert!(
            !crate::rail::visible(&app),
            "the unbound toggle does not open the rail"
        );
        app.press(Key::Ctrl('o'), size);
        app.press(Key::Char('h'), size);
        assert_eq!(app.visible_destination(), Some("help"));
        let frame = crate::view::frame(&app, size);
        let shown = |text: &str| frame.lines.iter().any(|line| line.text.contains(text));
        assert!(shown("⌃o l Sessions  ·  ⌃o n new Session"));
        assert!(shown("⌃k All screens"));
        assert!(shown("f12 Commands"));
        assert!(shown("⌃o e quit"));
        app.modal = Modal::None;

        assert!(matches!(app.react(Key::CtrlCPress, size), Some(Next::None)));
        app.press(Key::Ctrl('o'), size);
        assert!(app.react(Key::Char('e'), size).is_none());
    }

    #[test]
    fn default_keybinds_keep_the_native_shortcuts() {
        use crate::composer::Next;
        use crate::session::Modal;
        let size = (130, 40);
        let mut app = session(Settings::default());
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('?'), size);
        assert_eq!(app.visible_destination(), Some("help"));
        let frame = crate::view::frame(&app, size);
        assert!(
            frame
                .lines
                .iter()
                .any(|line| line.text.contains("⌃x l Sessions  ·  ⌃x n new Session"))
        );
        app.modal = Modal::None;
        for key in [Key::Function(2, false), Key::Ctrl('p')] {
            app.press(key, size);
            assert!(app.finder_open());
            assert!(
                crate::view::frame(&app, size)
                    .lines
                    .iter()
                    .any(|row| row.text.contains("ALL SCREENS"))
            );
            app.press(Key::Escape, size);
            assert!(!app.finder_open());
        }
        app.press(Key::Ctrl('x'), size);
        app.press(Key::Char('/'), size);
        assert!(matches!(app.modal, Modal::Commands(_)));
        let (options, _) = crate::palette::options(&app);
        let footers = options
            .iter()
            .map(|option| (option.title.as_str(), option.footer.as_str()))
            .collect::<Vec<_>>();
        for expected in [
            ("Switch session", "⌃x l"),
            ("Commands", "⌃x /"),
            ("Exit the app", "⌃c, ⌃d, ⌃x q"),
            ("Toggle subagent picker", "↓, ⌃x ↓"),
            ("Model cycle reverse", "shift+f2"),
            ("Variant cycle", "⌃t"),
            ("Projects", ""),
        ] {
            assert!(footers.contains(&expected), "{expected:?}");
        }
        assert_eq!(app.keymap.display("project_members"), "⌃x p");
        app.modal = Modal::None;
        assert!(matches!(app.react(Key::Ctrl('c'), size), Some(Next::None)));
        assert!(app.react(Key::CtrlCPress, size).is_none());
    }

    #[test]
    fn scrap_drafts_are_workspace_scoped_recoverable_and_prune_when_empty() {
        let fixture = Fixture::new("scrap-drafts", Some("{}"));
        let mut settings = Settings::read(Some(fixture.file()));
        assert_eq!(settings.scrap_draft("/repo/a"), "");
        settings
            .set_scrap_draft("/repo/a", "note line 1\nnote line 2")
            .unwrap();
        settings
            .set_scrap_draft("/repo/b", "other workspace")
            .unwrap();

        let reloaded = Settings::read(Some(fixture.file()));
        assert_eq!(reloaded.scrap_draft("/repo/a"), "note line 1\nnote line 2");
        assert_eq!(reloaded.scrap_draft("/repo/b"), "other workspace");
        assert_eq!(reloaded.scrap_draft("/repo/c"), "");

        let mut cleared = reloaded;
        cleared.set_scrap_draft("/repo/a", "").unwrap();
        let after_clear = Settings::read(Some(fixture.file()));
        assert_eq!(after_clear.scrap_draft("/repo/a"), "");
        assert_eq!(after_clear.scrap_draft("/repo/b"), "other workspace");
    }

    #[test]
    fn graphics_mode_uses_default_and_valid_values() {
        let defaults = Settings::with(json!({}));
        assert_eq!(defaults.graphics_mode(), "kitty");

        let text_mode = Settings::with(json!({
            "terminal": { "graphics": "text" }
        }));
        assert_eq!(text_mode.graphics_mode(), "text");

        let unknown = Settings::with(json!({
            "terminal": { "graphics": "unknown" }
        }));
        assert_eq!(unknown.graphics_mode(), "kitty");
    }

    #[test]
    fn office_settings_use_defaults_valid_values_and_persist_updates() {
        let defaults = Settings::with(json!({}));
        assert_eq!(defaults.office_start_view(), "conversation");
        assert!(defaults.office_labels());
        assert!(defaults.office_follow());
        assert_eq!(defaults.office_bubbles(), "status");
        assert_eq!(defaults.office_quality(), "standard");

        let custom = Settings::with(json!({
            "office": {
                "start_view": "office",
                "labels": false,
                "follow": false,
                "bubbles": "excerpt",
                "quality": "battery"
            }
        }));
        assert_eq!(custom.office_start_view(), "office");
        assert!(!custom.office_labels());
        assert!(!custom.office_follow());
        assert_eq!(custom.office_bubbles(), "excerpt");
        assert_eq!(custom.office_quality(), "battery");
        assert_eq!(custom.snapshot()["office"]["start_view"], json!("office"));

        let off_bubbles = Settings::with(json!({
            "office": { "bubbles": "off" }
        }));
        assert_eq!(off_bubbles.office_bubbles(), "off");

        let invalid = Settings::with(json!({
            "office": {
                "start_view": "unknown",
                "bubbles": "verbose",
                "quality": "ultra"
            }
        }));
        assert_eq!(invalid.office_start_view(), "conversation");
        assert_eq!(invalid.office_bubbles(), "status");
        assert_eq!(invalid.office_quality(), "standard");

        let fixture = Fixture::new("office-persist", Some("{}\n"));
        let mut loaded = Settings::read(Some(fixture.file()));
        loaded
            .update(&["office", "start_view"], json!("office"))
            .unwrap();
        loaded
            .update(&["office", "bubbles"], json!("excerpt"))
            .unwrap();
        loaded
            .update(&["office", "quality"], json!("battery"))
            .unwrap();
        let reloaded = Settings::read(Some(fixture.file()));
        assert_eq!(reloaded.office_start_view(), "office");
        assert_eq!(reloaded.office_bubbles(), "excerpt");
        assert_eq!(reloaded.office_quality(), "battery");
    }

    #[test]
    fn a_settings_file_that_cannot_be_used_is_named_on_screen_and_kept() {
        let mut broken = vec![
            Fixture::new("broken-object", Some("{ \"mouse\": false,")),
            Fixture::new("not-an-object", Some("[1]")),
        ];
        let linked = Fixture::new("dangling", None);
        std::os::unix::fs::symlink(linked.0.join("gone.json"), linked.file()).unwrap();
        broken.push(linked);
        let directory = Fixture::new("directory", None);
        fs::create_dir(directory.file()).unwrap();
        broken.push(directory);
        for fixture in &broken {
            let before = fs::read(fixture.file()).ok();
            let app = session(Settings::read(Some(fixture.file())));
            let shown = app
                .actions
                .toast
                .as_ref()
                .unwrap_or_else(|| panic!("{} is not named", fixture.file().display()));
            assert!(
                shown
                    .message
                    .contains(&fixture.file().display().to_string())
            );
            assert_eq!(fs::read(fixture.file()).ok(), before);
        }
        for fixture in [
            Fixture::new("absent", None),
            Fixture::new("empty", Some("")),
            Fixture::new("usable", Some("{\"mouse\": false}")),
        ] {
            let app = session(Settings::read(Some(fixture.file())));
            assert!(app.actions.toast.is_none());
        }
    }
}
