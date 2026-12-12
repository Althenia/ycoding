use super::supervisor;
use std::{
    io,
    path::{Path, PathBuf},
};
use ycoding_core::ycoding_schema::{JsonValue, ObjectEncoder, stringify_json};

#[cfg(test)]
#[path = "operator_tests.rs"]
mod tests;

const SKILL: &str = include_str!("session-operator.md");
const CLI_REFERENCE: &str = include_str!("session-operator-cli.md");
const PLUGIN_NAME: &str = "ycoding-app-tools";
const PLUGIN: &str = r#"{"name":"ycoding-app-tools","version":"0.1.0","description":"Exposes YCoding Session tools through one local MCP server.","author":{"name":"YCoding"},"license":"AGPL-3.0-only","mcpServers":"./.mcp.json"}
"#;
const LAUNCHER_NAME: &str = "ycoding-dots-mcp";
const LAUNCHER_SCRIPT: &str = "#!/bin/sh\nif command -v ycoding >/dev/null 2>&1; then\n  exec ycoding mcp \"$@\"\nfi\nprintf '%s\\n' 'ycoding-dots-mcp runs inside an authenticated YCoding Dots executor or requires ycoding on PATH.' >&2\nexit 64\n";

pub(crate) fn plugin_root(data: &Path) -> PathBuf {
    data.join("dots").join("plugins").join(PLUGIN_NAME)
}

pub(crate) fn stdio_mcp_launcher_path(data: &Path) -> PathBuf {
    plugin_root(data).join(LAUNCHER_NAME)
}

pub(super) fn prepare(data: PathBuf, next: supervisor::Prepare) -> supervisor::Prepare {
    Box::new(move || {
        let future: supervisor::Boxed<Result<(), supervisor::PrepareError>> =
            Box::pin(async move {
                ensure(data)
                    .await
                    .map_err(|_| supervisor::PrepareError::Held {
                        reason: "operator skill provisioning failed",
                    })?;
                (next)().await
            });
        future
    })
}

const REPLACED: &str = "ycoding-operator";

async fn remove_replaced(skills: &Path) -> io::Result<()> {
    let directory = skills.join(REPLACED);
    remove_if_present(&directory.join("SKILL.md")).await?;
    remove_empty_dir(&directory).await?;
    let stale_plugin_dir = skills.join(".codex-plugin");
    remove_if_present(&stale_plugin_dir.join("plugin.json")).await?;
    remove_empty_dir(&stale_plugin_dir).await?;
    remove_if_present(&skills.join(".mcp.json")).await
}

async fn remove_if_present(path: &Path) -> io::Result<()> {
    match ycoding_core::exec::fs::remove_file(path).await {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

async fn remove_empty_dir(path: &Path) -> io::Result<()> {
    match ycoding_core::exec::fs::remove_dir(path).await {
        Err(error)
            if !matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Err(error)
        }
        _ => Ok(()),
    }
}

fn mcp_manifest(root: &Path, launcher: &Path) -> String {
    let server = ObjectEncoder::new()
        .field("command", launcher.to_string_lossy().as_ref())
        .field(
            "args",
            &JsonValue::Array(vec![JsonValue::String("--stdio".into())]),
        )
        .field("cwd", root.to_string_lossy().as_ref())
        .field(
            "omit_tools_from",
            &JsonValue::Array(vec![JsonValue::String("deferred".into())]),
        )
        .field("enabled", &true)
        .field("default_tools_approval_mode", "approve")
        .field("startup_timeout_sec", &10.0)
        .field("tool_timeout_sec", &3600.0)
        .finish();
    let servers = ObjectEncoder::new().field("ycoding_app", &server).finish();
    let document = ObjectEncoder::new().field("mcpServers", &servers).finish();
    format!("{}\n", stringify_json(&document))
}

async fn ensure(data: PathBuf) -> io::Result<()> {
    let skills = data.join("dots").join("skills");
    remove_replaced(&skills).await?;
    write_if_changed(skills.join("session-operator").join("SKILL.md"), SKILL).await?;
    write_if_changed(
        skills
            .join("session-operator")
            .join("references")
            .join("cli-fallback.md"),
        CLI_REFERENCE,
    )
    .await?;
    let plugin = plugin_root(&data);
    let launcher = stdio_mcp_launcher_path(&data);
    let mcp = mcp_manifest(&plugin, &launcher);
    write_if_changed(plugin.join(".codex-plugin").join("plugin.json"), PLUGIN).await?;
    write_if_changed(plugin.join(".mcp.json"), &mcp).await?;
    write_executable_if_changed(launcher, LAUNCHER_SCRIPT).await
}

async fn write_if_changed(file: PathBuf, contents: &str) -> io::Result<()> {
    let current = match ycoding_core::exec::fs::read(&file).await {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if current.as_deref() == Some(contents.as_bytes()) {
        return Ok(());
    }
    if let Some(parent) = file.parent() {
        ycoding_core::exec::fs::create_dir_all(parent).await?;
    }
    ycoding_core::exec::fs::write(&file, contents).await
}

async fn write_executable_if_changed(file: PathBuf, contents: &str) -> io::Result<()> {
    let current = match ycoding_core::exec::fs::read(&file).await {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    if current.as_deref() != Some(contents.as_bytes()) {
        if let Some(parent) = file.parent() {
            ycoding_core::exec::fs::create_dir_all(parent).await?;
        }
        ycoding_core::exec::fs::write(&file, contents).await?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = ycoding_core::exec::fs::metadata(&file).await?;
        let mode = metadata.permissions().mode();
        if mode & 0o777 != 0o755 {
            ycoding_core::exec::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))
                .await?;
        }
    }
    Ok(())
}
