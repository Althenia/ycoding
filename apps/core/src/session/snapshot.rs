use super::revert::{SnapshotFailure, Snapshots};
use crate::platform::git::{Repository, Service, beyond_link};
use ring::digest;
use std::{
    collections::BTreeSet,
    fmt::Display,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use ycoding_schema::{file_diff, schema::RelativePath, snapshot};

const MAXIMUM_UNTRACKED_FILE_BYTES: u64 = 2 * 1024 * 1024;
const DIFF_CONTEXT: usize = 3;
const UNSAVED: &str = "ycoding-unsaved";
const LEFT_OUT: &str = "ycoding-left-out";
const SEALED: &str = "linked!";
const OFF: &str = "snapshots are turned off";
const NOT_GIT: &str = "the folder is not a Git repository";

pub struct GitSnapshots {
    git: Arc<Service>,
    data: PathBuf,
    project_id: String,
    project_directory: PathBuf,
    directory: PathBuf,
    enabled: bool,
    repositories: OnceLock<Repositories>,
    discovering: Mutex<()>,
    failed: Mutex<Option<String>>,
}

struct Repositories {
    source: Repository,
    snapshot: Repository,
    scope: String,
}

impl GitSnapshots {
    pub fn new(
        git: Arc<Service>,
        data: PathBuf,
        project_id: String,
        project_directory: PathBuf,
        directory: PathBuf,
        enabled: bool,
    ) -> Self {
        Self {
            git,
            data,
            project_id,
            project_directory,
            directory,
            enabled,
            repositories: OnceLock::new(),
            discovering: Mutex::new(()),
            failed: Mutex::new(None),
        }
    }

    fn repositories(&self, operation: &'static str) -> Result<&Repositories, SnapshotFailure> {
        let _discovering = self
            .discovering
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(found) = self.repositories.get() {
            return Ok(found);
        }
        let found = self.discover().map_err(|cause| SnapshotFailure {
            operation,
            message: cause.message,
        })?;
        Ok(self.repositories.get_or_init(|| found))
    }

    fn discover(&self) -> Result<Repositories, SnapshotFailure> {
        let discover = |directory: &Path| {
            self.git
                .discover(directory)
                .map_err(|cause| failure("capture", cause))
        };
        let source = match discover(&self.project_directory)? {
            Some(source) => source,
            None => discover(&self.directory)?.ok_or_else(|| failure("capture", NOT_GIT))?,
        };
        let worktree =
            fs::canonicalize(&source.worktree).map_err(|cause| failure("capture", cause))?;
        let git_directory = snapshot_directory(&self.data, &self.project_id, &worktree);
        if git_directory.join("HEAD").exists() {
            self.set_aside_mismatched(&source, &worktree, &git_directory)?;
        }
        let snapshot = if git_directory.join("HEAD").exists() {
            Repository {
                worktree: worktree.clone(),
                git_directory: git_directory.clone(),
                common_directory: git_directory,
            }
        } else {
            self.git
                .create_repository(&worktree, &git_directory, Some(&source))
                .map_err(|cause| failure("capture", cause))?
        };
        let location =
            fs::canonicalize(&self.directory).map_err(|cause| failure("capture", cause))?;
        let relative = location
            .strip_prefix(&worktree)
            .map_err(|_| failure("capture", "Location is outside the project"))?;
        let scope = relative.to_string_lossy().replace('\\', "/");
        Ok(Repositories {
            source,
            snapshot,
            scope: if scope.is_empty() { ".".into() } else { scope },
        })
    }
}

impl GitSnapshots {
    fn set_aside_mismatched(
        &self,
        source: &Repository,
        worktree: &Path,
        git_directory: &Path,
    ) -> Result<(), SnapshotFailure> {
        let existing = Repository {
            worktree: worktree.to_path_buf(),
            git_directory: git_directory.to_path_buf(),
            common_directory: git_directory.to_path_buf(),
        };
        let expected = self
            .git
            .object_format(source)
            .map_err(|cause| failure("capture", cause))?;
        let actual = self
            .git
            .object_format(&existing)
            .map_err(|cause| failure("capture", cause))?;
        if actual == expected {
            return Ok(());
        }
        let name = git_directory
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("snapshot");
        let aside = (1..)
            .map(|index| git_directory.with_file_name(format!("{name}.{actual}-{index}")))
            .find(|path| !path.exists())
            .ok_or_else(|| failure("capture", "No free name for the old snapshot repository"))?;
        tracing::warn!(
            from = %actual,
            to = %expected,
            "set aside a snapshot repository with the wrong object format"
        );
        fs::rename(git_directory, aside).map_err(|cause| failure("capture", cause))
    }

    fn record_left_out(
        &self,
        repository: &Repository,
        tree: &str,
        mut skipped: Vec<String>,
    ) -> Result<String, SnapshotFailure> {
        skipped.sort();
        let names = skipped.join("\0");
        let id = self
            .git
            .mark_tree(repository, tree, names.as_bytes())
            .map_err(|cause| failure("capture", cause))?;
        for folder in [UNSAVED, LEFT_OUT] {
            let folder = repository.git_directory.join(folder);
            fs::create_dir_all(&folder).map_err(|cause| failure("capture", cause))?;
            fs::write(folder.join(&id), &names).map_err(|cause| failure("capture", cause))?;
        }
        Ok(id)
    }

    fn recorded(&self, folder: &str, snapshot: &snapshot::Id) -> Option<Vec<RelativePath>> {
        let repositories = self.repositories("files").ok()?;
        let snapshot = text(snapshot.as_lossless()).ok()?;
        let path = repositories.snapshot.git_directory.join(folder);
        Some(
            fs::read_to_string(path.join(snapshot))
                .ok()?
                .split('\0')
                .filter(|name| !name.is_empty())
                .filter_map(|name| RelativePath::new(name).ok())
                .collect(),
        )
    }

    fn take(&self) -> Result<snapshot::Id, SnapshotFailure> {
        let repositories = self.repositories("capture")?;
        let (tree, skipped) = self
            .git
            .capture_tree_reporting(
                &repositories.snapshot,
                &[&repositories.scope],
                Some(&repositories.source),
                Some(MAXIMUM_UNTRACKED_FILE_BYTES),
            )
            .map_err(|cause| failure("capture", cause))?;
        let taken = if skipped.is_empty() {
            tree
        } else {
            self.record_left_out(&repositories.snapshot, &tree, skipped)?
        };
        snapshot::Id::new(taken).map_err(|cause| failure("capture", format!("{cause:?}")))
    }
}

struct Working<'a> {
    git: &'a Service,
    repository: &'a Repository,
    capture: &'a str,
    planned: BTreeSet<&'a str>,
}

impl Working<'_> {
    fn replaceable(&self, file: &str) -> bool {
        let root = &self.repository.worktree;
        for (end, _) in file.match_indices('/') {
            let parent = &file[..end];
            match fs::symlink_metadata(root.join(parent)) {
                Ok(info) if info.is_dir() => {}
                Ok(_) => return self.planned.contains(parent) && self.saved(parent),
                Err(cause) => return cause.kind() == io::ErrorKind::NotFound,
            }
        }
        match fs::symlink_metadata(root.join(file)) {
            Ok(info) if info.is_dir() => self.folder_saved(file),
            Ok(_) => self.saved(file),
            Err(cause) => cause.kind() == io::ErrorKind::NotFound,
        }
    }

    fn folder_saved(&self, folder: &str) -> bool {
        let Ok(mut entries) = fs::read_dir(self.repository.worktree.join(folder)) else {
            return false;
        };
        entries.all(|entry| {
            let Ok(entry) = entry else {
                return false;
            };
            let Some(name) = entry
                .file_name()
                .to_str()
                .map(|name| format!("{folder}/{name}"))
            else {
                return false;
            };
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => self.folder_saved(&name),
                Ok(_) => self.planned.contains(name.as_str()) && self.saved(&name),
                Err(_) => false,
            }
        })
    }

    fn saved(&self, file: &str) -> bool {
        let Ok(Some((mode, object))) = self.git.entry(self.repository, self.capture, file) else {
            return false;
        };
        let link = fs::read_link(self.repository.worktree.join(file)).ok();
        if link.is_some() != (mode == "120000") {
            return false;
        }
        let target = match &link {
            Some(link) => match link.to_str() {
                Some(target) => Some(target.as_bytes()),
                None => return false,
            },
            None => None,
        };
        self.git
            .object_id(self.repository, file, target)
            .is_ok_and(|current| current == object)
    }
}

fn resolve(directory: &Path, path: &str) -> PathBuf {
    let target = directory.join(path);
    let parent = target
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok());
    match (parent, target.file_name()) {
        (Some(parent), Some(name)) => parent.join(name),
        _ => target,
    }
}

impl Snapshots for GitSnapshots {
    fn capture(&self) -> Option<snapshot::Id> {
        if !self.enabled {
            return None;
        }
        let taken = self.take();
        *self
            .failed
            .lock()
            .unwrap_or_else(|error| error.into_inner()) =
            taken.as_ref().err().map(|cause| cause.message.clone());
        match taken {
            Ok(tree) => Some(tree),
            Err(cause) => {
                tracing::warn!(error = %cause.message, "snapshot capture failed");
                None
            }
        }
    }

    fn unavailable(&self) -> Option<String> {
        if !self.enabled {
            return Some(OFF.into());
        }
        if let Err(cause) = self.repositories("capture") {
            return Some(if cause.message == NOT_GIT {
                cause.message
            } else {
                format!("the snapshot could not be taken: {}", cause.message)
            });
        }
        self.failed
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(|cause| format!("the snapshot could not be taken: {cause}"))
    }

    fn unsaved(&self, tree: &snapshot::Id) -> Vec<RelativePath> {
        self.recorded(UNSAVED, tree).unwrap_or_default()
    }

    fn left_out(&self, snapshot: &snapshot::Id) -> Vec<RelativePath> {
        self.recorded(LEFT_OUT, snapshot).unwrap_or_default()
    }

    fn absent(&self, file: &RelativePath) -> bool {
        let (Ok(repositories), Ok(file)) = (self.repositories("files"), text(file.as_lossless()))
        else {
            return false;
        };
        let worktree = &repositories.snapshot.worktree;
        beyond_link(worktree, &file)
            || fs::symlink_metadata(worktree.join(&file)).is_err_and(|cause| {
                matches!(
                    cause.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                )
            })
    }

    fn seal(&self, snapshot: snapshot::Id) -> snapshot::Id {
        text(snapshot.as_lossless())
            .ok()
            .filter(|id| !id.starts_with(SEALED))
            .and_then(|id| snapshot::Id::new(format!("{SEALED}{id}")).ok())
            .unwrap_or(snapshot)
    }

    fn holds(&self, tree: &snapshot::Id, file: &RelativePath) -> bool {
        let Ok(repositories) = self.repositories("files") else {
            return true;
        };
        match (object(tree), text(file.as_lossless())) {
            (Ok(tree), Ok(file)) => !matches!(
                self.git.entry(&repositories.snapshot, &tree, &file),
                Ok(None)
            ),
            _ => true,
        }
    }

    fn unheld(&self, capture: &snapshot::Id, files: &[RelativePath]) -> Vec<RelativePath> {
        let (Ok(repositories), Ok(capture)) = (self.repositories("restore"), object(capture))
        else {
            return files.to_vec();
        };
        let names = files
            .iter()
            .filter_map(|file| text(file.as_lossless()).ok())
            .collect::<Vec<_>>();
        let working = Working {
            git: &self.git,
            repository: &repositories.snapshot,
            capture: &capture,
            planned: names.iter().map(String::as_str).collect(),
        };
        files
            .iter()
            .filter(|file| !text(file.as_lossless()).is_ok_and(|name| working.replaceable(&name)))
            .cloned()
            .collect()
    }

    fn locate(&self, path: &str) -> String {
        if !self.enabled {
            return path.to_owned();
        }
        self.repositories("files")
            .ok()
            .and_then(|repositories| {
                resolve(&self.directory, path)
                    .strip_prefix(&repositories.snapshot.worktree)
                    .ok()
                    .map(|path| path.to_string_lossy().replace('\\', "/"))
            })
            .unwrap_or_else(|| path.to_owned())
    }

    fn omitted(&self, path: &str) -> Option<&'static str> {
        let target = resolve(&self.directory, path);
        let repositories = self.repositories("files").ok()?;
        let Ok(relative) = target.strip_prefix(&repositories.snapshot.worktree) else {
            return Some("it is outside the project");
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        if self
            .git
            .ignored(&repositories.source, &[relative.as_str()])
            .is_ok_and(|ignored| !ignored.is_empty())
        {
            return Some("Git ignores it, so it is not saved");
        }
        fs::metadata(&target)
            .is_ok_and(|info| info.len() > MAXIMUM_UNTRACKED_FILE_BYTES)
            .then_some("it is too large to save (over 2 MiB)")
    }

    fn restore(&self, files: &[(RelativePath, snapshot::Id)]) -> Result<(), SnapshotFailure> {
        if !self.enabled {
            return Err(failure("restore", "Snapshots are disabled"));
        }
        let repositories = self.repositories("restore").map_err(|cause| {
            if cause.message == NOT_GIT {
                failure("restore", "Project is not a Git repository")
            } else {
                cause
            }
        })?;
        let files = files
            .iter()
            .map(|(file, tree)| Ok((text(file.as_lossless())?, object(tree)?)))
            .collect::<Result<Vec<_>, SnapshotFailure>>()?;
        self.git
            .restore(&repositories.snapshot, &files)
            .map_err(|cause| failure("restore", cause))
    }

    fn files(
        &self,
        from: &snapshot::Id,
        to: &snapshot::Id,
    ) -> Result<Vec<RelativePath>, SnapshotFailure> {
        let repositories = self.repositories("files")?;
        let changed = self
            .git
            .tree_files(&repositories.snapshot, &object(from)?, &object(to)?)
            .map_err(|cause| failure("files", cause))?;
        let ignored = self
            .git
            .ignored(
                &repositories.source,
                &changed.iter().map(String::as_str).collect::<Vec<_>>(),
            )
            .map_err(|cause| failure("files", cause))?;
        changed
            .into_iter()
            .filter(|file| !ignored.contains(file))
            .map(|file| RelativePath::new(file).map_err(|cause| failure("files", cause)))
            .collect()
    }

    fn diff(
        &self,
        from: &snapshot::Id,
        to: &snapshot::Id,
        paths: &[RelativePath],
    ) -> Result<Vec<file_diff::Info>, SnapshotFailure> {
        let repositories = self.repositories("diff")?;
        let (from, to) = (object(from)?, object(to)?);
        let changed = self
            .git
            .tree_files(&repositories.snapshot, &from, &to)
            .map_err(|cause| failure("diff", cause))?;
        let ignored = self
            .git
            .ignored(
                &repositories.source,
                &changed.iter().map(String::as_str).collect::<Vec<_>>(),
            )
            .map_err(|cause| failure("diff", cause))?;
        let selected = paths
            .iter()
            .map(|path| text(path.as_lossless()))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|path| !ignored.contains(path))
            .collect::<Vec<_>>();
        let mut files = self
            .git
            .tree_diff(
                &repositories.snapshot,
                &from,
                &to,
                DIFF_CONTEXT,
                Some(&selected),
            )
            .map_err(|cause| failure("diff", cause))?;
        crate::platform::diff::leave_out_large_patches(&mut files);
        Ok(files)
    }
}

fn object(snapshot: &snapshot::Id) -> Result<String, SnapshotFailure> {
    let id = text(snapshot.as_lossless())?;
    Ok(id.strip_prefix(SEALED).map(str::to_owned).unwrap_or(id))
}

fn text(value: &ycoding_schema::LosslessString) -> Result<String, SnapshotFailure> {
    value
        .to_utf8()
        .map_err(|cause| failure("restore", format!("{cause:?}")))
}

fn failure(operation: &'static str, cause: impl Display) -> SnapshotFailure {
    SnapshotFailure {
        operation,
        message: cause.to_string(),
    }
}

fn fast_hash(input: &str) -> String {
    digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, input.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(crate) fn worktree_hash(worktree: &Path) -> String {
    fast_hash(&worktree.to_string_lossy())
}

pub fn snapshot_directory(data: &Path, project_id: &str, worktree: &Path) -> PathBuf {
    data.join("snapshot")
        .join(project_id)
        .join(worktree_hash(worktree))
}
