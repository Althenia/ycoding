use std::process::ExitCode;

#[cfg(target_os = "macos")]
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use std::{env, sync::Arc};
#[cfg(target_os = "macos")]
use ycoding_desktop::{DesktopApplication, client::NativeClientFactory, gpui_host};

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    ycoding_crash::install(
        "desktop",
        ycoding_desktop::application::APP_VERSION,
        option_env!("YCODING_CHANNEL")
            .filter(|channel| !channel.is_empty())
            .unwrap_or("local"),
    );
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("YCoding Desktop: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("YCoding Desktop requires macOS.");
    ExitCode::FAILURE
}

#[cfg(target_os = "macos")]
fn start() -> Result<(), Box<dyn std::error::Error>> {
    let executable = env::current_exe()
        .and_then(|path| path.canonicalize())
        .map_err(|_| "Could not locate the Desktop executable. Reinstall the application.")?;
    let app_root = bundle_root(&executable)
        .ok_or("Open YCoding Desktop from its installed application bundle.")?;
    let preferences = preference_path(env::home_dir().as_deref())
        .ok_or("Could not locate the home directory for Desktop preferences.")?;
    let layout = preferences.with_file_name("layout.json");
    let application = DesktopApplication::new(
        app_root.to_path_buf(),
        preferences,
        Arc::new(NativeClientFactory::new()),
    )?;
    gpui_host::run(Box::new(application), layout)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn bundle_root(executable: &Path) -> Option<&Path> {
    if !executable.is_absolute() || !executable.ends_with("Contents/MacOS/ycoding-desktop") {
        return None;
    }
    executable
        .ancestors()
        .nth(3)
        .filter(|path| path.extension().is_some_and(|extension| extension == "app"))
}

#[cfg(target_os = "macos")]
fn preference_path(home: Option<&Path>) -> Option<PathBuf> {
    #[cfg(feature = "local-bundle")]
    let directory = "app.ycoding.desktop.local";
    #[cfg(not(feature = "local-bundle"))]
    let directory = "app.ycoding.desktop";
    Some(
        home.filter(|path| path.is_absolute())?
            .join("Library/Application Support")
            .join(directory)
            .join("backend-preferences.json"),
    )
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::{Path, bundle_root, preference_path};

    #[test]
    fn startup_requires_packaged_executable_layout() {
        let app = Path::new("/Applications/YCoding Desktop.app");
        assert_eq!(
            bundle_root(&app.join("Contents/MacOS/ycoding-desktop")),
            Some(app)
        );
        for path in [
            "YCoding Desktop.app/Contents/MacOS/ycoding-desktop",
            "/build/ycoding-desktop",
            "/build/Contents/MacOS/ycoding-desktop",
            "/Applications/YCoding Desktop.app/Contents/MacOS/other",
        ] {
            assert_eq!(bundle_root(Path::new(path)), None, "{path}");
        }
    }

    #[test]
    fn startup_keeps_preferences_under_an_absolute_home() {
        assert_eq!(
            preference_path(Some(Path::new("/Users/synthetic"))).as_deref(),
            Some(Path::new(if cfg!(feature = "local-bundle") {
                "/Users/synthetic/Library/Application Support/app.ycoding.desktop.local/backend-preferences.json"
            } else {
                "/Users/synthetic/Library/Application Support/app.ycoding.desktop/backend-preferences.json"
            }))
        );
        assert_eq!(preference_path(Some(Path::new("relative"))), None);
        assert_eq!(preference_path(None), None);
    }
}
