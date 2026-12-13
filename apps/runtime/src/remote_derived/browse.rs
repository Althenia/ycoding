use super::target;
use crate::{
    convert,
    dispatch::{Failure, Invocation},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use ycoding_core::{
    exec::{spawn_blocking, spawn_read_blocking},
    ycoding_schema::LosslessString,
    ycoding_store::workspace_view,
};
use ycoding_protocol::v5;

const MAX_PATH_BYTES: usize = 4096;
const MAX_ENTRIES: usize = 500;

fn machine_home(core: &crate::Core) -> Result<PathBuf, Failure> {
    core.roots
        .as_ref()
        .map(|roots| roots.home.clone())
        .or_else(std::env::home_dir)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| target::error(10, "Machine home directory is unavailable"))
}

fn expand_directory(raw: &str, home: &Path) -> Result<PathBuf, Failure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PATH_BYTES || trimmed.chars().any(char::is_control)
    {
        return Err(target::error(
            1,
            "Choose an absolute directory of at most 4096 UTF-8 bytes",
        ));
    }
    let expanded = match trimmed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', '\\']) => {
            home.join(rest.trim_start_matches(['/', '\\']))
        }
        Some(_) => {
            return Err(target::error(
                1,
                "Choose an absolute directory or one starting with ~",
            ));
        }
        None => PathBuf::from(trimmed),
    };
    if !expanded.is_absolute() {
        return Err(target::error(
            1,
            "Choose an absolute directory or one starting with ~",
        ));
    }
    let normalized = ycoding_core::platform::filesystem::normalize(&expanded);
    let text = normalized
        .to_str()
        .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?;
    if text.len() > MAX_PATH_BYTES {
        return Err(target::error(1, "Directory path exceeds 4096 UTF-8 bytes"));
    }
    Ok(normalized)
}

fn validate_folder_name(raw: &str) -> Result<String, Failure> {
    let name = raw.trim();
    if name.is_empty()
        || name.len() > 255
        || matches!(name, "." | "..")
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(target::error(
            1,
            "Enter a folder name of 1–255 UTF-8 bytes without path separators or control characters",
        ));
    }
    Ok(name.to_owned())
}

fn fs_failure(err: io::Error) -> Failure {
    match err.kind() {
        io::ErrorKind::NotFound => target::error(7, "Directory does not exist"),
        io::ErrorKind::PermissionDenied => {
            target::error(12, "Permission denied for this directory")
        }
        io::ErrorKind::AlreadyExists => target::error(1, "That folder already exists"),
        _ => target::error(10, "Filesystem operation failed"),
    }
}

pub async fn browse(
    invocation: Invocation,
    request: v5::FsBrowseRequest,
) -> Result<v5::FsBrowseResult, Failure> {
    let core = invocation.core()?;
    let home = machine_home(core)?;
    let requested = request
        .payload
        .directory
        .as_ref()
        .map(convert::domain)
        .transpose()?
        .map(|value| {
            value
                .to_utf8()
                .map_err(|_| target::error(1, "Invalid directory path"))
        })
        .transpose()?;
    let directory = match requested
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => expand_directory(raw, &home)?,
        None => ycoding_core::platform::filesystem::normalize(&home),
    };
    let show_hidden = request.payload.show_hidden.unwrap_or(false);
    let include_files = request.payload.include_files.unwrap_or(true);
    let home_text = home
        .to_str()
        .ok_or_else(|| target::error(10, "Machine home directory is not valid UTF-8"))?
        .to_owned();

    let data = spawn_read_blocking(move || -> Result<v5::FsBrowseResultData, Failure> {
        let meta = fs::metadata(&directory).map_err(fs_failure)?;
        if !meta.is_dir() {
            return Err(target::error(1, "The selected path is not a directory"));
        }
        let mut entries: Vec<(bool, String, String, Option<u64>)> = Vec::new();
        for item in fs::read_dir(&directory).map_err(fs_failure)? {
            let item = match item {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            if name.len() > 255 {
                continue;
            }
            let path = item.path();
            let Some(path_str) = path.to_str().filter(|p| p.len() <= MAX_PATH_BYTES) else {
                continue;
            };
            let metadata = match fs::metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if metadata.is_dir() {
                entries.push((true, name, path_str.to_owned(), None));
            } else if include_files && metadata.is_file() {
                entries.push((false, name, path_str.to_owned(), Some(metadata.len())));
            }
        }
        entries.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
                .then_with(|| a.1.cmp(&b.1))
        });
        let truncated = entries.len() > MAX_ENTRIES;
        entries.truncate(MAX_ENTRIES);
        let dir_str = directory
            .to_str()
            .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?;
        let parent = directory
            .parent()
            .filter(|p| *p != directory.as_path())
            .and_then(Path::to_str)
            .map(convert::text);
        Ok(v5::FsBrowseResultData {
            directory: convert::text(dir_str),
            parent,
            home: convert::text(&home_text),
            entries: entries
                .into_iter()
                .map(|(is_dir, name, path, size)| v5::ConnectorFsBrowseEntry {
                    name: convert::text(&name),
                    path: convert::text(&path),
                    r#type: if is_dir {
                        v5::ConnectorFsBrowseEntryType::ConnectorFsbrowseentrytypeDirectory as i32
                    } else {
                        v5::ConnectorFsBrowseEntryType::ConnectorFsbrowseentrytypeFile as i32
                    },
                    size,
                })
                .collect(),
            truncated,
        })
    })
    .await
    .map_err(|_| target::error(10, "Directory browse worker failed"))??;

    Ok(v5::FsBrowseResult { data })
}

pub async fn open_workspace(
    invocation: Invocation,
    request: v5::WorkspaceOpenRequest,
) -> Result<v5::WorkspaceOpenResult, Failure> {
    let core = invocation.core()?.clone();
    let home = machine_home(&core)?;
    let create = request.payload.create.unwrap_or(false);
    let directory = match (
        request.payload.directory.as_ref(),
        request.payload.parent.as_ref(),
        request.payload.name.as_ref(),
    ) {
        (None, Some(parent), Some(name)) => {
            let parent_raw = convert::domain(parent)?
                .to_utf8()
                .map_err(|_| target::error(1, "Invalid parent directory"))?;
            let parent_path = expand_directory(&parent_raw, &home)?;
            let name_raw = convert::domain(name)?
                .to_utf8()
                .map_err(|_| target::error(1, "Invalid folder name"))?;
            let folder_name = validate_folder_name(&name_raw)?;
            let target_path = parent_path.join(&folder_name);
            let target_text = target_path
                .to_str()
                .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?;
            if target_text.len() > MAX_PATH_BYTES {
                return Err(target::error(1, "Directory path exceeds 4096 UTF-8 bytes"));
            }
            let target_lossless = LosslessString::from(target_text);
            let state = core.state.clone();
            let create_path = target_path.clone();
            let parent_check = parent_path.clone();
            spawn_blocking(move || -> Result<(), Failure> {
                if !fs::metadata(&parent_check).map_err(fs_failure)?.is_dir() {
                    return Err(target::error(1, "Parent path is not a directory"));
                }
                crate::session_placement::bound(&state, &target_lossless).map_err(|_| {
                    target::error(12, "Directory is inside protected runtime state")
                })?;
                fs::create_dir(&create_path).map_err(fs_failure)?;
                Ok(())
            })
            .await
            .map_err(|_| target::error(10, "Folder creation worker failed"))??;
            target_path
        }
        (Some(dir), None, None) => {
            let raw = convert::domain(dir)?
                .to_utf8()
                .map_err(|_| target::error(1, "Invalid directory path"))?;
            let target_path = expand_directory(&raw, &home)?;
            let target_text = target_path
                .to_str()
                .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?;
            let target_lossless = LosslessString::from(target_text);
            let state = core.state.clone();
            let check_path = target_path.clone();
            spawn_blocking(move || -> Result<(), Failure> {
                crate::session_placement::bound(&state, &target_lossless).map_err(|_| {
                    target::error(12, "Directory is inside protected runtime state")
                })?;
                match fs::metadata(&check_path) {
                    Ok(meta) if meta.is_dir() => Ok(()),
                    Ok(_) => Err(target::error(1, "The selected path is not a directory")),
                    Err(err) if err.kind() == io::ErrorKind::NotFound && create => {
                        fs::create_dir_all(&check_path).map_err(fs_failure)
                    }
                    Err(err) => Err(fs_failure(err)),
                }
            })
            .await
            .map_err(|_| target::error(10, "Directory validation worker failed"))??;
            target_path
        }
        _ => {
            return Err(target::error(
                1,
                "Provide either directory or parent and name",
            ));
        }
    };

    let dir_lossless = LosslessString::from(
        directory
            .to_str()
            .ok_or_else(|| target::error(1, "Directory path is not valid UTF-8"))?,
    );
    let services = core
        .locations
        .location_async(&dir_lossless, None)
        .await
        .map_err(|_| target::error(10, "Directory could not be opened as a workspace"))?;
    core.locations
        .record(&services.info, true)
        .await
        .map_err(|_| target::error(10, "Workspace could not be recorded"))?;

    let normalized_dir = workspace_view::normalize(services.info.directory.as_lossless())
        .unwrap_or_else(|| services.info.directory.as_lossless().clone());
    let view_id = workspace_view::view_id(
        services.info.project.id.as_lossless(),
        &normalized_dir,
        services
            .info
            .workspace_id
            .as_ref()
            .map(|id| id.as_lossless()),
    );
    let name = Path::new(convert::readable(&normalized_dir).as_str())
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(convert::text);

    Ok(v5::WorkspaceOpenResult {
        data: v5::WorkspaceOpenResultData {
            workspace: v5::ConnectorWorkspace {
                id: convert::wire(&view_id),
                project_id: convert::wire(services.info.project.id.as_lossless()),
                directory: convert::wire(&normalized_dir),
                workspace_id: services
                    .info
                    .workspace_id
                    .as_ref()
                    .map(|id| convert::wire(id.as_lossless())),
                name,
            },
        },
    })
}
