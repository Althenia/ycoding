use super::{
    file::{check_public_path, video_root},
    target,
};
use crate::{
    Core, convert,
    dispatch::{Failure, Invocation},
};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use ycoding_core::exec::budgets::{AllocationLease, BudgetRegistry, CacheOwner};
use ycoding_core::platform::{git, worktree};
use ycoding_core::tools::builtin::video_gen;
use ycoding_core::ycoding_schema::{
    JsonObject, JsonValue, LosslessString, llm, parse_json, session, session_message,
};
use ycoding_core::ycoding_store::session::FileChange;
use ycoding_protocol::v5;

const MAX_READ_BYTES: u32 = 1_048_576;
const MAX_SAFE_SIZE: u64 = 9_007_199_254_740_991;
const MAX_LIST_LIMIT: u32 = 200;
const DEFAULT_LIST_LIMIT: u32 = 60;
const MAX_DIRECTORY_ENTRIES: usize = 8192;
const MAX_MANIFEST_BYTES: u64 = 512 * 1024;
const MAX_LEGACY_HISTORY_MESSAGES: usize = 128;
const SAMPLE_CHUNK: usize = 4096;
const FULL_HASH_MAX_BYTES: u64 = 512 * 1024;
const LARGE_FILE_SAMPLES: usize = 9;
const MANAGED_WORKTREES_PREFIX: &str = "~/.ycoding/data/worktrees/";
const WORKTREE_LIST_OUTPUT_LIMIT: usize = 1024 * 1024;

#[derive(Debug)]
struct TaskArtifactManifest {
    owner_session_id: String,
    shared_with: Vec<String>,
    artifacts: Vec<ManifestArtifact>,
}

#[derive(Debug)]
struct ManifestArtifact {
    id: String,
    path: String,
    display_name: Option<String>,
    run_id: Option<String>,
    status: Option<String>,
    expires_at: Option<u64>,
    shared_with: Vec<String>,
    shared_with_parent: Option<bool>,
    report_entry: Option<String>,
}

#[derive(Clone, Debug)]
struct IndexedEntry {
    name: String,
    sort_name: String,
    is_dir: bool,
    kind: String,
    mime: String,
    size: u64,
    modified_ms: u64,
    revision: String,
    thumbnail: Option<bool>,
}

struct IndexedDirectory {
    _budget: AllocationLease<'static>,
    revision: String,
    report_entry: Option<String>,
    entries: Vec<IndexedEntry>,
}

enum TaskManifestLookup {
    Present(TaskArtifactManifest),
    Absent,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum LegacyRecordedOutput {
    File(String),
    Directory(String),
}

#[derive(Clone, Debug)]
enum LegacyScope {
    Unrestricted,
    ExactFile,
    FilteredTree {
        allowed_files: HashSet<PathBuf>,
        allowed_dirs: HashSet<PathBuf>,
    },
}

impl LegacyScope {
    fn allows_file(&self, rel: &Path) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::ExactFile => rel.as_os_str().is_empty(),
            Self::FilteredTree {
                allowed_files,
                allowed_dirs,
            } => {
                !rel.as_os_str().is_empty()
                    && (allowed_files.contains(rel)
                        || allowed_dirs
                            .iter()
                            .any(|dir| rel == dir || rel.starts_with(dir)))
            }
        }
    }

    fn allows_dir(&self, rel: &Path) -> bool {
        match self {
            Self::Unrestricted => true,
            Self::ExactFile => false,
            Self::FilteredTree {
                allowed_files,
                allowed_dirs,
            } => {
                if rel.as_os_str().is_empty() {
                    return true;
                }
                allowed_dirs
                    .iter()
                    .any(|dir| rel == dir || rel.starts_with(dir) || dir.starts_with(rel))
                    || allowed_files
                        .iter()
                        .any(|file| file.starts_with(rel) && file != rel)
            }
        }
    }

    fn for_subpath(&self, rel: &Path) -> Option<Self> {
        if rel.as_os_str().is_empty() {
            return Some(self.clone());
        }
        match self {
            Self::Unrestricted => Some(Self::Unrestricted),
            Self::ExactFile => None,
            Self::FilteredTree {
                allowed_files,
                allowed_dirs,
            } => {
                if allowed_dirs
                    .iter()
                    .any(|dir| rel == dir || rel.starts_with(dir))
                {
                    return Some(Self::Unrestricted);
                }
                if allowed_files.contains(rel) {
                    return Some(Self::ExactFile);
                }
                let sub_files: HashSet<PathBuf> = allowed_files
                    .iter()
                    .filter_map(|file| file.strip_prefix(rel).ok())
                    .filter(|rest| !rest.as_os_str().is_empty())
                    .map(Path::to_path_buf)
                    .collect();
                let sub_dirs: HashSet<PathBuf> = allowed_dirs
                    .iter()
                    .filter_map(|dir| dir.strip_prefix(rel).ok())
                    .filter(|rest| !rest.as_os_str().is_empty())
                    .map(Path::to_path_buf)
                    .collect();
                if sub_files.is_empty() && sub_dirs.is_empty() {
                    None
                } else {
                    Some(Self::FilteredTree {
                        allowed_files: sub_files,
                        allowed_dirs: sub_dirs,
                    })
                }
            }
        }
    }
}

struct ListQuery<'a> {
    raw_path: Option<&'a str>,
    artifact_id: Option<&'a str>,
    subpath: Option<&'a str>,
    filter: Option<&'a str>,
    kind: Option<&'a str>,
    cursor: Option<&'a str>,
    limit: u32,
}

#[derive(Clone)]
struct ArtifactContext {
    session_id: String,
    session_dir: PathBuf,
    tasks_root: Option<PathBuf>,
    worktrees_root: Option<PathBuf>,
    os_home: Option<PathBuf>,
    authorized_child_owners: HashSet<String>,
    recorded_task_owners: HashSet<String>,
    legacy_recorded_outputs: Vec<LegacyRecordedOutput>,
    core: Option<(Core, LosslessString)>,
    outside: Option<PathBuf>,
}

impl ArtifactContext {
    fn video_root(&self) -> Option<PathBuf> {
        self.core.as_ref().and_then(|(core, _)| video_root(core))
    }

    fn check_path(&self, directory: &Path, relative: &Path) -> Result<(), Failure> {
        check_public_path(self.video_root().as_deref(), &directory.join(relative))
            .map_err(map_io_error)
    }
}

#[derive(Clone, Debug)]
struct ResolvedTarget {
    artifact_id: String,
    owner_session_id: String,
    run_id: Option<String>,
    display_name: String,
    resolved_path: String,
    root_dir: PathBuf,
    relative_path: PathBuf,
    is_task_artifact: bool,
    manifest_status: Option<String>,
    manifest_report_entry: Option<String>,
    expired: bool,
    legacy_scope: LegacyScope,
}

pub async fn resolve(
    invocation: Invocation,
    request: v5::SessionArtifactResolveRequest,
) -> Result<v5::SessionArtifactResolveResult, Failure> {
    let params = request.params;
    let owner = invocation.session(&params.session_id)?;
    let path = params.path.as_ref().map(lossless_utf8).transpose()?;
    let artifact_id = params.artifact_id.as_ref().map(lossless_utf8).transpose()?;
    let subpath = params.subpath.as_ref().map(lossless_utf8).transpose()?;
    if let Some(id) = artifact_id.as_deref().filter(|id| id.starts_with("video:")) {
        if path.is_some() || subpath.is_some() {
            return Err(target::error(1, "Video artifacts do not accept paths"));
        }
        let asset = video_artifact(&invocation, id, None).await?;
        let (name, kind) = match asset.mime {
            "video/mp4" => ("Generated video.mp4", "video"),
            "image/jpeg" => ("Video poster.jpg", "image"),
            "application/json" => ("Video status.json", "json"),
            _ => return Err(target::error(7, "Video artifact not found")),
        };
        let mut actions = vec![wire_string("preview")];
        if kind != "json" {
            actions.push(wire_string("download"));
        }
        return Ok(v5::SessionArtifactResolveResult {
            artifact_id: wire_string(id),
            owner_session_id: convert::wire(owner.as_lossless()),
            run_id: None,
            display_name: wire_string(name),
            resolved_path: wire_string(id),
            kind: wire_string(kind),
            mime: wire_string(asset.mime),
            size: asset.size,
            modified_ms: asset.modified_ms,
            revision: wire_string(asset.revision),
            status: wire_string("ready"),
            report_entry: None,
            entry_count: None,
            actions,
        });
    }
    if path.is_none() && artifact_id.is_none() {
        return Err(target::error(1, "Artifact path or artifactID is required"));
    }
    let context = load_context(&invocation, path.as_deref(), artifact_id.as_deref()).await?;
    ycoding_core::exec::spawn_read_blocking(move || {
        resolve_blocking(
            &context,
            path.as_deref(),
            artifact_id.as_deref(),
            subpath.as_deref(),
        )
    })
    .await
    .map_err(|_| target::error(10, "Artifact resolve worker failed"))?
}

pub async fn list(
    invocation: Invocation,
    request: v5::SessionArtifactListRequest,
) -> Result<v5::SessionArtifactListResult, Failure> {
    let params = request.params;
    invocation.session(&params.session_id)?;
    let path = params.path.as_ref().map(lossless_utf8).transpose()?;
    let artifact_id = params.artifact_id.as_ref().map(lossless_utf8).transpose()?;
    let subpath = params.subpath.as_ref().map(lossless_utf8).transpose()?;
    let filter = params.filter.as_ref().map(lossless_utf8).transpose()?;
    let kind = params.kind.as_ref().map(lossless_utf8).transpose()?;
    let cursor = params.cursor.as_ref().map(lossless_utf8).transpose()?;
    let limit = params
        .limit
        .unwrap_or(DEFAULT_LIST_LIMIT)
        .clamp(1, MAX_LIST_LIMIT);
    if path.is_none() && artifact_id.is_none() {
        return Err(target::error(1, "Artifact path or artifactID is required"));
    }
    let context = load_context(&invocation, path.as_deref(), artifact_id.as_deref()).await?;
    ycoding_core::exec::spawn_read_blocking(move || {
        list_blocking(
            &context,
            ListQuery {
                raw_path: path.as_deref(),
                artifact_id: artifact_id.as_deref(),
                subpath: subpath.as_deref(),
                filter: filter.as_deref(),
                kind: kind.as_deref(),
                cursor: cursor.as_deref(),
                limit,
            },
        )
    })
    .await
    .map_err(|_| target::error(10, "Artifact list worker failed"))?
}

pub async fn read(
    invocation: Invocation,
    request: v5::SessionArtifactReadRequest,
) -> Result<v5::SessionArtifactReadResult, Failure> {
    let params = request.params;
    invocation.session(&params.session_id)?;
    if params.offset > MAX_SAFE_SIZE {
        return Err(target::error(2, "Invalid artifact offset"));
    }
    if params.length > MAX_READ_BYTES {
        return Err(target::error(2, "Artifact read exceeds 1 MiB"));
    }
    let path = lossless_utf8(&params.path)?;
    let resource = params.resource.as_ref().map(lossless_utf8).transpose()?;
    let artifact_id = params.artifact_id.as_ref().map(lossless_utf8).transpose()?;
    let expected_revision = params
        .expected_revision
        .as_ref()
        .map(lossless_utf8)
        .transpose()?;
    if let Some(id) = artifact_id.as_deref().filter(|id| id.starts_with("video:")) {
        if path != id || resource.is_some() {
            return Err(target::error(1, "Invalid video artifact reference"));
        }
        let revision = expected_revision
            .ok_or_else(|| target::error(1, "Video artifact revision required"))?;
        let asset = video_artifact(
            &invocation,
            id,
            Some((revision, params.offset, params.length)),
        )
        .await?;
        return Ok(v5::SessionArtifactReadResult {
            data: asset.bytes,
            size: asset.size,
            revision: Some(wire_string(asset.revision)),
            mime: Some(wire_string(asset.mime)),
        });
    }
    let context = load_context(&invocation, Some(&path), artifact_id.as_deref()).await?;
    ycoding_core::exec::spawn_read_blocking(move || {
        read_blocking(
            &context,
            &path,
            resource.as_deref(),
            artifact_id.as_deref(),
            expected_revision.as_deref(),
            params.offset,
            params.length,
        )
    })
    .await
    .map_err(|_| target::error(10, "Artifact read worker failed"))?
}

async fn video_artifact(
    invocation: &Invocation,
    id: &str,
    range: Option<(String, u64, u32)>,
) -> Result<video_gen::Artifact, Failure> {
    let owner = target::session_recorded_async(invocation).await?.id;
    let core = invocation.core()?;
    let sessions = core.sessions.clone();
    let data = core.roots.as_ref().map(|roots| roots.data.clone());
    let id = id.to_owned();
    ycoding_core::exec::spawn_read_blocking(move || {
        let owner = owner
            .as_lossless()
            .as_str()
            .ok_or_else(|| target::error(1, "Invalid Session ID"))?;
        let range = range
            .as_ref()
            .map(|(pin, offset, length)| (pin.as_str(), *offset, *length));
        let _budget = range
            .map(|(_, _, length)| reserve_read(u64::from(length)))
            .transpose()?;
        video_gen::artifact(&sessions, data.as_deref(), owner, &id, range).map_err(
            |code| match code {
                "invalid_handle" => target::error(1, "Invalid video artifact reference"),
                "invalid_range" => target::error(1, "Invalid video artifact range"),
                "stale_revision" => revision_changed(),
                _ => target::error(7, "Video artifact not found"),
            },
        )
    })
    .await
    .map_err(|_| target::error(10, "Video artifact worker failed"))?
}

fn lossless_utf8(value: &v5::LosslessString) -> Result<String, Failure> {
    convert::domain(value)?
        .to_utf8()
        .map_err(|_| target::error(1, "Invalid artifact path"))
}

fn wire_string(value: impl Into<String>) -> v5::LosslessString {
    convert::wire(&LosslessString::from(value.into()))
}

async fn load_context(
    invocation: &Invocation,
    raw_path: Option<&str>,
    artifact_id: Option<&str>,
) -> Result<ArtifactContext, Failure> {
    if raw_path.is_some_and(|path| path.starts_with("video:"))
        || artifact_id.is_some_and(|id| id.starts_with("video:"))
    {
        return Err(target::error(1, "Video artifacts are not filesystem paths"));
    }
    let Some(v5::scope::Target::Session(id)) = &invocation.scope.target else {
        return Err(target::error(4, "Session scope required"));
    };
    let core = invocation.core()?;
    let session_id =
        session::Id::new(id.as_str()).map_err(|_| target::error(1, "Invalid Session ID"))?;
    let entry = core
        .sessions
        .get_cached_async(&session_id)
        .await
        .map_err(|_| target::error(10, "Session lifecycle unavailable"))?
        .ok_or_else(|| target::error(5, "Session is deleted"))?;
    let info = entry.info.clone();
    let core_clone = core.clone();
    let project_id = info.project_id.clone();
    let recorded = ycoding_core::exec::spawn_read_blocking(move || {
        core_clone
            .sessions
            .project_recorded(project_id.as_lossless())
    })
    .await
    .map_err(|_| target::error(10, "Session placement check failed"))?
    .map_err(|_| target::error(10, "Project inventory unavailable"))?;
    if !recorded {
        return Err(target::error(5, "Recorded Project is unavailable"));
    }
    let directory = info
        .location
        .directory
        .as_lossless()
        .to_utf8()
        .map_err(|_| target::error(1, "Invalid Session directory"))?;
    let tasks_root = core.roots.as_ref().map(|roots| roots.data.join("tasks"));
    let worktrees_root = core
        .roots
        .as_ref()
        .map(|roots| roots.data.join("worktrees"));
    let os_home = core.roots.as_ref().map(|roots| roots.os_home.clone());
    let mut context = ArtifactContext {
        session_id: id.clone(),
        session_dir: PathBuf::from(directory),
        tasks_root,
        worktrees_root,
        os_home,
        authorized_child_owners: HashSet::new(),
        recorded_task_owners: HashSet::new(),
        legacy_recorded_outputs: Vec::new(),
        core: Some((core.clone(), info.project_id.as_lossless().clone())),
        outside: None,
    };
    if let Some(candidate) = outside_candidate(&context, raw_path, artifact_id)? {
        let requested = candidate.clone();
        let video = context.video_root();
        let (path, is_dir) = ycoding_core::exec::spawn_read_blocking(move || {
            let path = std::fs::canonicalize(&candidate)?;
            check_public_path(video.as_deref(), &path)?;
            let is_dir = std::fs::metadata(&path)?.is_dir();
            Ok::<_, io::Error>((path, is_dir))
        })
        .await
        .map_err(|_| target::error(10, "Artifact resolve worker failed"))?
        .map_err(map_io_error)?;
        let name = path
            .file_name()
            .ok_or_else(|| target::error(12, "Artifact path is not allowed"))?;
        if has_own_rules(&context, &path) {
            return Err(target::error(12, "Artifact path is not allowed"));
        }
        reject_forbidden_control_files(Path::new(name))?;
        let containing = |path: &Path| {
            if is_dir {
                Ok(path.to_path_buf())
            } else {
                path.parent()
                    .map(Path::to_path_buf)
                    .ok_or_else(|| target::error(12, "Artifact path is not allowed"))
            }
        };
        target::authorize_outside_read(
            invocation,
            &session_id,
            info.agent.clone(),
            &path,
            &containing(&path)?,
            &containing(&requested)?,
        )
        .await?;
        context.outside = Some(path);
    }
    Ok(context)
}

fn outside_candidate(
    context: &ArtifactContext,
    raw_path: Option<&str>,
    artifact_id: Option<&str>,
) -> Result<Option<PathBuf>, Failure> {
    let raw = match (artifact_id, raw_path) {
        (Some(id), _) => match id.strip_prefix("outside:") {
            Some(path) => path,
            None => return Ok(None),
        },
        (None, Some(path)) => path,
        (None, None) => return Ok(None),
    };
    let cleaned = clean_input_path(raw)?;
    let path = match (cleaned.strip_prefix("~/"), context.os_home.as_ref()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(cleaned),
    };
    Ok((path.is_absolute()
        && !path.starts_with(&context.session_dir)
        && !has_own_rules(context, &path))
    .then_some(path))
}

fn has_own_rules(context: &ArtifactContext, path: &Path) -> bool {
    [&context.tasks_root, &context.worktrees_root]
        .into_iter()
        .flatten()
        .any(|root| path.starts_with(root))
}

fn outside_target(context: &ArtifactContext, path: &Path) -> Result<ResolvedTarget, Failure> {
    let not_allowed = || target::error(12, "Artifact path is not allowed");
    let name = path.file_name().ok_or_else(not_allowed)?;
    let display_name = name.to_string_lossy().into_owned();
    Ok(ResolvedTarget {
        artifact_id: format!("outside:{}", path.display()),
        owner_session_id: context.session_id.clone(),
        run_id: None,
        display_name,
        resolved_path: path.to_string_lossy().into_owned(),
        root_dir: path.parent().ok_or_else(not_allowed)?.to_path_buf(),
        relative_path: PathBuf::from(name),
        is_task_artifact: false,
        manifest_status: None,
        manifest_report_entry: None,
        expired: false,
        legacy_scope: LegacyScope::Unrestricted,
    })
}

fn is_recorded_task_owner(context: &ArtifactContext, owner: &str) -> Result<bool, Failure> {
    if owner == context.session_id || context.recorded_task_owners.contains(owner) {
        return Ok(true);
    }
    let Some((ref core, ref project_id)) = context.core else {
        return Ok(false);
    };
    let Ok(session_id) = session::Id::new(owner) else {
        return Ok(false);
    };
    let entry = core
        .sessions
        .get_cached(&session_id)
        .map_err(|_| target::error(10, "Session inventory unavailable"))?;
    Ok(entry.is_some_and(|record| record.info.project_id.as_lossless() == project_id))
}

fn resolve_blocking(
    context: &ArtifactContext,
    raw_path: Option<&str>,
    artifact_id: Option<&str>,
    subpath: Option<&str>,
) -> Result<v5::SessionArtifactResolveResult, Failure> {
    let target_ref = resolve_target(context, raw_path, artifact_id)?;
    let now = now_ms();

    if target_ref.expired {
        return Ok(v5::SessionArtifactResolveResult {
            artifact_id: wire_string(target_ref.artifact_id),
            owner_session_id: wire_string(target_ref.owner_session_id),
            run_id: target_ref.run_id.map(wire_string),
            display_name: wire_string(target_ref.display_name),
            resolved_path: wire_string(target_ref.resolved_path),
            kind: wire_string("expired"),
            mime: wire_string("application/octet-stream"),
            size: 0,
            modified_ms: now,
            revision: wire_string("expired"),
            status: wire_string("expired"),
            report_entry: None,
            entry_count: None,
            actions: Vec::new(),
        });
    }

    let normalized_subpath = normalize_subpath(subpath)?;
    let subpath_rel = if normalized_subpath.is_empty() {
        PathBuf::new()
    } else {
        PathBuf::from(&normalized_subpath)
    };
    let scoped = target_ref
        .legacy_scope
        .for_subpath(&subpath_rel)
        .ok_or_else(|| target::error(12, "Artifact path is not allowed"))?;
    let full_relative = if subpath_rel.as_os_str().is_empty() {
        target_ref.relative_path.clone()
    } else {
        target_ref.relative_path.join(&subpath_rel)
    };
    if target_ref.is_task_artifact {
        reject_private_task_path(&full_relative)?;
    }
    context.check_path(&target_ref.root_dir, &full_relative)?;
    let opened = match open_file_or_dir(&target_ref.root_dir, &full_relative) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if target_ref.manifest_status.as_deref() == Some("generating") {
                return Ok(v5::SessionArtifactResolveResult {
                    artifact_id: wire_string(target_ref.artifact_id),
                    owner_session_id: wire_string(target_ref.owner_session_id),
                    run_id: target_ref.run_id.map(wire_string),
                    display_name: wire_string(target_ref.display_name),
                    resolved_path: wire_string(target_ref.resolved_path),
                    kind: wire_string("directory"),
                    mime: wire_string("inode/directory"),
                    size: 0,
                    modified_ms: now,
                    revision: wire_string("generating"),
                    status: wire_string("generating"),
                    report_entry: None,
                    entry_count: Some(0),
                    actions: vec![wire_string("browse")],
                });
            }
            return Err(target::error(7, "Artifact not found"));
        }
        Err(error) => return Err(map_io_error(error)),
    };

    let metadata = opened.metadata().map_err(map_io_error)?;
    let modified_ms = metadata_modified_ms(&metadata);

    if metadata.is_dir() {
        if !scoped.allows_dir(Path::new("")) {
            return Err(target::error(12, "Artifact path is not allowed"));
        }
        let indexed = index_directory(
            &target_ref.root_dir,
            &full_relative,
            &metadata,
            context.video_root().as_deref(),
            target_ref.is_task_artifact,
            if normalized_subpath.is_empty() {
                target_ref.manifest_report_entry.as_deref()
            } else {
                None
            },
            &scoped,
        )
        .map_err(map_io_error)?;
        let mut actions = vec![wire_string("browse")];
        if indexed.report_entry.is_some() {
            actions.insert(0, wire_string("preview"));
        }
        let status = target_ref
            .manifest_status
            .unwrap_or_else(|| "ready".to_owned());
        let display_name = subpath
            .and_then(|value| Path::new(value).file_name())
            .and_then(|name| name.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or(target_ref.display_name);
        return Ok(v5::SessionArtifactResolveResult {
            artifact_id: wire_string(target_ref.artifact_id),
            owner_session_id: wire_string(target_ref.owner_session_id),
            run_id: target_ref.run_id.map(wire_string),
            display_name: wire_string(display_name),
            resolved_path: wire_string(target_ref.resolved_path),
            kind: wire_string("directory"),
            mime: wire_string("inode/directory"),
            size: 0,
            modified_ms,
            revision: wire_string(indexed.revision.clone()),
            status: wire_string(status),
            report_entry: indexed.report_entry.clone().map(wire_string),
            entry_count: Some(indexed.entries.len().min(1_000_000) as u32),
            actions,
        });
    }

    if !metadata.is_file() {
        return Err(target::error(
            12,
            "Artifact path is not a regular file or directory",
        ));
    }
    if !scoped.allows_file(Path::new("")) {
        return Err(target::error(12, "Artifact path is not allowed"));
    }

    let size = metadata.len();
    if size > MAX_SAFE_SIZE {
        return Err(target::error(
            2,
            "Artifact size exceeds the supported range",
        ));
    }
    let (revision, mime) =
        inspect_open_file(&opened, &full_relative, &metadata).map_err(map_io_error)?;
    let kind = classify_kind(&full_relative, &mime);
    let mut actions = Vec::new();
    if is_previewable_kind(kind) {
        actions.push(wire_string("preview"));
    }
    actions.push(wire_string("download"));
    let display_name = full_relative
        .file_name()
        .and_then(|name| name.to_str())
        .map(ToOwned::to_owned)
        .unwrap_or(target_ref.display_name);
    let status = target_ref
        .manifest_status
        .unwrap_or_else(|| "ready".to_owned());

    Ok(v5::SessionArtifactResolveResult {
        artifact_id: wire_string(target_ref.artifact_id),
        owner_session_id: wire_string(target_ref.owner_session_id),
        run_id: target_ref.run_id.map(wire_string),
        display_name: wire_string(display_name),
        resolved_path: wire_string(target_ref.resolved_path),
        kind: wire_string(kind),
        mime: wire_string(mime),
        size,
        modified_ms,
        revision: wire_string(revision),
        status: wire_string(status),
        report_entry: None,
        entry_count: None,
        actions,
    })
}

fn list_blocking(
    context: &ArtifactContext,
    query: ListQuery<'_>,
) -> Result<v5::SessionArtifactListResult, Failure> {
    let target_ref = resolve_target(context, query.raw_path, query.artifact_id)?;
    if target_ref.expired {
        return Err(target::error(12, "Artifact grant expired"));
    }
    let normalized_subpath = normalize_subpath(query.subpath)?;
    let subpath_rel = if normalized_subpath.is_empty() {
        PathBuf::new()
    } else {
        PathBuf::from(&normalized_subpath)
    };
    let scoped = target_ref
        .legacy_scope
        .for_subpath(&subpath_rel)
        .ok_or_else(|| target::error(12, "Artifact path is not allowed"))?;
    if !scoped.allows_dir(Path::new("")) {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    let full_relative = if subpath_rel.as_os_str().is_empty() {
        target_ref.relative_path.clone()
    } else {
        target_ref.relative_path.join(&subpath_rel)
    };
    if target_ref.is_task_artifact {
        reject_private_task_path(&full_relative)?;
    }
    context.check_path(&target_ref.root_dir, &full_relative)?;
    let opened = open_file_or_dir(&target_ref.root_dir, &full_relative).map_err(map_io_error)?;
    let metadata = opened.metadata().map_err(map_io_error)?;
    if !metadata.is_dir() {
        return Err(target::error(1, "Artifact target is not a directory"));
    }
    let indexed = index_directory(
        &target_ref.root_dir,
        &full_relative,
        &metadata,
        context.video_root().as_deref(),
        target_ref.is_task_artifact,
        if normalized_subpath.is_empty() {
            target_ref.manifest_report_entry.as_deref()
        } else {
            None
        },
        &scoped,
    )
    .map_err(map_io_error)?;

    let filter_lower = query
        .filter
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_lowercase);
    let kind_filter = query
        .kind
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("all"))
        .map(str::to_lowercase);

    let filtered: Vec<&IndexedEntry> = indexed
        .entries
        .iter()
        .filter(|entry| {
            if let Some(ref wanted_kind) = kind_filter {
                let matches = match wanted_kind.as_str() {
                    "media" => matches!(entry.kind.as_str(), "video" | "audio" | "image"),
                    other => entry.kind.eq_ignore_ascii_case(other),
                };
                if !matches {
                    return false;
                }
            }
            if let Some(ref text_filter) = filter_lower
                && !entry.sort_name.contains(text_filter)
            {
                return false;
            }
            true
        })
        .collect();

    let total_count = filtered.len().min(1_000_000) as u32;
    let start_index = match query.cursor {
        None => 0,
        Some(raw) => {
            let (cursor_is_dir, cursor_name) = parse_cursor(raw)?;
            let cursor_sort_name = cursor_name.to_lowercase();
            filtered.partition_point(|entry| {
                (!entry.is_dir, entry.sort_name.as_str(), entry.name.as_str())
                    <= (
                        !cursor_is_dir,
                        cursor_sort_name.as_str(),
                        cursor_name.as_str(),
                    )
            })
        }
    };

    let page_len = query.limit as usize;
    let slice_end = (start_index + page_len).min(filtered.len());
    let page = &filtered[start_index..slice_end];
    let next_cursor = if slice_end < filtered.len() {
        page.last().map(|entry| {
            wire_string(format!(
                "v1:{}:{}",
                if entry.is_dir { "d" } else { "f" },
                entry.name
            ))
        })
    } else {
        None
    };

    let prefix = if normalized_subpath.is_empty() {
        String::new()
    } else {
        format!("{normalized_subpath}/")
    };
    let items = page
        .iter()
        .map(|entry| v5::ConnectorArtifactEntry {
            path: wire_string(format!("{prefix}{}", entry.name)),
            name: wire_string(entry.name.clone()),
            kind: wire_string(entry.kind.clone()),
            mime: wire_string(entry.mime.clone()),
            size: entry.size,
            modified_ms: entry.modified_ms,
            revision: wire_string(entry.revision.clone()),
            thumbnail: entry.thumbnail,
        })
        .collect();

    Ok(v5::SessionArtifactListResult {
        artifact_id: wire_string(target_ref.artifact_id),
        revision: wire_string(indexed.revision.clone()),
        subpath: wire_string(normalized_subpath),
        total_count,
        items,
        next_cursor,
        report_entry: indexed.report_entry.clone().map(wire_string),
    })
}

fn read_blocking(
    context: &ArtifactContext,
    raw_path: &str,
    resource: Option<&str>,
    artifact_id: Option<&str>,
    expected_revision: Option<&str>,
    offset: u64,
    length: u32,
) -> Result<v5::SessionArtifactReadResult, Failure> {
    let target = resolve_target(context, Some(raw_path), artifact_id)?;
    if target.expired {
        return Err(target::error(12, "Artifact grant expired"));
    }
    context.check_path(&target.root_dir, &target.relative_path)?;
    let root = open_file_or_dir(&target.root_dir, &target.relative_path).map_err(map_io_error)?;
    if root.metadata().map_err(map_io_error)?.is_dir() {
        let member = resource.unwrap_or(raw_path);
        if member.starts_with('/') || member.is_empty() || member == "." {
            return Err(target::error(1, "Artifact file path is required"));
        }
        let relative = parse_safe_relative(&normalize_subpath(Some(member))?)?;
        reject_forbidden_control_files(&relative)?;
        if target.is_task_artifact {
            reject_private_task_path(&relative)?;
        }
        if !target.legacy_scope.allows_file(&relative) {
            return Err(target::error(12, "Artifact path is not allowed"));
        }
        context.check_path(&target.root_dir, &target.relative_path.join(&relative))?;
        let file = open_relative(&root, &relative).map_err(map_io_error)?;
        return read_range_with_revision(file, &relative, expected_revision, offset, length);
    }
    let Some(resource) = resource else {
        if !target.legacy_scope.allows_file(Path::new("")) {
            return Err(target::error(12, "Artifact path is not allowed"));
        }
        return read_range_with_revision(
            root,
            &target.relative_path,
            expected_revision,
            offset,
            length,
        );
    };
    let resource_path = parse_safe_relative(resource)?;
    let sibling = target
        .relative_path
        .parent()
        .ok_or_else(|| target::error(12, "Invalid report entry"))?
        .join(&resource_path);
    context.check_path(&target.root_dir, &sibling)?;
    if target.is_task_artifact {
        reject_private_task_path(&resource_path)?;
        let owner_relative = sibling
            .strip_prefix(&target.owner_session_id)
            .map_err(|_| target::error(12, "Invalid report entry"))?;
        let companion = resolve_task_path(context, &target.owner_session_id, owner_relative)?;
        if companion.expired || !companion.legacy_scope.allows_file(Path::new("")) {
            return Err(target::error(12, "Artifact grant expired"));
        }
    }
    let file = open_report_resource(
        &target.root_dir,
        &target.relative_path,
        resource,
        target.is_task_artifact,
    )
    .map_err(map_io_error)?;
    read_range_with_revision(file, &resource_path, expected_revision, offset, length)
}

fn revision_changed() -> Failure {
    target::error(1, "Artifact revision changed. Refresh the preview.")
}

fn reserve_read(bytes: u64) -> Result<AllocationLease<'static>, Failure> {
    BudgetRegistry::global()
        .try_reserve(CacheOwner::EventAndQueueBuffers, bytes, bytes, false)
        .map_err(|_| target::error(10, "Artifact read capacity exhausted"))
}

fn read_range_with_revision(
    mut file: File,
    path: &Path,
    expected_revision: Option<&str>,
    offset: u64,
    length: u32,
) -> Result<v5::SessionArtifactReadResult, Failure> {
    let metadata = file.metadata().map_err(map_io_error)?;
    if !metadata.is_file() {
        return Err(target::error(1, "Artifact is not a regular file"));
    }
    let size = metadata.len();
    if size > MAX_SAFE_SIZE {
        return Err(target::error(
            2,
            "Artifact size exceeds the supported range",
        ));
    }
    let (revision, mime) = inspect_open_file(&file, path, &metadata).map_err(map_io_error)?;
    if let Some(expected) = expected_revision
        && expected != revision
    {
        return Err(revision_changed());
    }
    let bounded = u64::from(length).min(size.saturating_sub(offset));
    let _budget = reserve_read(bounded)?;
    let mut data = vec![0; bounded as usize];
    if bounded != 0 {
        file.seek(SeekFrom::Start(offset)).map_err(map_io_error)?;
        file.read_exact(&mut data).map_err(map_io_error)?;
    }
    let after = file.metadata().map_err(map_io_error)?;
    let (after_revision, _) = compute_file_revision(&file, &after).map_err(map_io_error)?;
    if data.len() as u64 != bounded || revision != after_revision {
        return Err(revision_changed());
    }
    Ok(v5::SessionArtifactReadResult {
        data,
        size,
        revision: Some(wire_string(revision)),
        mime: Some(wire_string(mime)),
    })
}

fn resolve_target(
    context: &ArtifactContext,
    raw_path: Option<&str>,
    artifact_id: Option<&str>,
) -> Result<ResolvedTarget, Failure> {
    if let Some(path) = &context.outside {
        return outside_target(context, path);
    }
    if let Some(id) = artifact_id {
        return resolve_by_id(context, id);
    }
    let raw = raw_path.ok_or_else(|| target::error(1, "Artifact path is required"))?;
    resolve_by_path(context, raw)
}

fn resolve_by_id(context: &ArtifactContext, artifact_id: &str) -> Result<ResolvedTarget, Failure> {
    if let Some(rest) = artifact_id.strip_prefix("task:") {
        let (owner, entry_id) = rest
            .split_once(':')
            .ok_or_else(|| target::error(1, "Invalid artifactID"))?;
        validate_single_segment(owner)?;
        validate_single_segment(entry_id)?;
        return resolve_task_manifest_entry(context, owner, entry_id);
    }
    if let Some(rest) = artifact_id.strip_prefix("task-path:") {
        let (owner, rel) = rest
            .split_once(':')
            .ok_or_else(|| target::error(1, "Invalid artifactID"))?;
        validate_single_segment(owner)?;
        let relative = if rel.is_empty() {
            PathBuf::new()
        } else {
            parse_safe_relative(rel)?
        };
        return resolve_task_path(context, owner, &relative);
    }
    if let Some(rest) = artifact_id.strip_prefix("session:") {
        let (owner, rel) = rest
            .split_once(':')
            .ok_or_else(|| target::error(1, "Invalid artifactID"))?;
        if owner != context.session_id {
            return Err(target::error(12, "Artifact path is not allowed"));
        }
        let relative = parse_safe_relative(rel)?;
        return resolve_session_relative(context, relative);
    }
    if let Some(mesh_id) = artifact_id.strip_prefix("mesh:") {
        return resolve_mesh(context, mesh_id);
    }
    if let Some(rest) = artifact_id.strip_prefix("worktree:") {
        let (name, rel) = rest
            .split_once(':')
            .ok_or_else(|| target::error(1, "Invalid artifactID"))?;
        validate_single_segment(name)?;
        let relative = parse_safe_relative(rel)?;
        let root = own_managed_worktree(context, None, name)
            .ok_or_else(|| target::error(12, "Artifact path is not allowed"))?;
        return managed_worktree_target(context, name, root, relative);
    }
    Err(target::error(1, "Invalid artifactID"))
}

fn resolve_mesh(context: &ArtifactContext, mesh_id: &str) -> Result<ResolvedTarget, Failure> {
    let valid = !mesh_id.is_empty()
        && mesh_id.len() <= 128
        && mesh_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    if !valid {
        return Err(target::error(1, "Invalid artifactID"));
    }
    if let Some(tasks_root) = &context.tasks_root
        && matches!(
            read_task_manifest(tasks_root, &context.session_id)?,
            TaskManifestLookup::Absent
        )
    {
        return Err(target::error(7, "Artifact not found"));
    }
    let target = resolve_task_manifest_entry(context, &context.session_id, mesh_id)?;
    let is_stl = target
        .relative_path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("stl"));
    if !is_stl {
        return Err(target::error(12, "Artifact is not a mesh"));
    }
    Ok(target)
}

fn resolve_by_path(context: &ArtifactContext, raw: &str) -> Result<ResolvedTarget, Failure> {
    let cleaned = clean_input_path(raw)?;
    if cleaned.is_empty() {
        return Err(target::error(1, "Invalid artifact path"));
    }

    if let Some((owner, relative)) = match_task_path(context, &cleaned) {
        return resolve_task_path(context, &owner, &relative);
    }

    if let Some(target) = match_managed_worktree_path(context, &cleaned)? {
        return Ok(target);
    }

    if let Some(relative) = match_session_path(context, &cleaned)? {
        return resolve_session_relative(context, relative);
    }

    Err(target::error(12, "Artifact path is not allowed"))
}

fn match_managed_worktree_path(
    context: &ArtifactContext,
    cleaned: &str,
) -> Result<Option<ResolvedTarget>, Failure> {
    let not_allowed = || target::error(12, "Artifact path is not allowed");
    let Some(worktrees_root) = context.worktrees_root.as_ref() else {
        return Ok(None);
    };
    if let Some(rest) = managed_worktree_rest(worktrees_root, cleaned) {
        let in_worktrees = parse_safe_relative(&rest)?;
        let mut parts = in_worktrees.components();
        let (Some(Component::Normal(key)), Some(Component::Normal(name))) =
            (parts.next(), parts.next())
        else {
            return Err(not_allowed());
        };
        let name = name.to_str().ok_or_else(not_allowed)?;
        let root = own_managed_worktree(context, Some(key.to_str().ok_or_else(not_allowed)?), name)
            .ok_or_else(not_allowed)?;
        return managed_worktree_target(context, name, root, parts.as_path().to_path_buf())
            .map(Some);
    }
    if cleaned.starts_with('~') || Path::new(cleaned).is_absolute() {
        return Ok(None);
    }
    let Ok(relative) = parse_safe_relative(cleaned) else {
        return Ok(None);
    };
    let Some(Component::Normal(first)) = relative.components().next() else {
        return Ok(None);
    };
    let Some(name) = first.to_str() else {
        return Ok(None);
    };
    if std::fs::symlink_metadata(context.session_dir.join(name)).is_ok() {
        return Ok(None);
    }
    let Some(root) = own_managed_worktree(context, None, name) else {
        return Ok(None);
    };
    let inside = relative.strip_prefix(name).map_err(|_| not_allowed())?;
    managed_worktree_target(context, name, root, inside.to_path_buf()).map(Some)
}

fn managed_worktree_rest(worktrees_root: &Path, cleaned: &str) -> Option<String> {
    if let Some(rest) = cleaned.strip_prefix(MANAGED_WORKTREES_PREFIX) {
        return Some(rest.to_owned());
    }
    let candidate = Path::new(cleaned);
    [
        Some(worktrees_root.to_path_buf()),
        std::fs::canonicalize(worktrees_root).ok(),
    ]
    .into_iter()
    .flatten()
    .find_map(|root| {
        candidate
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .map(ToOwned::to_owned)
    })
}

fn own_managed_worktree(
    context: &ArtifactContext,
    key: Option<&str>,
    name: &str,
) -> Option<PathBuf> {
    let worktrees_root = context.worktrees_root.as_ref()?;
    if !worktree::valid_name(name) {
        return None;
    }
    let service = git::Service::new(WORKTREE_LIST_OUTPUT_LIMIT);
    let repository = service.discover(&context.session_dir).ok()??;
    let own_key = worktree::repository_key(&repository, "artifact", &context.session_dir).ok()?;
    if key.is_some_and(|key| key != own_key) {
        return None;
    }
    let root = worktrees_root.join(&own_key).join(name);
    let canonical = std::fs::canonicalize(&root).ok()?;
    worktree::list(&service, &repository)
        .ok()?
        .iter()
        .any(|entry| {
            !entry.main
                && std::fs::canonicalize(&entry.directory).is_ok_and(|path| path == canonical)
        })
        .then_some(root)
}

fn managed_worktree_target(
    context: &ArtifactContext,
    name: &str,
    root: PathBuf,
    relative: PathBuf,
) -> Result<ResolvedTarget, Failure> {
    reject_private_task_path(&relative)?;
    let rel_str = path_to_posix(&relative)?;
    let display_name = relative
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&rel_str)
        .to_owned();
    Ok(ResolvedTarget {
        artifact_id: format!("worktree:{name}:{rel_str}"),
        owner_session_id: context.session_id.clone(),
        run_id: None,
        display_name,
        resolved_path: root.join(&relative).to_string_lossy().into_owned(),
        root_dir: root,
        relative_path: relative,
        is_task_artifact: false,
        manifest_status: None,
        manifest_report_entry: None,
        expired: false,
        legacy_scope: LegacyScope::Unrestricted,
    })
}

fn resolve_session_relative(
    context: &ArtifactContext,
    relative: PathBuf,
) -> Result<ResolvedTarget, Failure> {
    reject_forbidden_control_files(&relative)?;
    let full = context.session_dir.join(&relative);
    if context
        .tasks_root
        .as_ref()
        .is_some_and(|tasks| full.starts_with(tasks) || tasks.starts_with(&full))
        || context.os_home.as_ref().is_some_and(|home| {
            let ycoding = home.join(".ycoding");
            full.starts_with(&ycoding) && !context.session_dir.starts_with(&ycoding)
        })
    {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    if !context.session_dir.is_dir() {
        return Err(target::error(5, "Session placement is unavailable"));
    }
    let rel_str = path_to_posix(&relative)?;
    let display_name = relative
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&rel_str)
        .to_owned();
    let resolved_path = context
        .session_dir
        .join(&relative)
        .to_string_lossy()
        .into_owned();
    Ok(ResolvedTarget {
        artifact_id: format!("session:{}:{rel_str}", context.session_id),
        owner_session_id: context.session_id.clone(),
        run_id: None,
        display_name,
        resolved_path,
        root_dir: context.session_dir.clone(),
        relative_path: relative,
        is_task_artifact: false,
        manifest_status: None,
        manifest_report_entry: None,
        expired: false,
        legacy_scope: LegacyScope::Unrestricted,
    })
}

fn resolve_task_manifest_entry(
    context: &ArtifactContext,
    task_dir_name: &str,
    entry_id: &str,
) -> Result<ResolvedTarget, Failure> {
    let tasks_root = context
        .tasks_root
        .as_ref()
        .ok_or_else(|| target::error(12, "Task artifacts are unavailable"))?;
    let TaskManifestLookup::Present(manifest) = read_task_manifest(tasks_root, task_dir_name)?
    else {
        return Err(target::error(12, "Artifact path is not allowed"));
    };
    verify_manifest_owner(context, task_dir_name, &manifest.owner_session_id)?;
    let owner = manifest.owner_session_id.as_str();
    let entry = manifest
        .artifacts
        .iter()
        .find(|item| item.id == entry_id)
        .ok_or_else(|| target::error(7, "Artifact not found"))?;
    authorize_manifest_entry(context, owner, &manifest.shared_with, entry)?;
    let entry_rel = parse_safe_relative(&entry.path)?;
    reject_private_task_path(&entry_rel)?;
    let task_rel = PathBuf::from(task_dir_name).join(&entry_rel);
    let expired = entry.expires_at.is_some_and(|ts| now_ms() >= ts)
        || entry.status.as_deref() == Some("expired");
    let display_name = entry
        .display_name
        .clone()
        .or_else(|| {
            entry_rel
                .file_name()
                .and_then(|name| name.to_str())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| entry.id.clone());
    let resolved_path = tasks_root.join(&task_rel).to_string_lossy().into_owned();
    Ok(ResolvedTarget {
        artifact_id: format!("task:{task_dir_name}:{}", entry.id),
        owner_session_id: owner.to_owned(),
        run_id: entry.run_id.clone().or_else(|| infer_run_id(&entry_rel)),
        display_name,
        resolved_path,
        root_dir: tasks_root.clone(),
        relative_path: task_rel,
        is_task_artifact: true,
        manifest_status: entry.status.clone(),
        manifest_report_entry: entry.report_entry.clone(),
        expired,
        legacy_scope: LegacyScope::Unrestricted,
    })
}

fn resolve_task_path(
    context: &ArtifactContext,
    task_dir_name: &str,
    relative_in_task: &Path,
) -> Result<ResolvedTarget, Failure> {
    let tasks_root = context
        .tasks_root
        .as_ref()
        .ok_or_else(|| target::error(12, "Task artifacts are unavailable"))?;
    validate_single_segment(task_dir_name)?;
    let own = task_dir_name == context.session_id;
    let root = relative_in_task.as_os_str().is_empty();
    if !root {
        reject_private_task_path(relative_in_task)?;
    } else if !own {
        return Err(target::error(12, "Artifact path is not allowed"));
    }

    let manifest = match read_task_manifest(tasks_root, task_dir_name)? {
        TaskManifestLookup::Present(manifest) => manifest,
        TaskManifestLookup::Absent => {
            if !own {
                return Err(target::error(12, "Artifact path is not allowed"));
            }
            return resolve_legacy_task_path(context, tasks_root, task_dir_name, relative_in_task);
        }
    };
    verify_manifest_owner(context, task_dir_name, &manifest.owner_session_id)?;
    let owner = manifest.owner_session_id.as_str();
    let matched = if root {
        None
    } else {
        match_manifest_entry(&manifest, relative_in_task)
    };
    let Some((entry, matched_subpath)) = matched else {
        if !own {
            return Err(target::error(12, "Artifact path is not allowed"));
        }
        let now = now_ms();
        let published: HashSet<PathBuf> = manifest
            .artifacts
            .iter()
            .filter(|entry| {
                entry.expires_at.is_none_or(|ts| now < ts)
                    && entry.status.as_deref() != Some("expired")
            })
            .filter_map(|entry| parse_safe_relative(&entry.path).ok())
            .collect();
        let scope = filtered_task_scope(relative_in_task, &HashSet::new(), &published)?;
        return task_directory_target(tasks_root, owner, relative_in_task, scope);
    };
    authorize_manifest_entry(context, owner, &manifest.shared_with, entry)?;
    let expired = entry.expires_at.is_some_and(|ts| now_ms() >= ts)
        || entry.status.as_deref() == Some("expired");
    let task_rel = PathBuf::from(task_dir_name).join(relative_in_task);
    let display_name = if matched_subpath.is_empty() {
        entry.display_name.clone().unwrap_or_else(|| {
            relative_in_task
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&entry.id)
                .to_owned()
        })
    } else {
        relative_in_task
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&matched_subpath)
            .to_owned()
    };
    let artifact_id = if matched_subpath.is_empty() {
        format!("task:{task_dir_name}:{}", entry.id)
    } else {
        format!(
            "task-path:{task_dir_name}:{}",
            path_to_posix(relative_in_task)?
        )
    };
    let resolved_path = tasks_root.join(&task_rel).to_string_lossy().into_owned();
    Ok(ResolvedTarget {
        artifact_id,
        owner_session_id: owner.to_owned(),
        run_id: entry
            .run_id
            .clone()
            .or_else(|| infer_run_id(relative_in_task)),
        display_name,
        resolved_path,
        root_dir: tasks_root.clone(),
        relative_path: task_rel,
        is_task_artifact: true,
        manifest_status: entry.status.clone(),
        manifest_report_entry: if matched_subpath.is_empty() {
            entry.report_entry.clone()
        } else {
            None
        },
        expired,
        legacy_scope: LegacyScope::Unrestricted,
    })
}

fn resolve_legacy_task_path(
    context: &ArtifactContext,
    tasks_root: &Path,
    owner: &str,
    relative_in_task: &Path,
) -> Result<ResolvedTarget, Failure> {
    let outputs = load_legacy_recorded_outputs(context)?;
    let mut recorded_files = HashSet::new();
    let mut recorded_dirs = HashSet::new();
    for output in outputs {
        let (is_dir, raw) = match output {
            LegacyRecordedOutput::File(raw) => (false, raw),
            LegacyRecordedOutput::Directory(raw) => (true, raw),
        };
        let Some((recorded_owner, recorded_rel)) = match_recorded_task_path(context, &raw) else {
            continue;
        };
        if recorded_owner != owner || reject_private_task_path(&recorded_rel).is_err() {
            continue;
        }
        if is_dir {
            recorded_dirs.insert(recorded_rel);
        } else {
            recorded_files.insert(recorded_rel);
        }
    }

    let legacy_scope = if recorded_dirs
        .iter()
        .any(|dir| relative_in_task == dir || relative_in_task.starts_with(dir))
    {
        LegacyScope::Unrestricted
    } else if recorded_files.contains(relative_in_task) {
        LegacyScope::ExactFile
    } else {
        filtered_task_scope(relative_in_task, &recorded_files, &recorded_dirs)?
    };

    task_directory_target(tasks_root, owner, relative_in_task, legacy_scope)
}

fn filtered_task_scope(
    relative_in_task: &Path,
    files: &HashSet<PathBuf>,
    dirs: &HashSet<PathBuf>,
) -> Result<LegacyScope, Failure> {
    let below = |paths: &HashSet<PathBuf>| -> HashSet<PathBuf> {
        paths
            .iter()
            .filter_map(|path| path.strip_prefix(relative_in_task).ok())
            .filter(|rest| !rest.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .collect()
    };
    let (allowed_files, allowed_dirs) = (below(files), below(dirs));
    if !relative_in_task.as_os_str().is_empty()
        && allowed_files.is_empty()
        && allowed_dirs.is_empty()
    {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    Ok(LegacyScope::FilteredTree {
        allowed_files,
        allowed_dirs,
    })
}

fn task_directory_target(
    tasks_root: &Path,
    owner: &str,
    relative_in_task: &Path,
    legacy_scope: LegacyScope,
) -> Result<ResolvedTarget, Failure> {
    let task_rel = PathBuf::from(owner).join(relative_in_task);
    let rel_posix = path_to_posix(relative_in_task)?;
    let display_name = relative_in_task
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(owner)
        .to_owned();
    let resolved_path = tasks_root.join(&task_rel).to_string_lossy().into_owned();
    Ok(ResolvedTarget {
        artifact_id: format!("task-path:{owner}:{rel_posix}"),
        owner_session_id: owner.to_owned(),
        run_id: infer_run_id(relative_in_task),
        display_name,
        resolved_path,
        root_dir: tasks_root.to_path_buf(),
        relative_path: task_rel,
        is_task_artifact: true,
        manifest_status: None,
        manifest_report_entry: None,
        expired: false,
        legacy_scope,
    })
}

fn load_legacy_recorded_outputs(
    context: &ArtifactContext,
) -> Result<Vec<LegacyRecordedOutput>, Failure> {
    let Some((ref core, _)) = context.core else {
        return Ok(context.legacy_recorded_outputs.clone());
    };
    let session_id = session::Id::new(context.session_id.as_str())
        .map_err(|_| target::error(1, "Invalid Session ID"))?;
    let changes = core
        .sessions
        .file_changes(&session_id)
        .map_err(|_| target::error(10, "Session file history unavailable"))?;
    let messages = core
        .sessions
        .recent(&session_id, MAX_LEGACY_HISTORY_MESSAGES)
        .map_err(|_| target::error(10, "Session history unavailable"))?;
    Ok(collect_legacy_outputs(
        &context.session_id,
        &changes,
        messages.iter().filter_map(|info| match info {
            session_message::Info::Assistant(assistant) => Some(assistant.content.as_slice()),
            _ => None,
        }),
    ))
}

fn collect_legacy_outputs<'a>(
    owner_session_id: &str,
    changes: &[FileChange],
    content_slices: impl IntoIterator<Item = &'a [session_message::AssistantContent]>,
) -> Vec<LegacyRecordedOutput> {
    let mut out = Vec::new();
    for change in changes {
        if change.session_id.as_str() != Some(owner_session_id) {
            continue;
        }
        if let Ok(path) = change.path.to_utf8() {
            out.push(LegacyRecordedOutput::File(path));
        }
    }
    let now = now_ms();
    for contents in content_slices {
        for content in contents {
            let session_message::AssistantContent::Tool(tool) = content else {
                continue;
            };
            let session_message::ToolState::Completed(completed) = &tool.state else {
                continue;
            };
            for item in &completed.content {
                if let llm::ToolContent::File(file) = item
                    && let Ok(uri) = file.uri.to_utf8()
                    && uri.starts_with("file://")
                {
                    out.push(LegacyRecordedOutput::File(uri));
                }
            }
            let tool_name = tool.name.as_str().unwrap_or("");
            collect_structured_tool_outputs(tool_name, &completed.structured, now, &mut out);
        }
    }
    out
}

fn collect_structured_tool_outputs(
    tool_name: &str,
    structured: &JsonObject,
    now: u64,
    out: &mut Vec<LegacyRecordedOutput>,
) {
    for dir_key in ["artifactDir", "evidenceDir", "outputDir", "reportDir"] {
        if let Some(path) = json_nonempty_string(structured, dir_key) {
            out.push(LegacyRecordedOutput::Directory(path));
        }
    }
    for file_key in ["artifactPath", "outputPath", "reportPath"] {
        if let Some(path) = json_nonempty_string(structured, file_key) {
            out.push(LegacyRecordedOutput::File(path));
        }
    }
    if let Some(JsonValue::Array(items)) = structured.get(&LosslessString::from("artifacts")) {
        for item in items {
            let JsonValue::Object(obj) = item else {
                continue;
            };
            if matches!(
                json_nonempty_string(obj, "status").as_deref(),
                Some("expired" | "denied" | "error")
            ) {
                continue;
            }
            if matches!(
                optional_json_u64(obj, "expiresAt"),
                Ok(Some(ts)) if now >= ts
            ) {
                continue;
            }
            let path = json_nonempty_string(obj, "path").or_else(|| {
                json_nonempty_string(obj, "uri").filter(|uri| uri.starts_with("file://"))
            });
            let Some(path) = path else {
                continue;
            };
            if json_nonempty_string(obj, "kind").as_deref() == Some("directory") {
                out.push(LegacyRecordedOutput::Directory(path));
            } else {
                out.push(LegacyRecordedOutput::File(path));
            }
        }
    }
    match tool_name {
        "write" | "edit" => {
            if json_nonempty_string(structured, "operation").as_deref() != Some("delete")
                && let Some(path) = json_nonempty_string(structured, "resource")
                    .or_else(|| json_nonempty_string(structured, "target"))
            {
                out.push(LegacyRecordedOutput::File(path));
            }
        }
        "patch" => {
            if let Some(JsonValue::Array(applied)) =
                structured.get(&LosslessString::from("applied"))
            {
                for item in applied {
                    let JsonValue::Object(obj) = item else {
                        continue;
                    };
                    if json_nonempty_string(obj, "type").as_deref() == Some("delete") {
                        continue;
                    }
                    if let Some(path) = json_nonempty_string(obj, "resource")
                        .or_else(|| json_nonempty_string(obj, "target"))
                    {
                        out.push(LegacyRecordedOutput::File(path));
                    }
                }
            }
            if let Some(JsonValue::Array(files)) = structured.get(&LosslessString::from("files")) {
                for item in files {
                    let JsonValue::Object(obj) = item else {
                        continue;
                    };
                    if matches!(
                        json_nonempty_string(obj, "status").as_deref(),
                        Some("deleted" | "delete")
                    ) {
                        continue;
                    }
                    if let Some(path) = json_nonempty_string(obj, "file")
                        .or_else(|| json_nonempty_string(obj, "path"))
                    {
                        out.push(LegacyRecordedOutput::File(path));
                    }
                }
            }
        }
        _ => {}
    }
}

fn json_nonempty_string(object: &JsonObject, key: &str) -> Option<String> {
    let JsonValue::String(value) = object.get(&LosslessString::from(key))? else {
        return None;
    };
    let text = value.to_utf8().ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn match_recorded_task_path(context: &ArtifactContext, raw: &str) -> Option<(String, PathBuf)> {
    let cleaned = clean_input_path(raw).ok()?;
    if let Some(matched) = match_task_path(context, &cleaned) {
        return Some(matched);
    }
    let tasks_root = context.tasks_root.as_ref()?;
    let canonical_tasks = std::fs::canonicalize(tasks_root).ok()?;
    let stripped = Path::new(&cleaned).strip_prefix(&canonical_tasks).ok()?;
    extract_owner_and_relative(stripped.to_str()?)
}

fn extract_owner_and_relative(rest_str: &str) -> Option<(String, PathBuf)> {
    let mut components = Path::new(rest_str).components();
    let Component::Normal(owner_os) = components.next()? else {
        return None;
    };
    let owner = owner_os.to_str()?.to_owned();
    let remainder: PathBuf = components.collect();
    let safe_relative = if remainder.as_os_str().is_empty() {
        remainder
    } else {
        parse_safe_relative(&remainder.to_string_lossy()).ok()?
    };
    Some((owner, safe_relative))
}

fn verify_manifest_owner(
    context: &ArtifactContext,
    task_dir_name: &str,
    owner: &str,
) -> Result<(), Failure> {
    if owner != task_dir_name || !is_recorded_task_owner(context, owner)? {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    Ok(())
}

fn authorize_manifest_entry(
    context: &ArtifactContext,
    owner: &str,
    manifest_shared: &[String],
    entry: &ManifestArtifact,
) -> Result<(), Failure> {
    if owner == context.session_id {
        return Ok(());
    }
    if manifest_shared.iter().any(|id| id == &context.session_id)
        || entry.shared_with.iter().any(|id| id == &context.session_id)
    {
        return Ok(());
    }
    if entry.shared_with_parent == Some(true) {
        if let Some((core, _)) = &context.core {
            let id = session::Id::new(owner).map_err(|_| target::error(12, "Invalid owner"))?;
            let record = core
                .sessions
                .get_cached(&id)
                .map_err(|_| target::error(10, "Session inventory unavailable"))?;
            if record
                .as_ref()
                .and_then(|record| record.info.parent_id.as_ref())
                .and_then(|id| id.as_lossless().as_str())
                == Some(context.session_id.as_str())
            {
                return Ok(());
            }
        } else if context.authorized_child_owners.contains(owner) {
            return Ok(());
        }
    }
    Err(target::error(12, "Artifact path is not allowed"))
}

fn match_manifest_entry<'a>(
    manifest: &'a TaskArtifactManifest,
    relative_in_task: &Path,
) -> Option<(&'a ManifestArtifact, String)> {
    let target = path_to_posix(relative_in_task).ok()?;
    for entry in &manifest.artifacts {
        let entry_clean = entry.path.trim().trim_matches('/');
        if target == entry_clean {
            return Some((entry, String::new()));
        }
        if let Some(sub) = target.strip_prefix(&format!("{entry_clean}/")) {
            return Some((entry, sub.to_owned()));
        }
    }
    None
}

fn read_task_manifest(
    tasks_root: &Path,
    task_dir_name: &str,
) -> Result<TaskManifestLookup, Failure> {
    let manifest_rel = PathBuf::from(task_dir_name).join("artifacts.json");
    let file = match open_file_or_dir(tasks_root, &manifest_rel) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(TaskManifestLookup::Absent);
        }
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            return Err(target::error(12, "Artifact path is not allowed"));
        }
        Err(error) => return Err(map_io_error(error)),
    };
    let meta = file.metadata().map_err(map_io_error)?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return Err(target::error(12, "Invalid artifact manifest"));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(map_io_error)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(target::error(12, "Invalid artifact manifest"));
    }
    let text =
        std::str::from_utf8(&bytes).map_err(|_| target::error(12, "Invalid artifact manifest"))?;
    let value = parse_json(text).map_err(|_| target::error(12, "Invalid artifact manifest"))?;
    parse_task_manifest(&value).map(TaskManifestLookup::Present)
}

fn parse_task_manifest(value: &JsonValue) -> Result<TaskArtifactManifest, Failure> {
    let JsonValue::Object(root) = value else {
        return Err(target::error(12, "Invalid artifact manifest"));
    };
    let owner_session_id = required_json_string(root, "ownerSessionID")?;
    validate_single_segment(&owner_session_id)?;
    let shared_with = optional_json_string_array(root, "sharedWith")?;
    let Some(JsonValue::Array(raw_artifacts)) = root.get(&LosslessString::from("artifacts")) else {
        return Err(target::error(12, "Invalid artifact manifest"));
    };
    let mut ids = HashSet::new();
    let mut artifacts = Vec::with_capacity(raw_artifacts.len());
    for item in raw_artifacts {
        let JsonValue::Object(obj) = item else {
            return Err(target::error(12, "Invalid artifact manifest"));
        };
        let id = required_json_string(obj, "id")?;
        validate_single_segment(&id)?;
        if !ids.insert(id.clone()) {
            return Err(target::error(12, "Duplicate artifact ID"));
        }
        let path = required_json_string(obj, "path")?;
        let parsed_path = parse_safe_relative(&path)?;
        reject_private_task_path(&parsed_path)?;
        let display_name = optional_json_string(obj, "displayName")?;
        let run_id = optional_json_string(obj, "runID")?;
        let status = optional_json_string(obj, "status")?;
        let expires_at = optional_json_u64(obj, "expiresAt")?;
        let entry_shared_with = optional_json_string_array(obj, "sharedWith")?;
        let shared_with_parent = optional_json_bool(obj, "sharedWithParent")?;
        let report_entry = optional_json_string(obj, "reportEntry")?;
        if let Some(ref entry_name) = report_entry {
            let parsed_entry = parse_safe_relative(entry_name)?;
            reject_private_task_path(&parsed_entry)?;
        }
        artifacts.push(ManifestArtifact {
            id,
            path,
            display_name,
            run_id,
            status,
            expires_at,
            shared_with: entry_shared_with,
            shared_with_parent,
            report_entry,
        });
    }
    Ok(TaskArtifactManifest {
        owner_session_id,
        shared_with,
        artifacts,
    })
}

fn required_json_string(object: &JsonObject, key: &str) -> Result<String, Failure> {
    let Some(JsonValue::String(value)) = object.get(&LosslessString::from(key)) else {
        return Err(target::error(12, "Invalid artifact manifest"));
    };
    let text = value
        .to_utf8()
        .map_err(|_| target::error(12, "Invalid artifact manifest"))?;
    if text.trim().is_empty() {
        return Err(target::error(12, "Invalid artifact manifest"));
    }
    Ok(text)
}

fn optional_json_string(object: &JsonObject, key: &str) -> Result<Option<String>, Failure> {
    let Some(raw) = object.get(&LosslessString::from(key)) else {
        return Ok(None);
    };
    match raw {
        JsonValue::Null => Ok(None),
        JsonValue::String(value) => value
            .to_utf8()
            .map(Some)
            .map_err(|_| target::error(12, "Invalid artifact manifest")),
        _ => Err(target::error(12, "Invalid artifact manifest")),
    }
}

fn optional_json_bool(object: &JsonObject, key: &str) -> Result<Option<bool>, Failure> {
    let Some(raw) = object.get(&LosslessString::from(key)) else {
        return Ok(None);
    };
    match raw {
        JsonValue::Null => Ok(None),
        JsonValue::Bool(flag) => Ok(Some(*flag)),
        _ => Err(target::error(12, "Invalid artifact manifest")),
    }
}

fn optional_json_u64(object: &JsonObject, key: &str) -> Result<Option<u64>, Failure> {
    let Some(raw) = object.get(&LosslessString::from(key)) else {
        return Ok(None);
    };
    match raw {
        JsonValue::Null => Ok(None),
        JsonValue::Number(value)
            if value.is_finite()
                && *value >= 0.0
                && value.fract() == 0.0
                && *value <= MAX_SAFE_SIZE as f64 =>
        {
            Ok(Some(*value as u64))
        }
        _ => Err(target::error(12, "Invalid artifact manifest")),
    }
}

fn optional_json_string_array(object: &JsonObject, key: &str) -> Result<Vec<String>, Failure> {
    let Some(raw) = object.get(&LosslessString::from(key)) else {
        return Ok(Vec::new());
    };
    match raw {
        JsonValue::Null => Ok(Vec::new()),
        JsonValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let JsonValue::String(value) = item else {
                    return Err(target::error(12, "Invalid artifact manifest"));
                };
                out.push(
                    value
                        .to_utf8()
                        .map_err(|_| target::error(12, "Invalid artifact manifest"))?,
                );
            }
            Ok(out)
        }
        _ => Err(target::error(12, "Invalid artifact manifest")),
    }
}

fn clean_input_path(raw: &str) -> Result<String, Failure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(target::error(1, "Invalid artifact path"));
    }
    let stripped = if let Some(rest) = trimmed.strip_prefix("file://") {
        let host_stripped = rest.strip_prefix("localhost").unwrap_or(rest);
        percent_decode(host_stripped)?
    } else {
        trimmed.to_owned()
    };
    let without_trailing = stripped.trim_end_matches('/');
    if without_trailing.is_empty() {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    Ok(without_trailing.to_owned())
}

fn percent_decode(input: &str) -> Result<String, Failure> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                let value = ((hi << 4) | lo) as u8;
                if value == 0 {
                    return Err(target::error(1, "Invalid artifact path"));
                }
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).map_err(|_| target::error(1, "Invalid artifact path"))
}

fn match_task_path(context: &ArtifactContext, cleaned: &str) -> Option<(String, PathBuf)> {
    let rest_str = if let Some(rest) = cleaned.strip_prefix("~/.ycoding/data/tasks/") {
        Some(rest.to_owned())
    } else if let Some(tasks_root) = context.tasks_root.as_ref() {
        let candidate = Path::new(cleaned);
        if let Ok(stripped) = candidate.strip_prefix(tasks_root) {
            stripped.to_str().map(ToOwned::to_owned)
        } else if let Some(os_home) = context.os_home.as_ref() {
            let home_tasks = os_home.join(".ycoding").join("data").join("tasks");
            candidate
                .strip_prefix(&home_tasks)
                .ok()
                .and_then(|stripped| stripped.to_str().map(ToOwned::to_owned))
        } else {
            None
        }
    } else {
        None
    }?;

    extract_owner_and_relative(&rest_str)
}

fn match_session_path(
    context: &ArtifactContext,
    cleaned: &str,
) -> Result<Option<PathBuf>, Failure> {
    let candidate = if let Some(rest) = cleaned.strip_prefix("~/") {
        let Some(home) = context.os_home.as_ref() else {
            return Ok(None);
        };
        home.join(rest)
    } else {
        PathBuf::from(cleaned)
    };
    let relative = if candidate.is_absolute() {
        match candidate.strip_prefix(&context.session_dir) {
            Ok(stripped) => stripped.to_path_buf(),
            Err(_) => return Ok(None),
        }
    } else {
        candidate
    };
    let relative: PathBuf = relative
        .components()
        .skip_while(|part| matches!(part, Component::CurDir))
        .collect();
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    Ok(Some(relative))
}

fn parse_safe_relative(input: &str) -> Result<PathBuf, Failure> {
    let trimmed = input.trim_end_matches('/');
    if trimmed.is_empty() || trimmed.contains(['\\', '\0']) {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    Ok(path)
}

fn normalize_subpath(subpath: Option<&str>) -> Result<String, Failure> {
    let Some(raw) = subpath else {
        return Ok(String::new());
    };
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let parsed = parse_safe_relative(trimmed)?;
    for part in parsed.components() {
        if let Component::Normal(name) = part {
            let text = name.to_string_lossy();
            if text.starts_with('.') || is_forbidden_control_filename(&text) {
                return Err(target::error(12, "Artifact path is not allowed"));
            }
        }
    }
    path_to_posix(&parsed)
}

fn validate_single_segment(segment: &str) -> Result<(), Failure> {
    if segment.is_empty()
        || segment.starts_with('.')
        || segment.contains(['/', '\\', '\0'])
        || segment == ".."
    {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    Ok(())
}

fn is_forbidden_control_filename(name: &str) -> bool {
    name.eq_ignore_ascii_case("ledger.md")
        || name.eq_ignore_ascii_case("scratchpad.md")
        || name.eq_ignore_ascii_case("artifacts.json")
}

fn reject_forbidden_control_files(relative: &Path) -> Result<(), Failure> {
    for part in relative.components() {
        match part {
            Component::Normal(name) => {
                let text = name.to_string_lossy();
                if is_forbidden_control_filename(&text) {
                    return Err(target::error(12, "Artifact path is not allowed"));
                }
            }
            _ => return Err(target::error(12, "Artifact path is not allowed")),
        }
    }
    Ok(())
}

fn reject_private_task_path(relative: &Path) -> Result<(), Failure> {
    if relative.as_os_str().is_empty() {
        return Err(target::error(12, "Artifact path is not allowed"));
    }
    for part in relative.components() {
        if let Component::Normal(name) = part {
            let text = name.to_string_lossy();
            if text.starts_with('.')
                || is_forbidden_control_filename(&text)
                || text.to_ascii_lowercase().ends_with(".key")
                || text.to_ascii_lowercase().ends_with(".pem")
                || text.to_ascii_lowercase().ends_with(".env")
            {
                return Err(target::error(12, "Artifact path is not allowed"));
            }
        } else {
            return Err(target::error(12, "Artifact path is not allowed"));
        }
    }
    Ok(())
}

fn infer_run_id(relative: &Path) -> Option<String> {
    let Component::Normal(first) = relative.components().next()? else {
        return None;
    };
    let name = first.to_str()?;
    if name.contains("run") || name.starts_with("evidence") {
        Some(name.to_owned())
    } else {
        None
    }
}

fn path_to_posix(path: &Path) -> Result<String, Failure> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                let text = name
                    .to_str()
                    .ok_or_else(|| target::error(1, "Invalid artifact path"))?;
                parts.push(text);
            }
            _ => return Err(target::error(12, "Artifact path is not allowed")),
        }
    }
    Ok(parts.join("/"))
}

fn parse_cursor(raw: &str) -> Result<(bool, String), Failure> {
    let rest = raw
        .strip_prefix("v1:")
        .ok_or_else(|| target::error(1, "Invalid pagination cursor"))?;
    let (flag, name) = rest
        .split_once(':')
        .ok_or_else(|| target::error(1, "Invalid pagination cursor"))?;
    if name.is_empty() {
        return Err(target::error(1, "Invalid pagination cursor"));
    }
    match flag {
        "d" => Ok((true, name.to_owned())),
        "f" => Ok((false, name.to_owned())),
        _ => Err(target::error(1, "Invalid pagination cursor")),
    }
}

#[cfg(unix)]
fn directory_names(dir: &File) -> io::Result<Vec<String>> {
    use std::{ffi::CStr, os::fd::AsRawFd, ptr::NonNull};
    struct Stream(NonNull<libc::DIR>);
    impl Drop for Stream {
        fn drop(&mut self) {
            unsafe {
                libc::closedir(self.0.as_ptr());
            }
        }
    }
    let handle = dir.try_clone()?;
    let stream = Stream(
        NonNull::new(unsafe { libc::fdopendir(handle.as_raw_fd()) })
            .ok_or_else(io::Error::last_os_error)?,
    );
    std::mem::forget(handle);
    let mut names = Vec::new();
    loop {
        let entry = unsafe { libc::readdir(stream.0.as_ptr()) };
        if entry.is_null() {
            return Ok(names);
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        let Ok(name) = name.to_str() else { continue };
        if name.starts_with('.') {
            continue;
        }
        if names.len() == MAX_DIRECTORY_ENTRIES {
            return Err(io::Error::other("Directory index capacity exceeded"));
        }
        names.push(name.to_owned());
    }
}
#[cfg(not(unix))]
fn directory_names(_: &File) -> io::Result<Vec<String>> {
    Err(io::ErrorKind::Unsupported.into())
}

fn index_directory(
    root_dir: &Path,
    relative_dir: &Path,
    metadata: &std::fs::Metadata,
    video: Option<&Path>,
    is_task_artifact: bool,
    manifest_report_entry: Option<&str>,
    scope: &LegacyScope,
) -> io::Result<IndexedDirectory> {
    let identity = file_identity(metadata);
    let mtime_ns = metadata_mtime_ns(metadata);
    let dir_handle = open_file_or_dir(root_dir, relative_dir)?;
    let private = video
        .and_then(|path| path.metadata().ok())
        .map(|meta| file_identity(&meta));
    let mut entries = Vec::new();
    let mut report_entry: Option<String> = None;
    let mut max_mtime_ns = mtime_ns;
    let mut names = directory_names(&dir_handle)?;
    let cost = names.iter().map(|name| 512 + name.len() as u64 * 6).sum();
    let budget = BudgetRegistry::global()
        .try_reserve(CacheOwner::PreparedQueries, cost, cost, false)
        .map_err(|_| io::Error::other("Artifact index capacity exhausted"))?;
    names.sort_unstable();
    for name in &names {
        let name = name.as_str();
        if name.starts_with('.')
            || is_forbidden_control_filename(name)
            || (is_task_artifact && reject_private_task_path(Path::new(name)).is_err())
        {
            continue;
        }
        let Ok(opened) = open_relative(&dir_handle, Path::new(name)) else {
            continue;
        };
        let sym_meta = opened.metadata()?;
        if sym_meta.is_dir()
            && private
                .as_ref()
                .is_some_and(|id| *id == file_identity(&sym_meta))
        {
            continue;
        }
        let entry_mtime_ns = metadata_mtime_ns(&sym_meta);
        if entry_mtime_ns > max_mtime_ns {
            max_mtime_ns = entry_mtime_ns;
        }
        let modified_ms = metadata_modified_ms(&sym_meta);
        if sym_meta.is_dir() {
            if !scope.allows_dir(Path::new(name)) {
                continue;
            }
            let revision = format!("dir:{entry_mtime_ns}:{}", fnv1a_hex(name.as_bytes()));
            entries.push(IndexedEntry {
                name: name.to_owned(),
                sort_name: name.to_lowercase(),
                is_dir: true,
                kind: "directory".to_owned(),
                mime: "inode/directory".to_owned(),
                size: 0,
                modified_ms,
                revision,
                thumbnail: None,
            });
            continue;
        }
        if !sym_meta.is_file() || !scope.allows_file(Path::new(name)) {
            continue;
        }
        let size = sym_meta.len().min(MAX_SAFE_SIZE);
        let (revision, head) = compute_file_revision(&opened, &sym_meta)?;
        let mime = detect_mime(Path::new(name), &head).to_owned();
        let kind = classify_kind(Path::new(name), &mime).to_owned();
        if manifest_report_entry == Some(name)
            || (manifest_report_entry.is_none()
                && report_entry.is_none()
                && matches!(
                    name.to_lowercase().as_str(),
                    "index.html" | "report.html" | "index.htm"
                ))
        {
            report_entry = Some(name.to_owned());
        }
        let thumbnail = if mime.starts_with("image/") && size <= 32 * 1024 * 1024 {
            Some(true)
        } else {
            None
        };
        entries.push(IndexedEntry {
            name: name.to_owned(),
            sort_name: name.to_lowercase(),
            is_dir: false,
            kind,
            mime,
            size,
            modified_ms,
            revision,
            thumbnail,
        });
    }

    if let Some(configured) = manifest_report_entry
        && report_entry.is_none()
        && let Ok(rel) = parse_safe_relative(configured)
        && scope.allows_file(&rel)
        && open_relative(&dir_handle, &rel)
            .and_then(|f| f.metadata())
            .is_ok_and(|m| m.is_file())
    {
        report_entry = Some(configured.to_owned());
    }

    entries.sort_by(|a, b| {
        (!a.is_dir, a.sort_name.as_str(), a.name.as_str()).cmp(&(
            !b.is_dir,
            b.sort_name.as_str(),
            b.name.as_str(),
        ))
    });

    let mut hash_input = Vec::new();
    for entry in &entries {
        hash_input.extend_from_slice(entry.name.as_bytes());
        hash_input.push(b':');
        hash_input.extend_from_slice(entry.revision.as_bytes());
        hash_input.push(b'\n');
    }
    let revision = format!(
        "dir:{}:{}:{}",
        entries.len(),
        max_mtime_ns,
        fnv1a_hex(&hash_input)
    );
    if file_identity(&dir_handle.metadata()?) != identity {
        return Err(io::Error::other("Artifact directory changed"));
    }
    Ok(IndexedDirectory {
        _budget: budget,
        revision,
        report_entry,
        entries,
    })
}

fn open_report_resource(
    root_dir: &Path,
    relative: &Path,
    resource: &str,
    is_task_artifact: bool,
) -> io::Result<File> {
    let invalid = || io::Error::new(io::ErrorKind::PermissionDenied, "Invalid report companion");
    let parent = relative
        .parent()
        .filter(|parent| {
            if is_task_artifact {
                parent.components().count() >= 2
            } else {
                !parent.as_os_str().is_empty()
            }
        })
        .ok_or_else(invalid)?;
    let static_path = |path: &str| {
        !path.contains(['\\', '\0'])
            && path.split('/').all(|part| {
                !part.is_empty() && !part.starts_with('.') && !is_forbidden_control_filename(part)
            })
    };
    let entry = Path::new(relative.file_name().ok_or_else(invalid)?);
    let companion = Path::new(resource);
    if !relative.to_str().is_some_and(static_path)
        || !is_html(entry)
        || !static_path(resource)
        || !is_static_resource(companion)
    {
        return Err(invalid());
    }
    let parent_dir = open_file_or_dir(root_dir, parent)?;
    if !open_relative(&parent_dir, entry)?.metadata()?.is_file() {
        return Err(invalid());
    }
    open_relative(&parent_dir, companion)
}

fn is_html(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("html") || value.eq_ignore_ascii_case("htm")
        })
}

fn is_static_resource(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    [
        "html", "htm", "js", "mjs", "css", "json", "avif", "bmp", "gif", "ico", "jpeg", "jpg",
        "png", "svg", "webp", "otf", "ttf", "woff", "woff2", "aac", "flac", "m4a", "mp3", "oga",
        "ogg", "opus", "wav", "m4v", "mov", "mp4", "ogv", "webm", "vtt", "zip", "txt", "md", "csv",
        "tsv", "xml", "map",
    ]
    .iter()
    .any(|allowed| extension.eq_ignore_ascii_case(allowed))
}

fn inspect_open_file(
    file: &File,
    path: &Path,
    metadata: &std::fs::Metadata,
) -> io::Result<(String, String)> {
    let (revision, head) = compute_file_revision(file, metadata)?;
    let mime = detect_mime(path, &head).to_owned();
    Ok((revision, mime))
}

fn compute_file_revision(
    file: &File,
    metadata: &std::fs::Metadata,
) -> io::Result<(String, Vec<u8>)> {
    let size = metadata.len();
    let mut handle = file.try_clone()?;
    let mut hasher = Fnv1a::new();
    let mut head = Vec::new();

    if size <= FULL_HASH_MAX_BYTES {
        if size > 0 {
            handle.seek(SeekFrom::Start(0))?;
            let mut buf = [0u8; 8192];
            let mut remaining = size;
            while remaining > 0 {
                let to_read = (remaining as usize).min(buf.len());
                let n = handle.read(&mut buf[..to_read])?;
                if n == 0 {
                    break;
                }
                hasher.write(&buf[..n]);
                if head.len() < SAMPLE_CHUNK {
                    let take = (SAMPLE_CHUNK - head.len()).min(n);
                    head.extend_from_slice(&buf[..take]);
                }
                remaining -= n as u64;
            }
        }
    } else {
        let max_offset = size.saturating_sub(SAMPLE_CHUNK as u64);
        let mut buf = [0u8; SAMPLE_CHUNK];
        for index in 0..LARGE_FILE_SAMPLES {
            let offset = if index == 0 {
                0
            } else if index + 1 == LARGE_FILE_SAMPLES {
                max_offset
            } else {
                (max_offset * index as u64) / (LARGE_FILE_SAMPLES as u64 - 1)
            };
            handle.seek(SeekFrom::Start(offset))?;
            let n = handle.read(&mut buf)?;
            hasher.write(&offset.to_le_bytes());
            hasher.write(&buf[..n]);
            if index == 0 {
                head.extend_from_slice(&buf[..n]);
            }
        }
    }

    let revision = format!("{}:{:016x}", file_identity(metadata), hasher.finish());
    Ok((revision, head))
}

pub(crate) fn detect_mime(path: &Path, sample: &[u8]) -> &'static str {
    if sample.len() >= 8 && sample[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return "image/png";
    }
    if sample.len() >= 3 && sample[..3] == [0xFF, 0xD8, 0xFF] {
        return "image/jpeg";
    }
    if sample.len() >= 6 && (&sample[..6] == b"GIF87a" || &sample[..6] == b"GIF89a") {
        return "image/gif";
    }
    if sample.len() >= 12 && &sample[..4] == b"RIFF" && &sample[8..12] == b"WEBP" {
        return "image/webp";
    }
    if sample.len() >= 12 && &sample[..4] == b"RIFF" && &sample[8..12] == b"WAVE" {
        return "audio/wav";
    }
    if sample.len() >= 5 && &sample[..5] == b"%PDF-" {
        return "application/pdf";
    }
    if sample.len() >= 4
        && (&sample[..4] == b"PK\x03\x04"
            || &sample[..4] == b"PK\x05\x06"
            || &sample[..4] == b"PK\x07\x08")
    {
        return "application/zip";
    }
    if sample.len() >= 2 && sample[..2] == [0x1F, 0x8B] {
        return "application/gzip";
    }
    if sample.len() >= 12 && &sample[4..8] == b"ftyp" {
        let brand = &sample[8..12];
        if brand == b"avif" || brand == b"avis" {
            return "image/avif";
        }
        if brand == b"qt  " {
            return "video/quicktime";
        }
        if brand == b"M4A " {
            return "audio/mp4";
        }
        return "video/mp4";
    }
    if sample.len() >= 4 && sample[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("weba"))
        {
            return "audio/webm";
        }
        return "video/webm";
    }
    if sample.len() >= 4 && &sample[..4] == b"OggS" {
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ogv"))
        {
            return "video/ogg";
        }
        return "audio/ogg";
    }
    if sample.len() >= 4 && &sample[..4] == b"fLaC" {
        return "audio/flac";
    }
    if sample.len() >= 2 && &sample[..2] == b"BM" {
        return "image/bmp";
    }
    if sample.len() >= 4 && sample[..4] == [0x00, 0x00, 0x01, 0x00] {
        return "image/x-icon";
    }
    if sample.len() >= 3 && &sample[..3] == b"ID3" {
        return "audio/mpeg";
    }

    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_lowercase);

    if sample.contains(&0) {
        return match ext.as_deref() {
            Some("mp4" | "m4v") => "video/mp4",
            Some("webm") => "video/webm",
            Some("mov") => "video/quicktime",
            Some("mp3") => "audio/mpeg",
            Some("m4a") => "audio/mp4",
            Some("aac") => "audio/aac",
            Some("woff") => "font/woff",
            Some("woff2") => "font/woff2",
            Some("ttf") => "font/ttf",
            Some("otf") => "font/otf",
            _ => "application/octet-stream",
        };
    }

    if let Ok(text) = std::str::from_utf8(sample) {
        let trimmed = text.trim_start();
        if trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
        {
            return "image/svg+xml";
        }
    }

    match ext.as_deref() {
        Some("html" | "htm") => "text/html",
        Some("md" | "markdown") => "text/markdown",
        Some("csv") => "text/csv",
        Some("tsv") => "text/tab-separated-values",
        Some("svg") => "image/svg+xml",
        Some("json" | "jsonl" | "ndjson") => "application/json",
        Some("xml" | "junit") => "application/xml",
        Some("js" | "mjs" | "cjs") => "text/javascript",
        Some("css") => "text/css",
        Some("vtt") => "text/vtt",
        Some("log") => "text/x-log",
        Some(
            "txt" | "ts" | "tsx" | "jsx" | "rs" | "py" | "go" | "java" | "kt" | "sh" | "bash"
            | "zsh" | "yaml" | "yml" | "toml" | "ini" | "sql" | "proto" | "diff" | "patch",
        ) => "text/plain",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("pdf") => "application/pdf",
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("ogv") => "video/ogg",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("oga" | "ogg" | "opus") => "audio/ogg",
        Some("flac") => "audio/flac",
        Some("zip") => "application/zip",
        _ => {
            if std::str::from_utf8(sample).is_ok() {
                "text/plain"
            } else {
                "application/octet-stream"
            }
        }
    }
}

fn classify_kind(path: &Path, mime: &str) -> &'static str {
    let lower = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    if lower.ends_with(".trace.zip")
        || lower.ends_with(".trace")
        || lower.ends_with(".har")
        || (lower.contains("trace") && mime == "application/zip")
    {
        return "trace";
    }
    if mime == "text/html" {
        return "report";
    }
    if mime.starts_with("video/") {
        return "video";
    }
    if mime.starts_with("audio/") {
        return "audio";
    }
    if mime.starts_with("image/") {
        return "image";
    }
    if mime == "application/pdf" {
        return "pdf";
    }
    if mime == "text/csv" || mime == "text/tab-separated-values" {
        return "table";
    }
    if mime == "text/markdown" {
        return "markdown";
    }
    if mime == "application/json" {
        return "json";
    }
    if mime == "application/zip" || mime == "application/gzip" {
        return "archive";
    }
    if mime.starts_with("text/") || mime == "application/xml" {
        return "text";
    }
    "binary"
}

fn is_previewable_kind(kind: &str) -> bool {
    matches!(
        kind,
        "report"
            | "video"
            | "audio"
            | "image"
            | "pdf"
            | "table"
            | "markdown"
            | "json"
            | "text"
            | "trace"
    )
}

fn map_io_error(error: io::Error) -> Failure {
    match error.kind() {
        io::ErrorKind::NotFound => target::error(7, "Artifact not found"),
        io::ErrorKind::PermissionDenied => target::error(12, "Artifact path is not allowed"),
        io::ErrorKind::InvalidData => target::error(2, "Artifact size exceeds the supported range"),
        io::ErrorKind::Unsupported => target::error(
            10,
            "Session artifact reads are unavailable on this platform",
        ),
        _ => target::error(1, "Artifact could not be read"),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn metadata_modified_ms(metadata: &std::fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis().min(u128::from(MAX_SAFE_SIZE)) as u64)
        .unwrap_or(0)
}

fn metadata_mtime_ns(metadata: &std::fs::Metadata) -> u128 {
    metadata
        .modified()
        .ok()
        .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn file_identity(metadata: &std::fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata_mtime_ns(metadata),
            metadata.ctime(),
            metadata.ctime_nsec()
        )
    }
    #[cfg(not(unix))]
    {
        format!("{}:{}", metadata.len(), metadata_mtime_ns(metadata))
    }
}

struct Fnv1a(u64);

impl Fnv1a {
    fn new() -> Self {
        Self(0xcbf29ce484222325)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }

    fn finish(self) -> u64 {
        self.0
    }
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hasher = Fnv1a::new();
    hasher.write(bytes);
    format!("{:016x}", hasher.finish())
}

#[cfg(unix)]
fn open_file_or_dir(directory: &Path, relative: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(directory)?;
    open_relative(&dir, relative)
}

#[cfg(unix)]
fn open_relative(directory: &File, relative: &Path) -> io::Result<File> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
    };
    let mut current = None;
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::PermissionDenied.into());
        };
        let name =
            CString::new(name.as_bytes()).map_err(|_| io::Error::other("Invalid file path"))?;
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if parts.peek().is_some() {
                libc::O_DIRECTORY
            } else {
                0
            };
        let fd = unsafe {
            libc::openat(
                current.as_ref().unwrap_or(directory).as_raw_fd(),
                name.as_ptr(),
                flags,
            )
        };
        if fd < 0 {
            let err = io::Error::last_os_error();
            let linked_parent = parts.peek().is_some() && err.raw_os_error() == Some(libc::ENOTDIR);
            if err.raw_os_error() == Some(libc::ELOOP) || linked_parent {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Symlink traversal is not allowed",
                ));
            }
            return Err(err);
        }
        current = Some(unsafe { File::from_raw_fd(fd) });
    }
    current.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Empty file path"))
}

#[cfg(not(unix))]
fn open_file_or_dir(_: &Path, _: &Path) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Session artifact reads are unavailable on this platform",
    ))
}

#[cfg(not(unix))]
fn open_relative(_: &File, _: &Path) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Session artifact reads are unavailable on this platform",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn temp_root(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "ycoding-artifact-{label}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn make_context(
        session_id: &str,
        session_dir: PathBuf,
        tasks_root: PathBuf,
        authorized_children: &[&str],
        recorded: &[&str],
    ) -> ArtifactContext {
        let mut children = HashSet::new();
        for id in authorized_children {
            children.insert((*id).to_owned());
        }
        let mut recorded_set = children.clone();
        recorded_set.insert(session_id.to_owned());
        for id in recorded {
            recorded_set.insert((*id).to_owned());
        }
        ArtifactContext {
            session_id: session_id.to_owned(),
            session_dir,
            tasks_root: Some(tasks_root),
            worktrees_root: None,
            os_home: None,
            authorized_child_owners: children,
            recorded_task_owners: recorded_set,
            legacy_recorded_outputs: Vec::new(),
            core: None,
            outside: None,
        }
    }

    fn collect_legacy_outputs_for_test(
        owner: &str,
        changes: &[FileChange],
        contents: &[session_message::AssistantContent],
    ) -> Vec<LegacyRecordedOutput> {
        collect_legacy_outputs(owner, changes, std::iter::once(contents))
    }

    fn git(directory: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(directory)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repository_with_managed_worktree(checkout: &Path, data: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(checkout).unwrap();
        git(checkout, &["init", "-q"]);
        git(checkout, &["commit", "-q", "--allow-empty", "-m", "base"]);
        let service = ycoding_core::platform::git::Service::new(1024 * 1024);
        let repository = service.discover(checkout).unwrap().unwrap();
        ycoding_core::platform::worktree::create_managed(&service, &repository, data, name)
            .unwrap()
            .worktree
    }

    fn worktree_context(root: &Path, checkout: PathBuf) -> ArtifactContext {
        let data = root.join(".ycoding").join("data");
        ArtifactContext {
            os_home: Some(root.to_path_buf()),
            worktrees_root: Some(data.join("worktrees")),
            ..make_context("ses_owner", checkout, data.join("tasks"), &[], &[])
        }
    }

    fn failure_code<T>(result: Result<T, Failure>) -> Option<i32> {
        match result {
            Err(Failure::Connector { code, .. }) => Some(code),
            _ => None,
        }
    }

    fn repository_key_of(worktree: &Path) -> String {
        worktree
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap()
            .to_owned()
    }

    #[test]
    fn reads_its_own_files_when_the_session_directory_is_inside_the_ycoding_home() {
        let root = temp_root("ycoding-config");
        let config = root.join(".ycoding").join("config");
        std::fs::create_dir_all(config.join("agents")).unwrap();
        std::fs::write(config.join("agents").join("god.md"), b"# god").unwrap();
        std::fs::create_dir_all(root.join(".ycoding").join("state")).unwrap();
        std::fs::write(root.join(".ycoding").join("state").join("auth.json"), b"{}").unwrap();
        let ctx = worktree_context(&root, config.clone());
        let god = config.join("agents").join("god.md");

        let read = read_blocking(&ctx, god.to_str().unwrap(), None, None, None, 0, 64).unwrap();
        assert_eq!(read.data, b"# god");
        let home = worktree_context(&root, root.clone());
        let state = root.join(".ycoding").join("state").join("auth.json");
        assert!(read_blocking(&home, state.to_str().unwrap(), None, None, None, 0, 64).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resolves_lists_and_reads_a_report_in_the_sessions_managed_worktree() {
        let root = temp_root("managed-worktree");
        let checkout = root.join("checkout");
        let data = root.join(".ycoding").join("data");
        let worktree = repository_with_managed_worktree(&checkout, &data, "renewal-live");
        let suite = worktree.join("playwright-report").join("suite");
        std::fs::create_dir_all(suite.join("data")).unwrap();
        std::fs::write(suite.join("index.html"), b"<html>report</html>").unwrap();
        std::fs::write(suite.join("data").join("trace.js"), b"trace").unwrap();
        let key = repository_key_of(&worktree);
        let ctx = worktree_context(&root, checkout);
        let entry = "playwright-report/suite/index.html";
        let absolute = data
            .join("worktrees")
            .join(&key)
            .join("renewal-live")
            .join(entry);
        let forms = [
            absolute.to_str().unwrap().to_owned(),
            format!("~/.ycoding/data/worktrees/{key}/renewal-live/{entry}"),
            format!("renewal-live/{entry}"),
        ];
        let observed: Vec<_> = forms
            .iter()
            .map(|path| {
                let resolved = resolve_blocking(&ctx, Some(path), None, None)
                    .map_err(|error| format!("resolve {path}: {error:?}"))?;
                let artifact_id = lossless_utf8(&resolved.artifact_id).unwrap();
                let by_path = read_blocking(&ctx, path, None, None, None, 0, 64)
                    .map_err(|error| format!("read {path}: {error:?}"))?;
                let by_id = read_blocking(&ctx, path, None, Some(&artifact_id), None, 0, 64)
                    .map_err(|error| format!("read id {path}: {error:?}"))?;
                let companion = read_blocking(&ctx, path, Some("data/trace.js"), None, None, 0, 64)
                    .map_err(|error| format!("companion {path}: {error:?}"))?;
                Ok::<_, String>((
                    lossless_utf8(&resolved.kind).unwrap(),
                    lossless_utf8(&resolved.resolved_path).unwrap(),
                    by_path.data,
                    by_id.data,
                    companion.data,
                ))
            })
            .collect();
        let listing = list_for_test(
            &ctx,
            Some("renewal-live/playwright-report/suite"),
            None,
            None,
            None,
            10,
        )
        .map(|page| {
            page.items
                .iter()
                .map(|item| lossless_utf8(&item.name).unwrap())
                .collect::<Vec<_>>()
        });
        std::fs::remove_dir_all(root).unwrap();
        for result in observed {
            let (kind, resolved_path, by_path, by_id, companion) = result.unwrap();
            assert_eq!(kind, "report");
            assert!(resolved_path.ends_with(&format!("{key}/renewal-live/{entry}")));
            assert_eq!(by_path, b"<html>report</html>");
            assert_eq!(by_id, b"<html>report</html>");
            assert_eq!(companion, b"trace");
        }
        assert_eq!(listing.unwrap(), vec!["data", "index.html"]);
    }

    #[test]
    fn denies_worktrees_of_other_repositories_and_users_and_private_or_linked_paths() {
        let root = temp_root("foreign-worktree");
        let checkout = root.join("checkout");
        let data = root.join(".ycoding").join("data");
        let own = repository_with_managed_worktree(&checkout, &data, "renewal-live");
        let foreign = repository_with_managed_worktree(&root.join("other"), &data, "foreign");
        std::fs::write(own.join("report.txt"), b"own").unwrap();
        std::fs::write(own.join(".env"), b"SECRET=1").unwrap();
        std::fs::write(foreign.join("secret.txt"), b"foreign").unwrap();
        std::os::unix::fs::symlink(&foreign, own.join("escape")).unwrap();
        let own_key = repository_key_of(&own);
        let foreign_key = repository_key_of(&foreign);
        let unregistered = data.join("worktrees").join(&own_key).join("ghost");
        std::fs::create_dir_all(&unregistered).unwrap();
        std::fs::write(unregistered.join("note.txt"), b"ghost").unwrap();
        let ctx = worktree_context(&root, checkout);
        let denied = [
            foreign.join("secret.txt").to_str().unwrap().to_owned(),
            format!("~/.ycoding/data/worktrees/{foreign_key}/foreign/secret.txt"),
            format!(
                "/Users/someone-else/.ycoding/data/worktrees/{own_key}/renewal-live/report.txt"
            ),
            unregistered.join("note.txt").to_str().unwrap().to_owned(),
            "renewal-live/.env".to_owned(),
            "renewal-live/escape/secret.txt".to_owned(),
        ];
        let observed: Vec<_> = denied
            .iter()
            .map(|path| {
                (
                    path.clone(),
                    failure_code(resolve_blocking(&ctx, Some(path), None, None)),
                    failure_code(read_blocking(&ctx, path, None, None, None, 0, 64)),
                )
            })
            .collect();
        let foreign_relative = failure_code(read_blocking(
            &ctx,
            "foreign/secret.txt",
            None,
            None,
            None,
            0,
            64,
        ));
        let forged_id = failure_code(read_blocking(
            &ctx,
            "secret.txt",
            None,
            Some("worktree:foreign:secret.txt"),
            None,
            0,
            64,
        ));
        let own_read = read_blocking(&ctx, "renewal-live/report.txt", None, None, None, 0, 64)
            .map(|result| result.data);
        std::fs::remove_dir_all(root).unwrap();
        for (path, resolved, read) in observed {
            assert_eq!(
                (path.as_str(), resolved, read),
                (path.as_str(), Some(12), Some(12))
            );
        }
        assert_eq!(foreign_relative, Some(7));
        assert_eq!(forged_id, Some(12));
        assert_eq!(own_read.unwrap(), b"own");
    }

    fn list_for_test(
        context: &ArtifactContext,
        raw_path: Option<&str>,
        artifact_id: Option<&str>,
        subpath: Option<&str>,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<v5::SessionArtifactListResult, Failure> {
        list_blocking(
            context,
            ListQuery {
                raw_path,
                artifact_id,
                subpath,
                filter: None,
                kind: None,
                cursor,
                limit,
            },
        )
    }

    fn root_names(context: &ArtifactContext, path: &str) -> Vec<String> {
        let resolved = resolve_blocking(context, Some(path), None, None).unwrap();
        assert_eq!(lossless_utf8(&resolved.kind).unwrap(), "directory");
        let id = lossless_utf8(&resolved.artifact_id).unwrap();
        list_for_test(context, Some(path), Some(&id), None, None, 100)
            .unwrap()
            .items
            .iter()
            .map(|item| lossless_utf8(&item.path).unwrap())
            .collect()
    }

    #[test]
    fn the_own_task_folder_root_lists_only_what_its_subfolders_allow() {
        let root = temp_root("task-root-recorded");
        let tasks = root.join("tasks");
        let owner = tasks.join("ses_owner");
        std::fs::create_dir_all(owner.join("evidence")).unwrap();
        std::fs::write(owner.join("evidence").join("log.txt"), b"log").unwrap();
        std::fs::write(owner.join("notes.md"), b"notes").unwrap();
        std::fs::write(owner.join("unrecorded.txt"), b"no").unwrap();
        std::fs::write(owner.join("ledger.md"), b"no").unwrap();
        std::fs::write(root.join("outside.txt"), b"no").unwrap();
        std::os::unix::fs::symlink(root.join("outside.txt"), owner.join("linked.txt")).unwrap();
        std::os::unix::fs::symlink(&root, owner.join("linked-dir")).unwrap();
        let mut ctx = make_context("ses_owner", root.join("workspace"), tasks, &[], &[]);
        ctx.legacy_recorded_outputs = [
            "evidence/log.txt",
            "notes.md",
            "ledger.md",
            "linked.txt",
            "linked-dir/outside.txt",
        ]
        .into_iter()
        .map(|path| LegacyRecordedOutput::File(format!("~/.ycoding/data/tasks/ses_owner/{path}")))
        .collect();
        let path = "~/.ycoding/data/tasks/ses_owner/";

        assert_eq!(root_names(&ctx, path), ["evidence", "notes.md"]);
        let id = "task-path:ses_owner:";
        let read = read_blocking(&ctx, path, Some("notes.md"), Some(id), None, 0, 5).unwrap();
        assert_eq!(read.data, b"notes");
        for member in [
            "unrecorded.txt",
            "ledger.md",
            "linked.txt",
            "linked-dir/outside.txt",
            "../outside.txt",
        ] {
            assert!(
                read_blocking(&ctx, path, Some(member), Some(id), None, 0, 4).is_err(),
                "{member}"
            );
        }
        for escape in [
            "~/.ycoding/data/tasks/ses_owner/..",
            "~/.ycoding/data/tasks/ses_owner/evidence/..",
            "~/.ycoding/data/tasks/..",
            "~/.ycoding/data/tasks/",
        ] {
            assert!(
                resolve_blocking(&ctx, Some(escape), None, None).is_err(),
                "{escape}"
            );
        }
        assert!(list_for_test(&ctx, Some(path), None, Some(".."), None, 100).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_task_folder_root_is_refused_to_every_other_session_and_through_a_link() {
        let root = temp_root("task-root-other");
        let tasks = root.join("tasks");
        std::fs::create_dir_all(tasks.join("ses_child")).unwrap();
        std::fs::create_dir_all(tasks.join("ses_real")).unwrap();
        std::fs::write(tasks.join("ses_child").join("out.txt"), b"child").unwrap();
        std::fs::write(
            tasks.join("ses_child").join("artifacts.json"),
            r#"{"version":1,"ownerSessionID":"ses_child","sharedWith":["ses_owner"],"artifacts":[{"id":"out","path":"out.txt"}]}"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(tasks.join("ses_real"), tasks.join("ses_linked")).unwrap();
        let owner = make_context(
            "ses_owner",
            root.join("workspace"),
            tasks.clone(),
            &["ses_child"],
            &[],
        );
        let linked = make_context("ses_linked", root.join("workspace"), tasks, &[], &[]);
        for (context, path) in [
            (&owner, "~/.ycoding/data/tasks/ses_child/"),
            (&owner, "~/.ycoding/data/tasks/ses_real"),
            (&linked, "~/.ycoding/data/tasks/ses_linked/"),
        ] {
            assert_eq!(
                failure_code(resolve_blocking(context, Some(path), None, None)),
                Some(12),
                "{path}"
            );
            assert!(list_for_test(context, Some(path), None, None, None, 100).is_err());
        }
        assert!(resolve_blocking(&owner, None, Some("task-path:ses_child:"), None).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn opens_session_files_written_with_a_leading_dot_segment() {
        let root = temp_root("leading-dot");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("release-note.md"), b"alpha").unwrap();
        std::fs::write(workspace.join("x"), b"inside").unwrap();
        std::fs::write(root.join("x"), b"outside").unwrap();
        let ctx = make_context("ses_owner", workspace, root.join("tasks"), &[], &[]);

        for (path, expected) in [("./release-note.md", "alpha"), ("././x", "inside")] {
            let read = read_blocking(&ctx, path, None, None, None, 0, 64).unwrap();
            assert_eq!(read.data, expected.as_bytes(), "{path}");
        }
        for path in ["./../x", "./"] {
            assert!(
                resolve_blocking(&ctx, Some(path), None, None).is_err(),
                "{path}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_empty_own_task_folder_lists_nothing() {
        let root = temp_root("task-root-empty");
        let tasks = root.join("tasks");
        std::fs::create_dir_all(tasks.join("ses_owner")).unwrap();
        let ctx = make_context("ses_owner", root.join("workspace"), tasks, &[], &[]);
        assert!(root_names(&ctx, "~/.ycoding/data/tasks/ses_owner").is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_published_task_folder_root_lists_unexpired_entries_and_their_parents() {
        let root = temp_root("task-root-manifest");
        let tasks = root.join("tasks");
        let owner = tasks.join("ses_owner");
        std::fs::create_dir_all(owner.join("evidence").join("run1")).unwrap();
        std::fs::create_dir_all(owner.join("evidence").join("private")).unwrap();
        std::fs::write(owner.join("evidence").join("run1").join("a.txt"), b"a").unwrap();
        std::fs::write(owner.join("old.txt"), b"old").unwrap();
        std::fs::write(owner.join("unpublished.txt"), b"no").unwrap();
        std::fs::write(
            owner.join("artifacts.json"),
            r#"{"version":1,"ownerSessionID":"ses_owner","artifacts":[{"id":"run","path":"evidence/run1"},{"id":"old","path":"old.txt","expiresAt":1}]}"#,
        )
        .unwrap();
        let ctx = make_context("ses_owner", root.join("workspace"), tasks, &[], &[]);

        assert_eq!(
            root_names(&ctx, "~/.ycoding/data/tasks/ses_owner"),
            ["evidence"]
        );
        assert_eq!(
            root_names(&ctx, "~/.ycoding/data/tasks/ses_owner/evidence"),
            ["run1"]
        );
        for hidden in ["unpublished.txt", "evidence/private"] {
            let path = format!("~/.ycoding/data/tasks/ses_owner/{hidden}");
            assert!(
                resolve_blocking(&ctx, Some(&path), None, None).is_err(),
                "{hidden}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn published_directory_filters_private_outputs_in_every_view() {
        let root = temp_root("filtered");
        let tasks = root.join("tasks");
        let owner = tasks.join("ses_owner");
        let run = owner.join("report");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(owner.join("artifacts.json"), r#"{"version":1,"ownerSessionID":"ses_owner","artifacts":[{"id":"run","path":"report"}]}"#).unwrap();
        std::fs::write(run.join("frame.txt"), b"sample").unwrap();
        std::fs::write(run.join("private.key"), b"test").unwrap();
        let ctx = make_context("ses_owner", root.join("workspace"), tasks, &[], &[]);
        let id = Some("task:ses_owner:run");
        let page = list_for_test(&ctx, None, id, None, None, 100).unwrap();
        let denied = read_blocking(&ctx, "private.key", None, id, None, 0, 4).is_err();
        let allowed = read_blocking(&ctx, "frame.txt", None, id, None, 0, 6).unwrap();
        let selected = read_blocking(
            &ctx,
            run.to_str().unwrap(),
            Some("frame.txt"),
            id,
            None,
            1,
            3,
        );
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(page.total_count, 1);
        assert!(denied);
        assert_eq!(allowed.data, b"sample");
        assert_eq!(selected.unwrap().data, b"amp");
    }

    #[test]
    fn resolves_and_pages_312_evidence_items_exactly_once_with_missing_worktree() {
        let root = temp_root("312-items");
        let tasks = root.join("tasks");
        let missing_worktree = root.join("deleted-worktree");
        let run4 = tasks.join("ses_owner").join("evidence-run4-abc");
        let run5 = tasks.join("ses_owner").join("evidence-run5-def");
        std::fs::create_dir_all(&run4).unwrap();
        std::fs::create_dir_all(&run5).unwrap();

        std::fs::write(tasks.join("ses_owner").join("ledger.md"), b"private ledger").unwrap();
        std::fs::write(
            tasks.join("ses_owner").join("scratchpad.md"),
            b"private notes",
        )
        .unwrap();
        std::fs::write(run4.join(".hidden.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(run4.join("scratchpad.md"), b"nested private").unwrap();
        std::fs::write(run4.join("ledger.md"), b"nested ledger").unwrap();

        for i in 1..=28 {
            std::fs::write(
                run4.join(format!("video-{i:03}.mp4")),
                b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00",
            )
            .unwrap();
            std::fs::write(
                run4.join(format!("trace-{i:03}.trace.zip")),
                b"PK\x03\x04trace",
            )
            .unwrap();
        }
        for i in 1..=256 {
            std::fs::write(
                run4.join(format!("shot-{i:03}.png")),
                b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR",
            )
            .unwrap();
        }
        std::fs::write(run5.join("run5-only.png"), b"\x89PNG\r\n\x1a\n").unwrap();

        let ctx = make_context("ses_owner", missing_worktree, tasks.clone(), &[], &[]);

        assert!(
            resolve_blocking(
                &ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
                None,
                None,
            )
            .is_err()
        );

        let manifest = r#"{
            "version": 1,
            "ownerSessionID": "ses_owner",
            "artifacts": [
                {
                    "id": "run4",
                    "path": "evidence-run4-abc",
                    "runID": "run4",
                    "status": "ready"
                }
            ]
        }"#;
        std::fs::write(tasks.join("ses_owner").join("artifacts.json"), manifest).unwrap();

        let resolved = resolve_blocking(
            &ctx,
            Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            lossless_utf8(&resolved.kind).ok().as_deref(),
            Some("directory")
        );
        assert_eq!(
            lossless_utf8(&resolved.status).ok().as_deref(),
            Some("ready")
        );
        assert_eq!(resolved.entry_count, Some(312));
        let artifact_id = lossless_utf8(&resolved.artifact_id).unwrap();

        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            let page = list_for_test(&ctx, None, Some(&artifact_id), None, cursor.as_deref(), 100)
                .unwrap();
            assert_eq!(page.total_count, 312);
            pages += 1;
            for item in page.items {
                seen.push((
                    lossless_utf8(&item.name).unwrap(),
                    lossless_utf8(&item.kind).unwrap(),
                    lossless_utf8(&item.mime).unwrap(),
                ));
            }
            cursor = page.next_cursor.map(|c| lossless_utf8(&c).unwrap());
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(pages, 4);
        assert_eq!(seen.len(), 312);
        let unique: HashSet<&str> = seen.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(unique.len(), 312);
        assert!(!unique.contains("run5-only.png"));
        assert!(!unique.contains(".hidden.png"));
        assert!(!unique.contains("scratchpad.md"));
        assert!(!unique.contains("ledger.md"));
        assert_eq!(seen.iter().filter(|(_, k, _)| k == "video").count(), 28);
        assert_eq!(seen.iter().filter(|(_, k, _)| k == "trace").count(), 28);
        assert_eq!(seen.iter().filter(|(_, k, _)| k == "image").count(), 256);

        assert!(
            resolve_blocking(
                &ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run5-def/"),
                None,
                None
            )
            .is_err()
        );
        assert!(
            resolve_blocking(
                &ctx,
                Some("~/.ycoding/data/tasks/ses_owner/ledger.md"),
                None,
                None
            )
            .is_err()
        );
        assert!(
            resolve_blocking(
                &ctx,
                Some("~/.ycoding/data/tasks/ses_owner/scratchpad.md"),
                None,
                None
            )
            .is_err()
        );
        assert!(
            resolve_blocking(
                &ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/scratchpad.md"),
                None,
                None
            )
            .is_err()
        );
        assert!(
            resolve_blocking(
                &ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/ledger.md"),
                None,
                None
            )
            .is_err()
        );
        assert!(resolve_blocking(&ctx, Some("~/.ycoding/data/tasks/"), None, None).is_err());

        let unrelated = make_context(
            "ses_other",
            root.join("other"),
            tasks.clone(),
            &[],
            &["ses_owner"],
        );
        assert!(
            resolve_blocking(
                &unrelated,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
                None,
                None,
            )
            .is_err()
        );
        assert!(list_for_test(&unrelated, None, Some(&artifact_id), None, None, 50).is_err());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn enforces_same_size_revision_change_and_manifest_sharing_and_expiry() {
        let root = temp_root("rev-and-manifest");
        let tasks = root.join("tasks");
        let child_dir = tasks.join("ses_child");
        let report_dir = child_dir.join("evidence-run4-report");
        let private_dir = child_dir.join("evidence-private");
        std::fs::create_dir_all(report_dir.join("assets")).unwrap();
        std::fs::create_dir_all(&private_dir).unwrap();
        let file_path = report_dir.join("assets").join("frame.bin");
        std::fs::write(&file_path, b"AAAA1111").unwrap();
        std::fs::write(
            report_dir.join("index.html"),
            b"<html><body>ok</body></html>",
        )
        .unwrap();
        std::fs::write(private_dir.join("note.txt"), b"child only").unwrap();

        let manifest = r#"{
            "version": 1,
            "ownerSessionID": "ses_child",
            "artifacts": [
                {
                    "id": "run4",
                    "path": "evidence-run4-report",
                    "runID": "run4",
                    "status": "ready",
                    "sharedWithParent": true,
                    "reportEntry": "index.html"
                },
                {
                    "id": "private-run",
                    "path": "evidence-private",
                    "status": "ready"
                },
                {
                    "id": "expired-run",
                    "path": "evidence-run4-report",
                    "status": "ready",
                    "expiresAt": 1
                }
            ]
        }"#;
        std::fs::write(child_dir.join("artifacts.json"), manifest).unwrap();

        let parent_ctx = make_context(
            "ses_parent",
            root.join("parent"),
            tasks.clone(),
            &["ses_child"],
            &[],
        );
        let resolved =
            resolve_blocking(&parent_ctx, None, Some("task:ses_child:run4"), None).unwrap();
        assert_eq!(
            resolved
                .report_entry
                .as_ref()
                .map(|v| lossless_utf8(v).unwrap())
                .as_deref(),
            Some("index.html")
        );
        assert!(
            resolve_blocking(&parent_ctx, None, Some("task:ses_child:private-run"), None).is_err()
        );

        let first = read_blocking(
            &parent_ctx,
            "assets/frame.bin",
            None,
            Some("task:ses_child:run4"),
            None,
            0,
            4,
        )
        .unwrap();
        assert_eq!(first.data, b"AAAA");
        let rev1 = lossless_utf8(&first.revision.unwrap()).unwrap();

        std::fs::write(&file_path, b"BBBB2222").unwrap();
        let stale = read_blocking(
            &parent_ctx,
            "assets/frame.bin",
            None,
            Some("task:ses_child:run4"),
            Some(&rev1),
            4,
            4,
        );
        assert!(stale.is_err());

        let child_ctx = make_context("ses_child", root.join("child"), tasks.clone(), &[], &[]);
        let expired =
            resolve_blocking(&child_ctx, None, Some("task:ses_child:expired-run"), None).unwrap();
        assert_eq!(
            lossless_utf8(&expired.status).ok().as_deref(),
            Some("expired")
        );
        assert!(
            read_blocking(
                &child_ctx,
                "index.html",
                None,
                Some("task:ses_child:expired-run"),
                None,
                0,
                16
            )
            .is_err()
        );

        std::fs::write(root.join("secret.txt"), b"secret").unwrap();
        std::os::unix::fs::symlink(root.join("secret.txt"), report_dir.join("escape.txt")).unwrap();
        assert!(
            read_blocking(
                &parent_ctx,
                "escape.txt",
                None,
                Some("task:ses_child:run4"),
                None,
                0,
                16
            )
            .is_err()
        );

        let forged_dir = tasks.join("ses_forged");
        std::fs::create_dir_all(forged_dir.join("out")).unwrap();
        std::fs::write(forged_dir.join("out").join("a.txt"), b"x").unwrap();
        std::fs::write(
            forged_dir.join("artifacts.json"),
            r#"{"ownerSessionID":"ses_child","artifacts":[{"id":"a","path":"out","sharedWith":["ses_parent"]}]}"#,
        )
        .unwrap();
        assert!(resolve_blocking(&parent_ctx, None, Some("task:ses_forged:a"), None).is_err());

        let unrecorded_dir = tasks.join("ses_ghost");
        std::fs::create_dir_all(unrecorded_dir.join("out")).unwrap();
        std::fs::write(unrecorded_dir.join("out").join("a.txt"), b"x").unwrap();
        std::fs::write(
            unrecorded_dir.join("artifacts.json"),
            r#"{"ownerSessionID":"ses_ghost","artifacts":[{"id":"a","path":"out","sharedWith":["ses_parent"]}]}"#,
        )
        .unwrap();
        assert!(resolve_blocking(&parent_ctx, None, Some("task:ses_ghost:a"), None).is_err());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_reconnected_reader_resumes_a_task_file_at_its_offset_under_the_same_revision() {
        let root = temp_root("reconnect-position");
        let tasks = root.join("tasks");
        let owner_dir = tasks.join("ses_owner");
        std::fs::create_dir_all(&owner_dir).unwrap();
        let file_path = owner_dir.join("notes.txt");
        std::fs::write(&file_path, b"0123456789abcdef").unwrap();
        std::fs::write(
            owner_dir.join("artifacts.json"),
            r#"{"version":1,"ownerSessionID":"ses_owner","artifacts":[{"id":"notes","path":"notes.txt","status":"ready"}]}"#,
        )
        .unwrap();
        let session = || make_context("ses_owner", root.join("session"), tasks.clone(), &[], &[]);

        let first = resolve_blocking(&session(), None, Some("task:ses_owner:notes"), None).unwrap();
        let head = read_blocking(
            &session(),
            "notes.txt",
            None,
            Some("task:ses_owner:notes"),
            None,
            0,
            8,
        )
        .unwrap();
        assert_eq!(head.data, b"01234567");
        let revision = lossless_utf8(&head.revision.unwrap()).unwrap();
        assert_eq!(lossless_utf8(&first.revision).unwrap(), revision);

        let again = resolve_blocking(&session(), None, Some("task:ses_owner:notes"), None).unwrap();
        assert_eq!(
            lossless_utf8(&again.artifact_id).unwrap(),
            lossless_utf8(&first.artifact_id).unwrap()
        );
        assert_eq!(lossless_utf8(&again.revision).unwrap(), revision);
        let tail = read_blocking(
            &session(),
            "notes.txt",
            None,
            Some("task:ses_owner:notes"),
            Some(&revision),
            8,
            8,
        )
        .unwrap();
        assert_eq!(tail.data, b"89abcdef");

        std::fs::write(&file_path, b"ZZZZZZZZZZZZZZZZ").unwrap();
        assert!(
            read_blocking(
                &session(),
                "notes.txt",
                None,
                Some("task:ses_owner:notes"),
                Some(&revision),
                8,
                8
            )
            .is_err()
        );

        let stranger = make_context("ses_stranger", root.join("other"), tasks.clone(), &[], &[]);
        assert!(resolve_blocking(&stranger, None, Some("task:ses_owner:notes"), None).is_err());

        std::fs::remove_dir_all(root).unwrap();
    }

    fn connector_code(result: Result<impl Sized, Failure>) -> Option<(i32, &'static str)> {
        match result {
            Err(Failure::Connector { code, message }) => Some((code, message)),
            _ => None,
        }
    }

    #[test]
    fn mesh_artifacts_resolve_only_from_the_sessions_own_manifest() {
        let root = temp_root("mesh");
        let tasks = root.join("tasks");
        let owner_dir = tasks.join("ses_owner");
        std::fs::create_dir_all(owner_dir.join("meshes")).unwrap();
        let bytes = [7u8; 84];
        std::fs::write(owner_dir.join("meshes").join("cold-plate.stl"), bytes).unwrap();
        std::fs::write(owner_dir.join("meshes").join("notes.txt"), b"not a mesh").unwrap();
        std::fs::write(
            owner_dir.join("artifacts.json"),
            r#"{"ownerSessionID":"ses_owner","artifacts":[
                {"id":"cold-plate","path":"meshes/cold-plate.stl"},
                {"id":"notes","path":"meshes/notes.txt"}
            ]}"#,
        )
        .unwrap();
        let hidden_dir = tasks.join("ses_hidden");
        std::fs::create_dir_all(hidden_dir.join("meshes")).unwrap();
        std::fs::write(hidden_dir.join("meshes").join(".plate.stl"), bytes).unwrap();
        std::fs::write(
            hidden_dir.join("artifacts.json"),
            r#"{"ownerSessionID":"ses_hidden","artifacts":[{"id":"plate","path":"meshes/.plate.stl"}]}"#,
        )
        .unwrap();
        let forged_dir = tasks.join("ses_viewer");
        std::fs::create_dir_all(&forged_dir).unwrap();
        std::fs::write(
            forged_dir.join("artifacts.json"),
            r#"{"ownerSessionID":"ses_owner","artifacts":[{"id":"cold-plate","path":"../ses_owner/meshes/cold-plate.stl"}]}"#,
        )
        .unwrap();
        let owner = make_context("ses_owner", root.join("owner"), tasks.clone(), &[], &[]);
        let viewer = make_context(
            "ses_viewer",
            root.join("viewer"),
            tasks.clone(),
            &[],
            &["ses_owner"],
        );
        let hidden = make_context("ses_hidden", root.join("hidden"), tasks.clone(), &[], &[]);
        let stranger = make_context(
            "ses_stranger",
            root.join("stranger"),
            tasks.clone(),
            &[],
            &[],
        );

        let resolved = resolve_blocking(&owner, None, Some("mesh:cold-plate"), None).unwrap();
        assert_eq!(
            lossless_utf8(&resolved.artifact_id).unwrap(),
            "task:ses_owner:cold-plate"
        );
        assert_eq!(resolved.size, 84);
        let read = read_blocking(
            &owner,
            "cold-plate",
            None,
            Some("mesh:cold-plate"),
            None,
            0,
            84,
        )
        .unwrap();
        assert_eq!(read.data, bytes);

        assert_eq!(
            connector_code(resolve_blocking(&owner, None, Some("mesh:fan-blade"), None)),
            Some((7, "Artifact not found"))
        );
        assert_eq!(
            connector_code(resolve_blocking(
                &stranger,
                None,
                Some("mesh:cold-plate"),
                None
            )),
            Some((7, "Artifact not found"))
        );

        assert_eq!(
            connector_code(resolve_blocking(&owner, None, Some("mesh:notes"), None)),
            Some((12, "Artifact is not a mesh"))
        );
        assert_eq!(
            connector_code(read_blocking(
                &owner,
                "notes",
                None,
                Some("mesh:notes"),
                None,
                0,
                8
            )),
            Some((12, "Artifact is not a mesh"))
        );
        assert_eq!(
            connector_code(resolve_blocking(&hidden, None, Some("mesh:plate"), None)),
            Some((12, "Artifact path is not allowed"))
        );
        assert_eq!(
            connector_code(resolve_blocking(
                &viewer,
                None,
                Some("mesh:cold-plate"),
                None
            )),
            Some((12, "Artifact path is not allowed"))
        );
        assert_eq!(
            connector_code(resolve_blocking(
                &owner,
                None,
                Some("mesh:../ses_owner/x"),
                None
            )),
            Some((1, "Invalid artifactID"))
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    fn make_file_change(session_id: &str, path: &str) -> FileChange {
        FileChange {
            session_id: LosslessString::from(session_id),
            path: LosslessString::from(path),
            patch: LosslessString::from(""),
            additions: 1,
            deletions: 0,
            latest_seq: 1,
        }
    }

    fn decode_content(json: &str) -> session_message::AssistantContent {
        use ycoding_core::ycoding_schema::{DomainDecode, JsonPath};
        let value = parse_json(json).unwrap();
        session_message::AssistantContent::decode_at(&value, &JsonPath::default()).unwrap()
    }

    #[test]
    fn legacy_evidence_allows_only_precisely_recorded_owner_outputs_when_manifest_absent() {
        let root = temp_root("legacy-recorded");
        let tasks = root.join("tasks");
        let missing_worktree = root.join("deleted-worktree");
        let owner_dir = tasks.join("ses_owner");
        let run4 = owner_dir.join("evidence-run4-abc");
        let run4_nested = run4.join("nested");
        let run5 = owner_dir.join("evidence-run5-def");
        let recorded_dir = owner_dir.join("recorded-dir");
        let text_only_dir = owner_dir.join("text-only-dir");
        std::fs::create_dir_all(&run4_nested).unwrap();
        std::fs::create_dir_all(&run5).unwrap();
        std::fs::create_dir_all(&recorded_dir).unwrap();
        std::fs::create_dir_all(&text_only_dir).unwrap();

        std::fs::write(owner_dir.join("ledger.md"), b"owner ledger").unwrap();
        std::fs::write(owner_dir.join("scratchpad.md"), b"owner scratchpad").unwrap();
        std::fs::write(run4.join(".hidden.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(run4.join("ledger.md"), b"nested ledger").unwrap();
        std::fs::write(run4.join("private.key"), b"secret key").unwrap();
        std::fs::write(run4.join("unrecorded.txt"), b"not recorded").unwrap();
        std::fs::write(run4.join("patched.txt"), b"patched ok").unwrap();
        std::fs::write(run4.join("deleted.txt"), b"was deleted").unwrap();
        std::fs::write(run4.join("single.html"), b"<html>single</html>").unwrap();
        std::fs::write(run4.join("unrecorded.js"), b"console.log('nope')").unwrap();
        std::fs::write(run4_nested.join("child.txt"), b"nested ok").unwrap();
        std::fs::write(run4_nested.join("unrecorded-nested.txt"), b"nested nope").unwrap();
        std::fs::write(run5.join("run5-only.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(recorded_dir.join("report.html"), b"<html>ok</html>").unwrap();
        std::fs::write(recorded_dir.join("asset.js"), b"console.log(1)").unwrap();
        std::fs::write(recorded_dir.join("private.pem"), b"secret pem").unwrap();
        std::fs::write(text_only_dir.join("leaked.txt"), b"text only").unwrap();

        let mut changes = vec![
            make_file_change("ses_owner", &owner_dir.join("ledger.md").to_string_lossy()),
            make_file_change("ses_owner", &run4.join("private.key").to_string_lossy()),
            make_file_change(
                "ses_owner",
                &run4_nested.join("child.txt").to_string_lossy(),
            ),
            make_file_change("ses_sibling", &run5.join("run5-only.png").to_string_lossy()),
        ];
        for i in 1..=28 {
            let video = run4.join(format!("video-{i:03}.mp4"));
            let trace = run4.join(format!("trace-{i:03}.trace.zip"));
            std::fs::write(&video, b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00").unwrap();
            std::fs::write(&trace, b"PK\x03\x04trace").unwrap();
            if i > 1 {
                changes.push(make_file_change("ses_owner", &video.to_string_lossy()));
            }
            changes.push(make_file_change("ses_owner", &trace.to_string_lossy()));
        }
        for i in 1..=256 {
            let shot = run4.join(format!("shot-{i:03}.png"));
            std::fs::write(&shot, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").unwrap();
            if i < 256 {
                changes.push(make_file_change("ses_owner", &shot.to_string_lossy()));
            }
        }

        let video1_uri = format!("file://{}", run4.join("video-001.mp4").to_string_lossy());
        let shot256_path = run4.join("shot-256.png").to_string_lossy().into_owned();
        let patched_path = run4.join("patched.txt").to_string_lossy().into_owned();
        let deleted_path = run4.join("deleted.txt").to_string_lossy().into_owned();
        let single_html_path = run4.join("single.html").to_string_lossy().into_owned();
        let leaked_path = text_only_dir
            .join("leaked.txt")
            .to_string_lossy()
            .into_owned();
        let recorded_dir_path = recorded_dir.to_string_lossy().into_owned();
        let contents = vec![
            decode_content(&format!(
                r#"{{"type":"text","text":"See {leaked_path} and ~/.ycoding/data/tasks/ses_owner/evidence-run5-def/"}}"#
            )),
            decode_content(&format!(
                r#"{{"type":"tool","id":"call_err","name":"write","state":{{"status":"error","input":{{"path":"{leaked_path}"}},"content":[{{"type":"text","text":"failed {leaked_path}"}}],"structured":{{"operation":"write","target":"{leaked_path}","resource":"{leaked_path}"}},"error":{{"type":"tool_error","message":"failed"}}}},"time":{{"created":1,"completed":2}}}}"#
            )),
            decode_content(&format!(
                r#"{{"type":"tool","id":"call_read","name":"read","state":{{"status":"completed","input":{{"path":"{leaked_path}"}},"content":[{{"type":"text","text":"contents"}}],"structured":{{"path":"{leaked_path}"}}}},"time":{{"created":1,"completed":2}}}}"#
            )),
            decode_content(&format!(
                r#"{{"type":"tool","id":"call_text","name":"shell","state":{{"status":"completed","input":{{"command":"echo {leaked_path}"}},"content":[{{"type":"text","text":"wrote {leaked_path}"}}],"structured":{{"truncated":false,"exit":0}}}},"time":{{"created":1,"completed":2}}}}"#
            )),
            decode_content(&format!(
                r#"{{"type":"tool","id":"call_write","name":"write","state":{{"status":"completed","input":{{"path":"{shot256_path}"}},"content":[{{"type":"text","text":"ok"}}],"structured":{{"operation":"write","target":"{shot256_path}","resource":"{shot256_path}","existed":false}}}},"time":{{"created":1,"completed":2}}}}"#
            )),
            decode_content(&format!(
                r#"{{"type":"tool","id":"call_file","name":"capture","state":{{"status":"completed","input":{{}},"content":[{{"type":"file","uri":"{video1_uri}","mime":"video/mp4"}}],"structured":{{}}}},"time":{{"created":1,"completed":2}}}}"#
            )),
            decode_content(&format!(
                r#"{{"type":"tool","id":"call_dir","name":"playwright","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"evidenceDir":"{recorded_dir_path}"}}}},"time":{{"created":1,"completed":2}}}}"#
            )),
            decode_content(&format!(
                r#"{{"type":"tool","id":"call_patch","name":"patch","state":{{"status":"completed","input":{{}},"content":[],"structured":{{"applied":[{{"type":"add","resource":"{patched_path}","target":"{patched_path}"}},{{"type":"delete","resource":"{deleted_path}","target":"{deleted_path}"}}],"files":[{{"file":"{single_html_path}","status":"added"}},{{"file":"{deleted_path}","status":"deleted"}}]}}}},"time":{{"created":1,"completed":2}}}}"#
            )),
        ];

        let legacy = collect_legacy_outputs_for_test("ses_owner", &changes, &contents);
        let mut owner_ctx = make_context("ses_owner", missing_worktree, tasks.clone(), &[], &[]);
        owner_ctx.legacy_recorded_outputs = legacy.clone();

        let resolved = resolve_blocking(
            &owner_ctx,
            Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            lossless_utf8(&resolved.kind).ok().as_deref(),
            Some("directory")
        );
        assert_eq!(resolved.entry_count, Some(315));
        let artifact_id = lossless_utf8(&resolved.artifact_id).unwrap();

        let mut seen = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page = list_for_test(
                &owner_ctx,
                None,
                Some(&artifact_id),
                None,
                cursor.as_deref(),
                60,
            )
            .unwrap();
            assert_eq!(page.total_count, 315);
            for item in page.items {
                seen.push(lossless_utf8(&item.name).unwrap());
            }
            match page.next_cursor {
                Some(next) => cursor = Some(lossless_utf8(&next).unwrap()),
                None => break,
            }
        }
        assert_eq!(seen.len(), 315);
        assert!(seen.iter().any(|name| name == "nested"));
        assert!(seen.iter().any(|name| name == "patched.txt"));
        assert!(seen.iter().any(|name| name == "single.html"));
        assert!(!seen.iter().any(|name| {
            matches!(
                name.as_str(),
                "unrecorded.txt" | "private.key" | "ledger.md" | "deleted.txt" | "unrecorded.js"
            )
        }));

        let nested_page = list_for_test(
            &owner_ctx,
            None,
            Some(&artifact_id),
            Some("nested"),
            None,
            50,
        )
        .unwrap();
        assert_eq!(nested_page.total_count, 1);
        assert_eq!(
            lossless_utf8(&nested_page.items[0].name).unwrap(),
            "child.txt"
        );

        assert!(
            read_blocking(
                &owner_ctx,
                run4.to_str().unwrap(),
                Some("shot-256.png"),
                Some(&artifact_id),
                None,
                0,
                8
            )
            .is_ok()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                run4.to_str().unwrap(),
                Some("video-001.mp4"),
                Some(&artifact_id),
                None,
                0,
                8
            )
            .is_ok()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                run4.to_str().unwrap(),
                Some("nested/child.txt"),
                Some(&artifact_id),
                None,
                0,
                8
            )
            .is_ok()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                run4.to_str().unwrap(),
                Some("nested/unrecorded-nested.txt"),
                Some(&artifact_id),
                None,
                0,
                8
            )
            .is_err()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                run4.to_str().unwrap(),
                Some("unrecorded.txt"),
                Some(&artifact_id),
                None,
                0,
                8
            )
            .is_err()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                run4.to_str().unwrap(),
                Some("private.key"),
                Some(&artifact_id),
                None,
                0,
                8
            )
            .is_err()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                run4.to_str().unwrap(),
                Some("patched.txt"),
                Some(&artifact_id),
                None,
                0,
                8
            )
            .is_ok()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                run4.to_str().unwrap(),
                Some("deleted.txt"),
                Some(&artifact_id),
                None,
                0,
                8
            )
            .is_err()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                "~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/single.html",
                Some("unrecorded.js"),
                None,
                None,
                0,
                16
            )
            .is_err()
        );

        assert!(
            resolve_blocking(
                &owner_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/recorded-dir/"),
                None,
                None
            )
            .is_ok()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                "~/.ycoding/data/tasks/ses_owner/recorded-dir/report.html",
                None,
                None,
                None,
                0,
                16
            )
            .is_ok()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                "~/.ycoding/data/tasks/ses_owner/recorded-dir/report.html",
                Some("asset.js"),
                None,
                None,
                0,
                16
            )
            .is_ok()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                "~/.ycoding/data/tasks/ses_owner/recorded-dir/private.pem",
                None,
                None,
                None,
                0,
                16
            )
            .is_err()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                "~/.ycoding/data/tasks/ses_owner/recorded-dir/report.html",
                Some("private.pem"),
                None,
                None,
                0,
                16
            )
            .is_err()
        );

        assert!(
            resolve_blocking(
                &owner_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run5-def/"),
                None,
                None
            )
            .is_err()
        );
        assert!(
            resolve_blocking(
                &owner_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/text-only-dir/leaked.txt"),
                None,
                None
            )
            .is_err()
        );
        assert!(
            resolve_blocking(
                &owner_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/ledger.md"),
                None,
                None
            )
            .is_err()
        );

        let mut sibling_ctx = make_context(
            "ses_sibling",
            root.join("sibling"),
            tasks.clone(),
            &[],
            &["ses_owner"],
        );
        sibling_ctx.legacy_recorded_outputs = legacy.clone();
        assert!(
            resolve_blocking(
                &sibling_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
                None,
                None
            )
            .is_err()
        );
        assert!(
            resolve_blocking(
                &sibling_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/recorded-dir/"),
                None,
                None
            )
            .is_err()
        );

        let mut parent_ctx = make_context(
            "ses_parent",
            root.join("parent"),
            tasks.clone(),
            &["ses_owner"],
            &["ses_owner"],
        );
        parent_ctx.legacy_recorded_outputs = legacy;
        assert!(
            resolve_blocking(
                &parent_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
                None,
                None
            )
            .is_err()
        );

        std::fs::write(owner_dir.join("artifacts.json"), b"{malformed").unwrap();
        assert!(
            resolve_blocking(
                &owner_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
                None,
                None
            )
            .is_err()
        );
        assert!(list_for_test(&owner_ctx, None, Some(&artifact_id), None, None, 50).is_err());

        std::fs::write(
            owner_dir.join("artifacts.json"),
            r#"{"version":1,"ownerSessionID":"ses_owner","artifacts":[{"id":"other","path":"recorded-dir"}]}"#,
        )
        .unwrap();
        assert!(
            resolve_blocking(
                &owner_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
                None,
                None
            )
            .is_err()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                run4.to_str().unwrap(),
                Some("shot-256.png"),
                Some(&artifact_id),
                None,
                0,
                8
            )
            .is_err()
        );

        std::fs::write(
            owner_dir.join("artifacts.json"),
            r#"{"version":1,"ownerSessionID":"ses_owner","artifacts":[{"id":"run4","path":"evidence-run4-abc","expiresAt":1}]}"#,
        )
        .unwrap();
        let expired = resolve_blocking(
            &owner_ctx,
            Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            lossless_utf8(&expired.status).ok().as_deref(),
            Some("expired")
        );
        assert!(
            list_for_test(
                &owner_ctx,
                Some("~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/"),
                None,
                None,
                None,
                50
            )
            .is_err()
        );
        assert!(
            read_blocking(
                &owner_ctx,
                "~/.ycoding/data/tasks/ses_owner/evidence-run4-abc/shot-256.png",
                None,
                None,
                None,
                0,
                8
            )
            .is_err()
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn per_page_and_per_range_revisions_detect_same_size_replacement_even_with_same_mtime() {
        let root = temp_root("same-size-mtime");
        let tasks = root.join("tasks");
        let owner_dir = tasks.join("ses_owner");
        let report_dir = owner_dir.join("report");
        std::fs::create_dir_all(&report_dir).unwrap();
        for i in 1..=5 {
            std::fs::write(report_dir.join(format!("a-{i:02}.txt")), b"AAAA1111").unwrap();
        }
        std::fs::write(
            owner_dir.join("artifacts.json"),
            r#"{"version":1,"ownerSessionID":"ses_owner","artifacts":[{"id":"run","path":"report"}]}"#,
        )
        .unwrap();

        let ctx = make_context("ses_owner", root.join("workspace"), tasks, &[], &[]);
        let id = Some("task:ses_owner:run");
        let page1 = list_for_test(&ctx, None, id, None, None, 2).unwrap();
        let list_rev_1 = lossless_utf8(&page1.revision).unwrap();
        let cursor1 = lossless_utf8(&page1.next_cursor.unwrap()).unwrap();
        let a1_list_rev = lossless_utf8(&page1.items[0].revision).unwrap();
        let a1_read = read_blocking(&ctx, "a-01.txt", None, id, None, 0, 4).unwrap();
        assert_eq!(
            a1_list_rev,
            lossless_utf8(&a1_read.revision.unwrap()).unwrap()
        );

        let target_path = report_dir.join("a-03.txt");
        let original_mtime = std::fs::metadata(&target_path).unwrap().modified().unwrap();
        let first_range = read_blocking(&ctx, "a-03.txt", None, id, None, 0, 4).unwrap();
        assert_eq!(first_range.data, b"AAAA");
        let rev_a3_1 = lossless_utf8(&first_range.revision.unwrap()).unwrap();

        {
            use std::io::Write;
            let mut file = File::options().write(true).open(&target_path).unwrap();
            file.write_all(b"BBBB2222").unwrap();
            file.sync_all().unwrap();
            file.set_modified(original_mtime).unwrap();
        }

        let page2 = list_for_test(&ctx, None, id, None, Some(&cursor1), 2).unwrap();
        let list_rev_2 = lossless_utf8(&page2.revision).unwrap();
        assert_ne!(list_rev_2, list_rev_1);
        let a3_entry = page2
            .items
            .iter()
            .find(|item| lossless_utf8(&item.name).unwrap() == "a-03.txt")
            .unwrap();
        let rev_a3_2 = lossless_utf8(&a3_entry.revision).unwrap();
        assert_ne!(rev_a3_2, rev_a3_1);

        let stale = read_blocking(&ctx, "a-03.txt", None, id, Some(&rev_a3_1), 4, 4);
        assert!(stale.is_err());

        let fresh = read_blocking(&ctx, "a-03.txt", None, id, Some(&rev_a3_2), 0, 8).unwrap();
        assert_eq!(fresh.data, b"BBBB2222");

        let large_path = report_dir.join("large.bin");
        let mut large_bytes = vec![b'X'; 300 * 1024];
        std::fs::write(&large_path, &large_bytes).unwrap();
        let large_mtime = std::fs::metadata(&large_path).unwrap().modified().unwrap();
        let large_first = read_blocking(&ctx, "large.bin", None, id, None, 0, 8).unwrap();
        let large_rev_1 = lossless_utf8(&large_first.revision.unwrap()).unwrap();
        large_bytes[150 * 1024] = b'Y';
        {
            use std::io::Write;
            let mut file = File::options().write(true).open(&large_path).unwrap();
            file.write_all(&large_bytes).unwrap();
            file.sync_all().unwrap();
            file.set_modified(large_mtime).unwrap();
        }
        assert!(read_blocking(&ctx, "large.bin", None, id, Some(&large_rev_1), 0, 8).is_err());
        let large_second = read_blocking(&ctx, "large.bin", None, id, None, 150 * 1024, 4).unwrap();
        assert_eq!(large_second.data[0], b'Y');
        assert_ne!(
            lossless_utf8(&large_second.revision.unwrap()).unwrap(),
            large_rev_1
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn post_revocation_blocks_immediately_without_stale_visibility() {
        let root = temp_root("post-revocation");
        let tasks = root.join("tasks");
        let child_dir = tasks.join("ses_child");
        let report_dir = child_dir.join("report");
        std::fs::create_dir_all(&report_dir).unwrap();
        std::fs::write(report_dir.join("a-01.txt"), b"AAAA1111").unwrap();
        std::fs::write(report_dir.join("a-02.txt"), b"BBBB2222").unwrap();
        std::fs::write(report_dir.join("unrecorded.txt"), b"CCCC3333").unwrap();

        std::fs::write(
            child_dir.join("artifacts.json"),
            r#"{"version":1,"ownerSessionID":"ses_child","artifacts":[{"id":"run","path":"report","sharedWithParent":true}]}"#,
        )
        .unwrap();

        let parent_ctx = make_context(
            "ses_parent",
            root.join("parent"),
            tasks.clone(),
            &["ses_child"],
            &[],
        );
        let id = Some("task:ses_child:run");
        assert!(resolve_blocking(&parent_ctx, None, id, None).is_ok());
        let page1 = list_for_test(&parent_ctx, None, id, None, None, 1).unwrap();
        let cursor1 = lossless_utf8(&page1.next_cursor.unwrap()).unwrap();
        assert!(read_blocking(&parent_ctx, "a-01.txt", None, id, None, 0, 4).is_ok());

        std::fs::write(
            child_dir.join("artifacts.json"),
            r#"{"version":1,"ownerSessionID":"ses_child","artifacts":[{"id":"run","path":"report","sharedWithParent":false}]}"#,
        )
        .unwrap();
        assert!(resolve_blocking(&parent_ctx, None, id, None).is_err());
        assert!(list_for_test(&parent_ctx, None, id, None, Some(&cursor1), 1).is_err());
        assert!(read_blocking(&parent_ctx, "a-01.txt", None, id, None, 4, 4).is_err());

        let mut owner_ctx = make_context("ses_child", root.join("child"), tasks.clone(), &[], &[]);
        owner_ctx.legacy_recorded_outputs = vec![LegacyRecordedOutput::File(
            report_dir.join("a-01.txt").to_string_lossy().into_owned(),
        )];
        let before = list_for_test(
            &owner_ctx,
            Some("~/.ycoding/data/tasks/ses_child/report/"),
            None,
            None,
            None,
            10,
        )
        .unwrap();
        assert_eq!(before.total_count, 3);

        std::fs::remove_file(child_dir.join("artifacts.json")).unwrap();
        let after = list_for_test(
            &owner_ctx,
            Some("~/.ycoding/data/tasks/ses_child/report/"),
            None,
            None,
            None,
            10,
        )
        .unwrap();
        assert_eq!(after.total_count, 1);
        assert_eq!(lossless_utf8(&after.items[0].name).unwrap(), "a-01.txt");
        assert!(
            read_blocking(
                &owner_ctx,
                "~/.ycoding/data/tasks/ses_child/report/unrecorded.txt",
                None,
                None,
                None,
                0,
                8
            )
            .is_err()
        );

        std::fs::remove_dir_all(root).unwrap();
    }
}
