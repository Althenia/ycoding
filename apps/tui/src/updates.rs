use crate::{
    actions::{Variant, toast},
    confirm::Confirm,
    session::{App, Modal},
};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

pub(crate) enum Outcome {
    Skipped,
    Current,
    Available(String),
    Installed(String),
}

type Task = compio::runtime::JoinHandle<io::Result<Outcome>>;

#[derive(Default)]
pub(crate) enum Updates {
    #[default]
    Unavailable,
    Idle(Instant),
    Checking {
        task: Task,
        manual: bool,
    },
    Available(String),
    Installing(Task),
    Installed(String),
}

fn automatic(directory: &Path) -> bool {
    use ycoding_schema::JsonValue;
    for file in ["ycoding.jsonc", "ycoding.json"] {
        let text = match std::fs::read_to_string(directory.join(file)) {
            Ok(text) => text,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && directory.join(file).symlink_metadata().is_err() =>
            {
                continue;
            }
            Err(_) => return false,
        };
        let Ok(JsonValue::Object(settings)) =
            ycoding_jsonc::parse(text.trim_start_matches('\u{feff}'))
        else {
            return false;
        };
        if let Some(value) = settings.get(&"autoupdate".into()) {
            return matches!(value, JsonValue::Bool(true))
                || matches!(value, JsonValue::String(word) if word == &"notify".into());
        }
    }
    true
}

pub(crate) fn checks(directory: &Path) -> bool {
    automatic(directory)
}

pub(crate) fn set_checks(directory: &Path, on: bool) -> Result<(), String> {
    let file = ["ycoding.jsonc", "ycoding.json"]
        .into_iter()
        .map(|name| directory.join(name))
        .find(|file| file.exists())
        .unwrap_or_else(|| directory.join("ycoding.json"));
    ycoding_jsonc::edit_file(
        &file,
        &[(
            vec!["autoupdate".to_owned()],
            ycoding_schema::JsonValue::Bool(on),
        )],
    )
    .map(drop)
}

fn perform(confirmed: Option<String>, manual: bool) -> Task {
    compio::runtime::spawn_blocking(move || {
        if !manual
            && (std::env::var_os("YCODING_DISABLE_AUTOUPDATE").is_some()
                || !crate::settings::Settings::path_from(|key| std::env::var_os(key))
                    .is_some_and(|file| file.parent().is_some_and(automatic)))
        {
            return Ok(Outcome::Skipped);
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        return crate::launch::update::interactive(confirmed.as_deref());
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = confirmed;
            Err(io::Error::other("No installer for this platform"))
        }
    })
}

impl Updates {
    pub(crate) fn start() -> Self {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if crate::launch::update::managed() {
            return Self::Checking {
                task: perform(None, false),
                manual: false,
            };
        }
        Self::Unavailable
    }

    pub(crate) async fn next(&mut self) -> io::Result<Outcome> {
        match self {
            Self::Idle(next) => {
                compio::time::sleep(next.saturating_duration_since(Instant::now())).await;
                Ok(Outcome::Skipped)
            }
            Self::Checking { task, .. } | Self::Installing(task) => task
                .await
                .map_err(|_| io::Error::other("Update task stopped"))?,
            _ => std::future::pending().await,
        }
    }

    pub(crate) fn label(&self) -> Option<String> {
        match self {
            Self::Available(version) => Some(format!("/update v{version}")),
            Self::Checking { manual: true, .. } => Some("Checking for updates…".into()),
            Self::Installing(_) => Some("Installing update…".into()),
            Self::Installed(version) => Some(format!("Reopen for v{version}")),
            _ => None,
        }
    }

    pub(crate) fn install(&mut self) {
        if let Self::Available(version) = self {
            *self = Self::Installing(perform(Some(version.clone()), true));
        }
    }
}

pub(crate) fn open(app: &mut App) {
    match &mut app.updates {
        Updates::Unavailable => {}
        Updates::Idle(_) => {
            app.updates = Updates::Checking {
                task: perform(None, true),
                manual: true,
            }
        }
        Updates::Checking { manual, .. } => *manual = true,
        Updates::Available(version) => {
            let mut confirm = Confirm::new(
                format!("Update YCoding to v{version}?"),
                "Install update",
                format!(
                    "Installed · v{}. Verify and install the local release. Running Sessions stay open. Reopen YCoding after work finishes to use it.",
                    crate::launch::VERSION
                ),
            );
            confirm.confirm = false;
            app.modal = Modal::Update(confirm);
        }
        Updates::Installing(_) => toast(app, Variant::Info, None, "Installing update…", 3000),
        Updates::Installed(_) => toast(
            app,
            Variant::Success,
            None,
            "Update installed. Reopen YCoding after work finishes.",
            6000,
        ),
    }
}

pub(crate) fn settle(app: &mut App, result: io::Result<Outcome>) {
    if matches!(app.updates, Updates::Idle(_)) {
        app.updates = Updates::start();
        return;
    }
    let manual = matches!(
        app.updates,
        Updates::Checking { manual: true, .. } | Updates::Installing(_)
    );
    app.updates = Updates::Idle(Instant::now() + Duration::from_secs(6 * 3600));
    match result {
        Ok(Outcome::Skipped) if manual => open(app),
        Ok(Outcome::Installed(version)) => {
            app.updates = Updates::Installed(version);
            open(app);
        }
        Ok(Outcome::Available(version)) => {
            toast(
                app,
                Variant::Info,
                None,
                format!("YCoding v{version} available · /update to review"),
                6000,
            );
            app.updates = Updates::Available(version);
        }
        Ok(Outcome::Current) if manual => {
            toast(app, Variant::Success, None, "YCoding is up to date", 3000)
        }
        Err(error) if manual => toast(
            app,
            Variant::Error,
            Some("Update failed"),
            crate::terminal::safe(&error.to_string()),
            6000,
        ),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_install_prompt_names_the_installed_and_the_offered_version() {
        let mut app = App::new(
            ycoding_client::Location {
                directory: "/tmp/ycoding/updates".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Home,
        );
        app.updates = Updates::Available("9.9.9".into());
        open(&mut app);
        let Modal::Update(confirm) = &app.modal else {
            panic!("no install prompt")
        };
        assert!(confirm.title.contains("v9.9.9"));
        assert!(confirm.message.contains(crate::launch::VERSION));
    }

    #[test]
    fn automatic_update_checks_respect_global_preferences_and_fail_closed() {
        let directory = std::env::temp_dir().join(crate::launch::random_hex().unwrap());
        std::fs::create_dir(&directory).unwrap();
        assert!(automatic(&directory));
        std::fs::write(directory.join("ycoding.json"), r#"{"autoupdate":false}"#).unwrap();
        assert!(!automatic(&directory));
        let jsonc = directory.join("ycoding.jsonc");
        for (text, expected) in [
            ("{}", false),
            (r#"{/* silent */ "autoupdate":"notify"}"#, true),
            ("{invalid", false),
        ] {
            std::fs::write(&jsonc, text).unwrap();
            assert_eq!(automatic(&directory), expected);
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_settings_link_that_leads_nowhere_turns_automatic_checks_off() {
        let directory =
            std::env::temp_dir().join(format!("ycoding-updates-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::os::unix::fs::symlink(directory.join("gone"), directory.join("ycoding.jsonc"))
            .unwrap();

        let automatic = super::checks(&directory);

        std::fs::remove_dir_all(&directory).unwrap();
        assert!(!automatic);
    }
}
