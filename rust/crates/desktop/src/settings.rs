use std::path::Path;

use crate::keyboard::{self, Change, Modifier, Overrides};
use crate::presentation::{Presentation, PresentationChange};

const UNSAVED: &str = "Shortcuts apply to this window but could not be saved.";

fn stored(file: &Path, key: &str) -> Option<String> {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| ycoding_jsonc::parse(text.trim_start_matches('\u{feff}')).ok())
        .and_then(|value| match value {
            ycoding_schema::JsonValue::Object(object) => object.get(&key.into()).cloned(),
            _ => None,
        })
        .map(|value| ycoding_schema::stringify_json(&value))
}

pub fn load_shortcuts(file: &Path) -> Overrides {
    keyboard::parse_overrides(stored(file, "keybindings").as_deref())
}

pub fn load_presentation(file: &Path) -> Presentation {
    let value = stored(file, "presentation")
        .filter(|raw| raw.len() <= 4096)
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    Presentation::parse(value.as_ref())
}

pub fn save_presentation(
    file: &Path,
    current: Presentation,
    change: PresentationChange,
) -> (Presentation, Option<&'static str>) {
    let next = change.apply(current);
    let saved = ycoding_schema::parse_json(&next.to_json().to_string())
        .map_err(|error| error.to_string())
        .and_then(|value| ycoding_jsonc::edit_file(file, &[(vec!["presentation".into()], value)]));
    (next, saved.err().map(|_| change.unsaved()))
}

pub fn load_stashes(file: &Path) -> Vec<crate::stash::Stash> {
    let value = stored(file, "stashes")
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    crate::stash::parse(value.as_ref())
}

pub fn save_stashes(file: &Path, entries: &[crate::stash::Stash]) -> Result<(), String> {
    let value = ycoding_schema::parse_json(&crate::stash::to_json(entries).to_string())
        .map_err(|error| error.to_string())?;
    ycoding_jsonc::edit_file(file, &[(vec!["stashes".into()], value)]).map(drop)
}

pub fn save_shortcut(
    file: &Path,
    current: &Overrides,
    action: &str,
    change: Change,
) -> Result<(Overrides, Option<&'static str>), String> {
    let next = keyboard::apply_binding(current, action, change)?;
    let stored = serde_json::Value::Object(
        next.iter()
            .map(|(action, binding)| {
                let value = binding.as_ref().map_or(serde_json::Value::Null, |binding| {
                    serde_json::json!({"key": binding.key, "modifier": modifier(binding.modifier)})
                });
                ((*action).to_owned(), value)
            })
            .collect(),
    );
    let saved = ycoding_schema::parse_json(&stored.to_string())
        .map_err(|error| error.to_string())
        .and_then(|value| ycoding_jsonc::edit_file(file, &[(vec!["keybindings".into()], value)]));
    Ok((next, saved.err().map(|_| UNSAVED)))
}

fn modifier(value: Modifier) -> &'static str {
    match value {
        Modifier::Primary => "primary",
        Modifier::PrimaryShift => "primary-shift",
        Modifier::Control => "control",
    }
}

#[cfg(test)]
mod tests {
    use super::{load_presentation, load_shortcuts, save_presentation, save_shortcut};
    use crate::keyboard::{Binding, Change, Modifier};
    use crate::presentation::{Grouping, Presentation, PresentationChange};
    use std::{fs, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str, text: Option<&str>) -> Self {
            let directory = std::env::temp_dir().join(format!(
                "ycoding-desktop-settings-{name}-{}",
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

    fn bind(key: &str, modifier: Modifier) -> Change {
        Change::Bind(Binding {
            key: key.into(),
            modifier,
        })
    }

    #[test]
    fn saved_jsonc_overrides_load_and_invalid_entries_are_dropped() {
        let fixture = Fixture::new(
            "load",
            Some(
                "{\n  // mine\n  \"keybindings\": {\n    \"new\": { \"key\": \"Y\", \"modifier\": \"primary-shift\" },\n    \"palette\": null,\n    \"unknown\": null,\n  },\n}\n",
            ),
        );
        let overrides = load_shortcuts(&fixture.file());
        assert_eq!(
            overrides.get("new"),
            Some(&Some(Binding {
                key: "Y".into(),
                modifier: Modifier::PrimaryShift
            }))
        );
        assert_eq!(overrides.get("palette"), Some(&None));
        assert_eq!(overrides.len(), 2);
        for text in [None, Some("not json"), Some("{\"keybindings\": []}")] {
            assert!(load_shortcuts(&Fixture::new("empty", text).file()).is_empty());
        }
    }

    #[test]
    fn saving_a_shortcut_keeps_comments_and_reset_removes_it() {
        let fixture = Fixture::new(
            "save",
            Some("{\n  // Desktop settings\n  \"keybindings\": {},\n}\n"),
        );
        let file = fixture.file();
        let (overrides, notice) = save_shortcut(
            &file,
            &load_shortcuts(&file),
            "new",
            bind("Y", Modifier::PrimaryShift),
        )
        .unwrap();
        assert_eq!(notice, None);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "{\n  // Desktop settings\n  \"keybindings\": {\"new\":{\"key\":\"Y\",\"modifier\":\"primary-shift\"}},\n}\n"
        );
        assert_eq!(load_shortcuts(&file), overrides);
        let (overrides, _) = save_shortcut(&file, &overrides, "palette", Change::Unbind).unwrap();
        let (overrides, _) = save_shortcut(&file, &overrides, "new", Change::Reset).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "{\n  // Desktop settings\n  \"keybindings\": {\"palette\":null},\n}\n"
        );
        assert_eq!(load_shortcuts(&file), overrides);
    }

    #[test]
    fn a_rejected_change_writes_nothing_and_a_failed_save_still_applies() {
        let fixture = Fixture::new("reject", None);
        let file = fixture.file();
        assert_eq!(
            save_shortcut(&file, &Default::default(), "missing", Change::Unbind).unwrap_err(),
            "\"missing\" is not a Desktop command."
        );
        assert!(!file.exists());
        fs::write(&file, "{ broken").unwrap();
        let (overrides, notice) =
            save_shortcut(&file, &Default::default(), "palette", Change::Unbind).unwrap();
        assert_eq!(overrides.get("palette"), Some(&None));
        assert_eq!(
            notice,
            Some("Shortcuts apply to this window but could not be saved.")
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ broken");
    }

    #[test]
    fn presentation_saves_in_place_and_reloads() {
        let fixture = Fixture::new(
            "presentation",
            Some("{\n  // Desktop settings\n  \"keybindings\": {},\n}\n"),
        );
        let file = fixture.file();
        assert_eq!(load_presentation(&file), Presentation::default());
        let (next, notice) = save_presentation(
            &file,
            load_presentation(&file),
            PresentationChange::Theme("onedark-pro"),
        );
        assert_eq!(notice, None);
        let (next, _) = save_presentation(
            &file,
            next,
            PresentationChange::Grouping(Grouping::Separate),
        );
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("{\n  // Desktop settings\n  \"keybindings\": {},"));
        assert!(text.contains("\"presentation\""));
        assert_eq!(load_presentation(&file), next);
        assert_eq!(next.theme, "onedark-pro");
        assert_eq!(next.grouping, Grouping::Separate);
    }

    #[test]
    fn unreadable_presentation_defaults_and_a_failed_save_still_applies() {
        let fixture = Fixture::new("presentation-broken", Some("{ broken"));
        let file = fixture.file();
        assert_eq!(load_presentation(&file), Presentation::default());
        let (next, notice) = save_presentation(
            &file,
            Presentation::default(),
            PresentationChange::Animations(false),
        );
        assert!(!next.animations);
        assert_eq!(
            notice,
            Some("Motion changed for this window; the preference could not be saved.")
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ broken");
        fs::write(
            &file,
            "{\"presentation\": {\"theme\": \"dark\", \"thinking\": \"show\"}}",
        )
        .unwrap();
        let loaded = load_presentation(&file);
        assert_eq!(loaded.theme, "dark");
        assert!(loaded.thinking);
    }

    #[test]
    fn stashes_save_beside_other_settings() {
        use crate::stash::{Stash, push};
        let fixture = Fixture::new(
            "stashes",
            Some("{\n  // mine\n  \"presentation\": {\"theme\": \"dark\"},\n}\n"),
        );
        let file = fixture.file();
        assert!(super::load_stashes(&file).is_empty());
        let entries = push(
            &[],
            Stash {
                id: "a".into(),
                text: "draft".into(),
                directory: Some("/srv".into()),
                created_at: 3,
                picks: Vec::new(),
            },
        );
        super::save_stashes(&file, &entries).unwrap();
        assert_eq!(super::load_stashes(&file), entries);
        assert_eq!(load_presentation(&file).theme, "dark");
        assert!(fs::read_to_string(&file).unwrap().contains("// mine"));
        fs::write(&file, "{ broken").unwrap();
        assert!(super::save_stashes(&file, &entries).is_err());
    }
}
