//! Linux canonical-resource transactions. The caller owns the adoption decision and lineage.
use super::{
    Error,
    approvals::{Approvals, Scope, operator_owned},
};
use crate::resources::{config::Roots, memory};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 1024 * 1024;

pub struct Proposal<'a> {
    pub repository: &'a str,
    pub scope: Scope,
    pub path: &'a str,
    pub before: &'a [u8],
    pub after: &'a [u8],
}

pub struct Applied {
    _lock: File,
    directory: File,
    target: PathBuf,
    displaced: PathBuf,
    before: Vec<u8>,
    after: Vec<u8>,
}

pub fn apply(roots: &Roots, proposal: Proposal<'_>) -> Result<Applied, Error> {
    if proposal.scope == Scope::Repository
        && !proposal
            .path
            .split_once('/')
            .is_some_and(|(kind, _)| matches!(kind, "prompts" | "agents" | "skills"))
    {
        return Err(Error::Denied(
            "resource is outside the repository config catalog".into(),
        ));
    }
    let verify = || {
        let approvals = Approvals::read(&roots.state)?;
        if approvals.permits_resource(
            proposal.repository,
            proposal.scope,
            proposal.path,
            proposal.before,
            proposal.after,
        ) {
            Ok(())
        } else {
            Err(Error::Denied(
                "canonical resource change requires exact operator approval".into(),
            ))
        }
    };
    if [proposal.before, proposal.after]
        .iter()
        .any(|bytes| bytes.len() > MAX_BYTES || std::str::from_utf8(bytes).is_err())
    {
        return Err(Error::Invalid(
            "canonical resources require bounded UTF-8 text".into(),
        ));
    }
    verify()?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(roots.state.join("harness/resource-edit.lock"))
        .map_err(unavailable)?;
    let metadata = lock.metadata().map_err(unavailable)?;
    if !metadata.is_file() || !operator_owned(&metadata) {
        return Err(Error::Denied("untrusted canonical resource lease".into()));
    }
    lock.lock().map_err(unavailable)?;
    let mut directory = open_directory(&roots.config)?;
    if proposal.scope == Scope::Repository {
        for name in ["repos", proposal.repository] {
            directory = open_directory(&anchored(&directory).join(name))?;
        }
    }
    let name = Path::new(proposal.path);
    if let Some(parent) = name.parent() {
        for component in parent {
            directory = open_directory(&anchored(&directory).join(component))?;
        }
    }
    let dir = anchored(&directory);
    let target = dir.join(
        name.file_name()
            .ok_or_else(|| Error::Invalid("missing resource name".into()))?,
    );
    if read(&target)? != proposal.before {
        return Err(Error::Conflict(
            "canonical resource changed before adoption".into(),
        ));
    }
    let token = crate::platform::identifier("harness-edit-").map_err(unavailable)?;
    let displaced = dir.join(format!(".{token}.tmp"));
    let mut staged = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&displaced)
        .map_err(unavailable)?;
    let prepared = (|| {
        staged.write_all(proposal.after).map_err(unavailable)?;
        staged.sync_all().map_err(unavailable)?;
        verify()?;
        if read(&target)? != proposal.before {
            return Err(Error::Conflict(
                "canonical resource changed before adoption".into(),
            ));
        }
        Ok(())
    })();
    if let Err(error) = prepared {
        fs::remove_file(&displaced).map_err(unavailable)?;
        return Err(error);
    }
    if let Err(error) = memory::cutover::exchange(&target, &displaced) {
        fs::remove_file(&displaced).map_err(unavailable)?;
        return Err(unavailable(error));
    }
    let applied = Applied {
        _lock: lock,
        directory,
        target,
        displaced,
        before: proposal.before.to_vec(),
        after: proposal.after.to_vec(),
    };
    if read(&applied.displaced).is_ok_and(|bytes| bytes == applied.before) {
        return Ok(applied);
    }
    if read(&applied.target).is_ok_and(|bytes| bytes == applied.after)
        && memory::cutover::exchange(&applied.target, &applied.displaced).is_ok()
    {
        fs::remove_file(&applied.displaced).map_err(unavailable)?;
        return Err(Error::Conflict(
            "canonical resource changed during exchange".into(),
        ));
    }
    Err(applied.recovery_required())
}

impl Applied {
    pub fn commit(self) -> Result<(), Error> {
        if read(&self.target)? != self.after {
            return Err(self.recovery_required());
        }
        fs::remove_file(&self.displaced).map_err(unavailable)?;
        self.directory.sync_all().map_err(unavailable)
    }

    pub fn rollback(self) -> Result<(), Error> {
        if read(&self.target)? != self.after || read(&self.displaced)? != self.before {
            return Err(self.recovery_required());
        }
        memory::cutover::exchange(&self.target, &self.displaced).map_err(unavailable)?;
        if read(&self.displaced).is_ok_and(|bytes| bytes == self.after) {
            fs::remove_file(&self.displaced).map_err(unavailable)?;
            return self.directory.sync_all().map_err(unavailable);
        }
        if read(&self.target).is_ok_and(|bytes| bytes == self.before) {
            let _ = memory::cutover::exchange(&self.target, &self.displaced);
        }
        Err(self.recovery_required())
    }

    fn recovery_required(&self) -> Error {
        let original =
            fs::read_link(anchored(&self.directory)).unwrap_or_else(|_| anchored(&self.directory));
        let displaced = original.join(self.displaced.file_name().expect("staging file name"));
        Error::Conflict(format!(
            "canonical resource changed during settlement, preserved {}",
            displaced.display()
        ))
    }
}

fn anchored(directory: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()))
}

fn open_directory(path: &Path) -> Result<File, Error> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .map_err(unavailable)
}

fn read(path: &Path) -> Result<Vec<u8>, Error> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(unavailable)?;
    let metadata = file.metadata().map_err(unavailable)?;
    if !metadata.is_file() || !operator_owned(&metadata) || metadata.len() > MAX_BYTES as u64 {
        return Err(Error::Denied(
            "untrusted or oversized canonical resource".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(unavailable)?;
    if bytes.len() > MAX_BYTES {
        return Err(Error::Invalid(
            "canonical resource exceeds the size limit".into(),
        ));
    }
    Ok(bytes)
}

fn unavailable(error: impl std::fmt::Display) -> Error {
    Error::Unavailable(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{Proposal, Scope, apply};
    use crate::{
        harness::Error,
        resources::{config::Roots, instruction_discovery, memory::format::sha256},
    };
    use serde_json::json;
    use std::fs;

    #[test]
    fn canonical_edit_requires_exact_approval_and_can_restore_the_original() {
        let directory =
            std::env::temp_dir().join(format!("ycoding-resource-lease-{}", std::process::id()));
        let roots = Roots::development(&directory).unwrap();
        roots.initialize().unwrap();
        let source = roots.config.join("AGENTS.md");
        fs::write(&source, "original").unwrap();
        let repo = format!("repo_{}", "b".repeat(64));
        let proposal = || Proposal {
            repository: &repo,
            scope: Scope::User,
            path: "AGENTS.md",
            before: b"original",
            after: b"adopted",
        };
        assert!(matches!(apply(&roots, proposal()), Err(Error::Denied(_))));
        fs::create_dir_all(roots.state.join("harness")).unwrap();
        fs::write(
            roots.state.join("harness/approvals.json"),
            json!({
                "schemaVersion": 1, "plugins": [], "resources": [{
                    "repositoryId": repo, "scope": "user", "path": "AGENTS.md",
                    "beforeSha256": sha256(b"original"), "afterSha256": sha256(b"adopted")
                }, {
                    "repositoryId": repo, "scope": "repository", "path": "prompts/gpt.txt",
                    "beforeSha256": sha256(b"repository prompt"),
                    "afterSha256": sha256(b"revised repository prompt")
                }]
            })
            .to_string(),
        )
        .unwrap();
        let repository = roots.config.join("repos").join(&repo).join("prompts");
        fs::create_dir_all(&repository).unwrap();
        let repository_prompt = repository.join("gpt.txt");
        fs::write(&repository_prompt, "repository prompt").unwrap();
        let configured_prompt = fs::read(roots.config.join("prompts/gpt.txt")).unwrap();
        apply(
            &roots,
            Proposal {
                repository: &repo,
                scope: Scope::Repository,
                path: "prompts/gpt.txt",
                before: b"repository prompt",
                after: b"revised repository prompt",
            },
        )
        .unwrap()
        .commit()
        .unwrap();
        assert_eq!(
            fs::read(repository_prompt).unwrap(),
            b"revised repository prompt"
        );
        assert_eq!(
            fs::read(roots.config.join("prompts/gpt.txt")).unwrap(),
            configured_prompt
        );

        fs::write(&source, "prior owner edit").unwrap();
        assert!(matches!(apply(&roots, proposal()), Err(Error::Conflict(_))));
        assert_eq!(fs::read(&source).unwrap(), b"prior owner edit");

        fs::write(&source, "original").unwrap();
        let adopted = apply(&roots, proposal()).unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"adopted");
        let instructions = instruction_discovery::Options {
            directory: directory.clone(),
            project_root: directory.clone(),
            global_config: roots.config.clone(),
            project: false,
            max_bytes: None,
        };
        assert!(
            instruction_discovery::observe(&instructions)
                .render(None, &instructions)
                .is_some_and(|rendered| rendered.contains("adopted"))
        );
        adopted.rollback().unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"original");

        let adopted = apply(&roots, proposal()).unwrap();
        fs::write(&source, "later owner edit").unwrap();
        assert!(matches!(adopted.rollback(), Err(Error::Conflict(_))));
        assert_eq!(fs::read(&source).unwrap(), b"later owner edit");
        assert!(
            fs::read_dir(&roots.config)
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".harness-edit-")
                        && fs::read(entry.path()).is_ok_and(|content| content == b"original")
                })
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
