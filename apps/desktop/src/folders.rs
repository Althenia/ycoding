use crate::workspace::{
    AtRevision, Lease, Revision, Workspace, WorkspaceError, field, location_request, not_confirmed,
    text, validate_directory,
};
use icu_collator::{Collator, options::CollatorOptions};
use serde_json::json;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use url::Url;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    Directory,
    File,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub kind: EntryKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectoryListing {
    pub directory: String,
    pub parent: Option<String>,
    pub home: String,
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenedDirectory {
    pub directory: String,
    pub project_id: String,
}

#[derive(Debug, thiserror::Error)]
pub enum FolderError {
    #[error("Choose an existing absolute directory of at most 4096 UTF-8 bytes.")]
    Directory,
    #[error(
        "Enter one folder name of at most 255 UTF-8 bytes, without separators or control characters."
    )]
    Name,
    #[error("That folder already exists. Browse to it and open it instead.")]
    Exists,
    #[error("Permission denied for this folder. Check its permissions.")]
    Denied,
    #[error("Could not read or create this folder. Check that its parent is available.")]
    Filesystem,
    #[error("The folder exists. Browse to it and open it rather than creating it again: {0}")]
    Created(WorkspaceError),
    #[error("Use Browse folders; a native folder dialog is unavailable here.")]
    NoPicker,
    #[error("Only HTTPS URLs without credentials can be opened.")]
    ExternalUrl,
    #[error("Opening an external browser is unavailable here.")]
    NoBrowser,
    #[error(transparent)]
    Backend(#[from] WorkspaceError),
}

pub trait FolderHost {
    fn pick_directory(
        &self,
        starting_folder: Option<&Path>,
    ) -> Result<Option<PathBuf>, FolderError>;
    fn open_external_url(&self, url: &Url) -> Result<(), FolderError>;
}

pub struct PickedDirectory {
    pub directory: Option<String>,
    pub registration: Option<Result<AtRevision<OpenedDirectory>, WorkspaceError>>,
}

pub struct Folders {
    home: String,
    working: Option<String>,
}

impl Folders {
    pub fn new(home: String, working: Option<String>) -> Result<Self, FolderError> {
        directory_on_disk(&home)?;
        if let Some(working) = &working {
            directory_on_disk(working)?;
        }
        Ok(Self { home, working })
    }

    pub fn browse_directory(
        &self,
        directory: Option<&str>,
        show_hidden: bool,
    ) -> Result<DirectoryListing, FolderError> {
        let path = directory_on_disk(directory.or(self.working.as_deref()).unwrap_or(&self.home))?;
        let mut entries = Vec::new();
        for candidate in fs::read_dir(path).map_err(fs_error)? {
            let candidate = candidate.map_err(fs_error)?;
            let Some(name) = candidate.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            let candidate = candidate.path();
            let Some(path) = candidate.to_str().filter(|path| path.len() <= 4096) else {
                continue;
            };
            let metadata = match fs::metadata(&candidate) {
                Ok(metadata) => metadata,
                Err(err) if err.kind() == io::ErrorKind::NotFound || candidate.is_symlink() => {
                    continue;
                }
                Err(err) => return Err(fs_error(err)),
            };
            let kind = if metadata.is_dir() {
                EntryKind::Directory
            } else if metadata.is_file() {
                EntryKind::File
            } else {
                continue;
            };
            entries.push(Entry {
                name,
                path: path.into(),
                kind,
            });
        }
        let collator = Collator::try_new(Default::default(), CollatorOptions::default())
            .map_err(|_| FolderError::Filesystem)?;
        entries.sort_by(|left, right| {
            (left.kind != EntryKind::Directory)
                .cmp(&(right.kind != EntryKind::Directory))
                .then_with(|| collator.compare(&left.name, &right.name))
                .then_with(|| left.name.cmp(&right.name))
        });
        let truncated = entries.len() > 500;
        entries.truncate(500);
        Ok(DirectoryListing {
            directory: path.to_string_lossy().into_owned(),
            parent: path.parent().and_then(Path::to_str).map(str::to_owned),
            home: self.home.clone(),
            entries,
            truncated,
        })
    }

    pub async fn open_directory(
        &self,
        workspace: &Workspace,
        revision: Revision,
        directory: &str,
    ) -> Result<AtRevision<OpenedDirectory>, FolderError> {
        directory_on_disk(directory)?;
        let lease = workspace.lease(Some(revision), true)?;
        register(workspace, &lease, directory)
            .await
            .map_err(Into::into)
    }

    pub async fn create_directory(
        &self,
        workspace: &Workspace,
        revision: Revision,
        parent: &str,
        name: &str,
    ) -> Result<AtRevision<OpenedDirectory>, FolderError> {
        let parent = directory_on_disk(parent)?;
        let name = name.trim();
        if name.is_empty()
            || name.len() > 255
            || matches!(name, "." | "..")
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
        {
            return Err(FolderError::Name);
        }
        let directory = parent.join(name);
        let directory = directory.to_str().ok_or(FolderError::Directory)?;
        validate_directory(directory).map_err(|_| FolderError::Directory)?;
        let lease = workspace.lease(Some(revision), true)?;
        workspace
            .while_current(&lease, || fs::create_dir(directory))?
            .map_err(fs_error)?;
        register(workspace, &lease, directory)
            .await
            .map_err(FolderError::Created)
    }

    pub async fn pick_directory(
        &self,
        host: Option<&dyn FolderHost>,
        workspace: &Workspace,
        starting_folder: Option<&str>,
    ) -> Result<PickedDirectory, FolderError> {
        let host = host.ok_or(FolderError::NoPicker)?;
        let starting_folder = starting_folder.map(directory_on_disk).transpose()?;
        let selection = host.pick_directory(starting_folder)?;
        let Some(directory) = selection
            .as_deref()
            .and_then(Path::to_str)
            .filter(|path| !path.trim().is_empty())
        else {
            return Ok(PickedDirectory {
                directory: None,
                registration: None,
            });
        };
        directory_on_disk(directory)?;
        let registration = match workspace.revision() {
            Some(revision) => Some(match workspace.lease(Some(revision), true) {
                Ok(lease) => register(workspace, &lease, directory).await,
                Err(error) => Err(error),
            }),
            None => None,
        };
        Ok(PickedDirectory {
            directory: Some(directory.into()),
            registration,
        })
    }
}

pub fn open_external_url(host: Option<&dyn FolderHost>, url: &str) -> Result<(), FolderError> {
    let url = https_url(url)?;
    host.ok_or(FolderError::NoBrowser)?.open_external_url(&url)
}

pub(crate) fn https_url(input: &str) -> Result<Url, FolderError> {
    let url = Url::parse(input).map_err(|_| FolderError::ExternalUrl)?;
    if input.len() > 4096
        || input.chars().any(char::is_control)
        || url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || input.split_once("://").is_some_and(|(_, authority)| {
            authority
                .split(['/', '?', '#'])
                .next()
                .is_some_and(|part| part.contains('@'))
        })
    {
        return Err(FolderError::ExternalUrl);
    }
    Ok(url)
}

pub(crate) fn directory_on_disk(path: &str) -> Result<&Path, FolderError> {
    validate_directory(path).map_err(|_| FolderError::Directory)?;
    let path = Path::new(path);
    if fs::metadata(path)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                FolderError::Directory
            } else {
                fs_error(error)
            }
        })?
        .is_dir()
    {
        Ok(path)
    } else {
        Err(FolderError::Directory)
    }
}

fn fs_error(error: io::Error) -> FolderError {
    match error.kind() {
        io::ErrorKind::PermissionDenied => FolderError::Denied,
        io::ErrorKind::AlreadyExists => FolderError::Exists,
        _ => FolderError::Filesystem,
    }
}

pub(crate) async fn register(
    workspace: &Workspace,
    lease: &Lease,
    directory: &str,
) -> Result<AtRevision<OpenedDirectory>, WorkspaceError> {
    let (scope, query) = location_request(directory, None);
    let response = workspace
        .mutate(lease, "location.get", scope, json!({"query":query}))
        .await?;
    let info = field(&response, "data").map_err(not_confirmed)?;
    if text(info, "directory").map_err(not_confirmed)? != directory {
        return Err(not_confirmed(crate::workspace::INVALID_DATA));
    }
    Ok(lease.at(OpenedDirectory {
        directory: directory.into(),
        project_id: text(field(info, "project").map_err(not_confirmed)?, "id")
            .map_err(not_confirmed)?
            .into(),
    }))
}
