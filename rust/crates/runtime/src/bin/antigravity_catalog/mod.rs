use std::{
    ffi::OsStr,
    io::{self, Write},
    path::Path,
};
use ycoding_core::{
    tools::builtin::antigravity::{Error, ambient_connection, executable},
    ycoding_schema::{JsonValue, LosslessString, ObjectEncoder, stringify_json},
};

fn status(value: &str) -> JsonValue {
    ObjectEncoder::new().field("status", value).finish()
}

fn unavailable(reason: &str) -> JsonValue {
    ObjectEncoder::new()
        .field("status", "unavailable")
        .field("reason", reason)
        .finish()
}

async fn discover(path: &OsStr, home: Option<&Path>) -> JsonValue {
    let Some(executable) = executable(path) else {
        return status("missing");
    };
    let Some(home) = home.filter(|home| home.is_absolute()) else {
        return unavailable("home_directory");
    };
    let catalog = match ambient_connection(&executable, home).await {
        Ok(catalog) => catalog,
        Err(error) => {
            return unavailable(match error {
                Error::InvalidCatalogLocation => "home_directory",
                Error::TimedOut => "timeout",
                Error::OutputLimit => "output_limit",
                Error::InvalidCatalog => "invalid_listing",
                Error::ExecutionFailed => "process_error",
                Error::CatalogUnavailable => "cli_failure",
                Error::AuthenticationRequired => "authentication_required",
                _ => "unknown",
            });
        }
    };
    let models = catalog
        .choices()
        .into_iter()
        .map(|model| {
            ObjectEncoder::new()
                .field("slug", model.slug)
                .field("label", model.label)
                .field("id", model.id)
                .field("name", model.name)
                .optional(
                    "variant",
                    &model.variant.as_deref().map(LosslessString::from),
                )
                .finish()
        })
        .collect();
    ObjectEncoder::new()
        .field("status", "ready")
        .field("models", &JsonValue::Array(models))
        .finish()
}

pub fn run() -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::home_dir();
    let response = runtime.block_on(discover(&path, home.as_deref()));
    io::stdout()
        .lock()
        .write_all(stringify_json(&response).as_bytes())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        sync::atomic::{AtomicUsize, Ordering},
    };

    #[tokio::test]
    async fn discovery_reports_sign_in_and_empty_without_ready_or_diagnostics() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ycoding-agy-catalog-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let executable = dir.join("agy");
        fs::write(&executable, "#!/bin/sh\nprintf '%s\\n' 'Please sign in to view available models. Launch the CLI without arguments to sign in.' >&2\nexit 1\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let value = discover(dir.as_os_str(), Some(&dir)).await;
        assert_eq!(
            stringify_json(&value),
            r#"{"status":"unavailable","reason":"authentication_required"}"#
        );
        fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
        let value = discover(dir.as_os_str(), Some(&dir)).await;
        assert_eq!(stringify_json(&value), r#"{"status":"ready","models":[]}"#);
        fs::write(&executable, r#"#!/bin/sh
case "$3" in
models) printf '%s\n' 'gemini-4-neon-low    Gemini 4 Neon Low' 'single.v1:free_2    Not a model family' ;;
usage) printf '%s\n' '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"id":"test","remaining_fraction":0.5}]}]}}}' ;;
*) exit 1 ;;
esac
"#).unwrap();
        let value = discover(dir.as_os_str(), Some(&dir)).await;
        assert_eq!(
            stringify_json(&value),
            r#"{"status":"ready","models":[{"slug":"gemini-4-neon-low","label":"Gemini 4 Neon Low","id":"gemini-4-neon","name":"Gemini 4 Neon","variant":"low"},{"slug":"single.v1:free_2","label":"Not a model family","id":"single.v1:free_2","name":"Not a model family"}]}"#,
        );
        fs::remove_file(executable).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
