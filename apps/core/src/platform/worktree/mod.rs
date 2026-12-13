use super::git::{Error, Repository, Service, error, path_text};
use ring::digest::{SHA256, digest};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub directory: PathBuf,
    pub main: bool,
}

pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 63
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn validate_name(name: &str, directory: &Path) -> Result<(), Error> {
    if !valid_name(name) {
        return Err(error("create", directory, "Invalid worktree branch name"));
    }
    Ok(())
}

pub fn create(
    service: &Service,
    repository: &Repository,
    directory: &Path,
    branch: Option<&str>,
) -> Result<Repository, Error> {
    let target = path_text(directory, "create")?;
    let args = if let Some(branch) = branch {
        validate_name(branch, directory)?;
        vec!["worktree", "add", "-b", branch, target, "HEAD"]
    } else {
        vec!["worktree", "add", "--detach", target, "HEAD"]
    };
    service.checked("create", &repository.worktree, &args, None, None)?;
    service
        .discover(directory)?
        .ok_or_else(|| error("create", directory, "Created worktree could not be opened"))
}

pub fn remove(
    service: &Service,
    repository: &Repository,
    directory: &Path,
    force: bool,
) -> Result<(), Error> {
    let target = path_text(directory, "remove")?;
    let args = if force {
        vec!["worktree", "remove", "--force", target]
    } else {
        vec!["worktree", "remove", target]
    };
    service
        .checked("remove", &repository.common_directory, &args, None, None)
        .map_err(|mut error| {
            let message = error.message.to_ascii_lowercase();
            error.force_required = message.contains("contains modified or untracked files")
                || message.contains("is dirty");
            error.directory = directory.into();
            error
        })?;
    Ok(())
}

pub fn list(service: &Service, repository: &Repository) -> Result<Vec<Worktree>, Error> {
    Ok(service
        .checked(
            "list",
            &repository.worktree,
            &["worktree", "list", "--porcelain"],
            None,
            None,
        )?
        .text()
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .enumerate()
        .map(|(index, directory)| Worktree {
            directory: super::filesystem::normalize(&repository.worktree.join(directory.trim())),
            main: index == 0,
        })
        .collect())
}

pub fn repository_key(
    repository: &Repository,
    operation: &'static str,
    directory: &Path,
) -> Result<String, Error> {
    let common = fs::canonicalize(&repository.common_directory)
        .map_err(|e| error(operation, directory, e.to_string()))?;
    let hash: String = digest(&SHA256, path_text(&common, operation)?.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(format!("repo_{hash}"))
}

pub fn managed_destination(
    data: &Path,
    repository: &Repository,
    name: &str,
) -> Result<PathBuf, Error> {
    validate_name(name, data)?;
    Ok(data
        .join("worktrees")
        .join(repository_key(repository, "create", data)?)
        .join(name))
}

pub fn create_managed(
    service: &Service,
    repository: &Repository,
    data: &Path,
    name: &str,
) -> Result<Repository, Error> {
    let target = managed_destination(data, repository, name)?;
    if target.exists() {
        return Err(error(
            "create",
            &target,
            format!("A worktree named {name} already exists"),
        ));
    }
    fs::create_dir_all(
        target
            .parent()
            .ok_or_else(|| error("create", &target, "No worktree parent"))?,
    )
    .map_err(|e| error("create", &target, e.to_string()))?;
    create(service, repository, &target, Some(name))
}

pub(crate) fn has_active_locks(repository: &Repository) -> bool {
    [
        repository.git_directory.join("locked"),
        repository.git_directory.join("index.lock"),
        repository.git_directory.join("HEAD.lock"),
        repository.common_directory.join("index.lock"),
        repository.common_directory.join("HEAD.lock"),
        repository.common_directory.join("packed-refs.lock"),
    ]
    .into_iter()
    .any(|path| fs::symlink_metadata(path).is_ok())
}

pub(crate) fn has_in_progress_operation(repository: &Repository) -> bool {
    [
        "MERGE_HEAD",
        "REBASE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_LOG",
        "rebase-merge",
        "rebase-apply",
    ]
    .into_iter()
    .any(|name| fs::symlink_metadata(repository.git_directory.join(name)).is_ok())
}

pub(crate) fn is_clean(service: &Service, repository: &Repository) -> Result<bool, Error> {
    let output = service.run(
        "status",
        &repository.worktree,
        &["status", "--porcelain=v1", "--untracked-files=normal"],
        None,
        None,
    )?;
    Ok(output.code == 0 && output.stdout.is_empty())
}

fn ref_exists(service: &Service, repository: &Repository, full_ref: &str) -> Result<bool, Error> {
    let output = service.run(
        "rev-parse",
        &repository.common_directory,
        &["rev-parse", "--verify", "--quiet", full_ref],
        None,
        None,
    )?;
    Ok(output.code == 0)
}

pub(crate) fn is_merged_into_default(
    service: &Service,
    repository: &Repository,
) -> Result<bool, Error> {
    let Some(head) = service.head(repository)? else {
        return Ok(false);
    };
    let branch = service.branch(repository)?;
    let mut protected_defaults = Vec::new();
    let mut target_refs = Vec::new();

    if let Some(default) = service.default_remote_branch(repository, "origin")? {
        protected_defaults.push(default.clone());
        let remote_ref = format!("refs/remotes/origin/{default}");
        if ref_exists(service, repository, &remote_ref)? {
            target_refs.push(remote_ref);
        }
        let local_ref = format!("refs/heads/{default}");
        if ref_exists(service, repository, &local_ref)? {
            target_refs.push(local_ref);
        }
    } else {
        for name in ["main", "master"] {
            let local_ref = format!("refs/heads/{name}");
            if ref_exists(service, repository, &local_ref)? {
                protected_defaults.push(name.to_owned());
                let remote_ref = format!("refs/remotes/origin/{name}");
                if ref_exists(service, repository, &remote_ref)? {
                    target_refs.push(remote_ref);
                }
                target_refs.push(local_ref);
            }
        }
        if target_refs.is_empty()
            && let Some(main_entry) = list(service, repository)?
                .into_iter()
                .find(|entry| entry.main && entry.directory.is_dir())
        {
            let output = service.run(
                "branch",
                &main_entry.directory,
                &["symbolic-ref", "--quiet", "--short", "HEAD"],
                None,
                None,
            )?;
            let main_branch = output.text().trim().to_owned();
            if output.code == 0 && !main_branch.is_empty() {
                let local_ref = format!("refs/heads/{main_branch}");
                protected_defaults.push(main_branch);
                if ref_exists(service, repository, &local_ref)? {
                    target_refs.push(local_ref);
                }
            }
        }
    }

    if branch
        .as_ref()
        .is_some_and(|current| protected_defaults.iter().any(|default| default == current))
    {
        return Ok(false);
    }
    if target_refs.is_empty() {
        return Ok(false);
    }

    for target in &target_refs {
        let output = service.run(
            "merge-base",
            &repository.common_directory,
            &["merge-base", "--is-ancestor", &head, target],
            None,
            None,
        )?;
        if output.code == 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn delete_merged_branch(
    service: &Service,
    repository: &Repository,
    branch: &str,
) -> Result<bool, Error> {
    validate_name(branch, &repository.common_directory)?;
    let output = service.run(
        "branch",
        &repository.common_directory,
        &["branch", "-d", "--", branch],
        None,
        None,
    )?;
    Ok(output.code == 0)
}

pub(crate) fn prune_metadata(service: &Service, repository: &Repository) -> Result<(), Error> {
    service.checked(
        "prune",
        &repository.common_directory,
        &["worktree", "prune"],
        None,
        None,
    )?;
    Ok(())
}
