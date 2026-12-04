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
    lineage: File,
    transaction: String,
}

pub(super) fn snapshot_global_agents(roots: &Roots) -> Result<Vec<u8>, Error> {
    let directory = open_directory(&roots.config)?;
    read(&anchored(&directory).join("AGENTS.md"))
}

pub fn apply(roots: &Roots, proposal: Proposal<'_>) -> Result<Applied, Error> {
    apply_with_lineage(roots, proposal, None)
}

pub fn rollback_committed(
    roots: &Roots,
    repository: &str,
    transaction: &str,
    original: &[u8],
    installed: &[u8],
) -> Result<(), Error> {
    use memory::format::sha256;
    let valid_identifier = |value: &str| value.bytes().all(|byte| byte.is_ascii_alphanumeric());
    if !repository
        .strip_prefix("repo_")
        .is_some_and(|value| value.len() == 64 && valid_identifier(value))
        || !transaction
            .strip_prefix("harness-edit-")
            .is_some_and(|value| !value.is_empty() && value.len() <= 80 && valid_identifier(value))
    {
        return Err(Error::Invalid("invalid rollback identity".into()));
    }
    let mut directory = open_directory(&roots.data)?;
    for name in ["repositories", repository, "harness", "adoptions"] {
        directory = open_directory(&anchored(&directory).join(name))?;
    }
    let bytes = read(&anchored(&directory).join(format!("{transaction}.jsonl")))?;
    let contents = std::str::from_utf8(&bytes).map_err(unavailable)?;
    let rows = contents
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(unavailable)?;
    let prepared = rows
        .first()
        .ok_or_else(|| Error::Invalid("empty adoption journal".into()))?;
    if prepared["outcome"] != "prepared"
        || prepared["repositoryId"] != repository
        || prepared["beforeSha256"] != sha256(original)
        || prepared["afterSha256"] != sha256(installed)
        || !rows.last().is_some_and(|row| row["outcome"] == "committed")
    {
        return Err(Error::Conflict(
            "rollback does not match a committed adoption".into(),
        ));
    }
    let scope = match prepared["scope"].as_str() {
        Some("user") => Scope::User,
        Some("repository") => Scope::Repository,
        _ => return Err(Error::Invalid("invalid recorded resource scope".into())),
    };
    let path = prepared["path"]
        .as_str()
        .ok_or_else(|| Error::Invalid("missing recorded resource path".into()))?;
    apply_with_lineage(
        roots,
        Proposal {
            repository,
            scope,
            path,
            before: installed,
            after: original,
        },
        Some(transaction),
    )?
    .commit()
}

fn bounded_text(bytes: &[u8]) -> Result<&str, Error> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::Invalid(
            "canonical resources require bounded UTF-8 text".into(),
        ));
    }
    std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid("canonical resources require bounded UTF-8 text".into()))
}

pub fn validate(roots: &Roots, proposal: Proposal<'_>) -> Result<(), Error> {
    validate_proposal(roots, &proposal, false)?;
    let (_directory, target) = open_target(roots, &proposal)?;
    if read(&target)? != proposal.before {
        return Err(Error::Conflict(
            "canonical resource changed before adoption".into(),
        ));
    }
    Ok(())
}

fn verify_approval(roots: &Roots, proposal: &Proposal<'_>) -> Result<(), Error> {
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
}

fn validate_proposal(roots: &Roots, proposal: &Proposal<'_>, rollback: bool) -> Result<(), Error> {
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
    let before = bounded_text(proposal.before)?;
    let after = bounded_text(proposal.after)?;
    if !rollback && proposal.path != "AGENTS.md" && proposal.path.ends_with(".md") {
        use crate::resources::discovery::markdown;
        let metadata = |text| {
            markdown::parse(text)
                .map(|file| file.data)
                .map_err(|_| Error::Invalid("invalid canonical resource frontmatter".into()))
        };
        if metadata(before)? != metadata(after)? {
            return Err(Error::Denied(
                "canonical resource edits must preserve frontmatter".into(),
            ));
        }
    }
    verify_approval(roots, proposal)
}

fn open_target(roots: &Roots, proposal: &Proposal<'_>) -> Result<(File, PathBuf), Error> {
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
    Ok((directory, target))
}

fn apply_with_lineage(
    roots: &Roots,
    proposal: Proposal<'_>,
    rollback_of: Option<&str>,
) -> Result<Applied, Error> {
    validate_proposal(roots, &proposal, rollback_of.is_some())?;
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
    let token = crate::platform::identifier("harness-edit-").map_err(unavailable)?;
    let mut lineage = open_lineage(roots, &proposal, &token, rollback_of)?;
    let (directory, target) = open_target(roots, &proposal)?;
    let dir = anchored(&directory);
    if read(&target)? != proposal.before {
        record(&mut lineage, "conflict-before-exchange")?;
        return Err(Error::Conflict(
            "canonical resource changed before adoption".into(),
        ));
    }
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
        verify_approval(roots, &proposal)?;
        if read(&target)? != proposal.before {
            return Err(Error::Conflict(
                "canonical resource changed before adoption".into(),
            ));
        }
        Ok(())
    })();
    if let Err(error) = prepared {
        fs::remove_file(&displaced).map_err(unavailable)?;
        if matches!(error, Error::Conflict(_)) {
            record(&mut lineage, "conflict-before-exchange")?;
        }
        return Err(error);
    }
    if let Err(error) = memory::cutover::exchange(&target, &displaced) {
        fs::remove_file(&displaced).map_err(unavailable)?;
        return Err(unavailable(error));
    }
    let mut applied = Applied {
        _lock: lock,
        directory,
        target,
        displaced,
        before: proposal.before.to_vec(),
        after: proposal.after.to_vec(),
        lineage,
        transaction: token,
    };
    if read(&applied.displaced).is_ok_and(|bytes| bytes == applied.before) {
        if let Err(error) = applied
            .directory
            .sync_all()
            .map_err(unavailable)
            .and_then(|()| record(&mut applied.lineage, "applied"))
        {
            applied.rollback()?;
            return Err(error);
        }
        return Ok(applied);
    }
    if read(&applied.target).is_ok_and(|bytes| bytes == applied.after)
        && memory::cutover::exchange(&applied.target, &applied.displaced).is_ok()
    {
        fs::remove_file(&applied.displaced).map_err(unavailable)?;
        record(&mut applied.lineage, "conflict-restored")?;
        return Err(Error::Conflict(
            "canonical resource changed during exchange".into(),
        ));
    }
    record(&mut applied.lineage, "conflict-recovery-required")?;
    Err(applied.recovery_required())
}

impl Applied {
    pub fn transaction_id(&self) -> &str {
        &self.transaction
    }

    pub fn commit(mut self) -> Result<(), Error> {
        if read(&self.target)? != self.after {
            record(&mut self.lineage, "conflict-recovery-required")?;
            return Err(self.recovery_required());
        }
        record(&mut self.lineage, "committed")?;
        fs::remove_file(&self.displaced).map_err(unavailable)?;
        self.directory.sync_all().map_err(unavailable)
    }

    pub fn rollback(mut self) -> Result<(), Error> {
        if read(&self.target)? != self.after || read(&self.displaced)? != self.before {
            record(&mut self.lineage, "conflict-recovery-required")?;
            return Err(self.recovery_required());
        }
        memory::cutover::exchange(&self.target, &self.displaced).map_err(unavailable)?;
        if read(&self.displaced).is_ok_and(|bytes| bytes == self.after) {
            fs::remove_file(&self.displaced).map_err(unavailable)?;
            self.directory.sync_all().map_err(unavailable)?;
            return record(&mut self.lineage, "rolled-back");
        }
        if read(&self.target).is_ok_and(|bytes| bytes == self.before) {
            let _ = memory::cutover::exchange(&self.target, &self.displaced);
        }
        record(&mut self.lineage, "conflict-recovery-required")?;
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

fn open_lineage(
    roots: &Roots,
    proposal: &Proposal<'_>,
    token: &str,
    rollback_of: Option<&str>,
) -> Result<File, Error> {
    use memory::format::sha256;
    let mut directory = open_directory(&roots.data)?;
    for name in ["repositories", proposal.repository, "harness", "adoptions"] {
        let path = anchored(&directory).join(name);
        match fs::create_dir(&path) {
            Ok(()) => directory.sync_all().map_err(unavailable)?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(unavailable(error)),
        }
        directory = open_directory(&path)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(anchored(&directory).join(format!("{token}.jsonl")))
        .map_err(unavailable)?;
    let scope = match proposal.scope {
        Scope::User => "user",
        Scope::Repository => "repository",
    };
    writeln!(
        file,
        "{}",
        serde_json::json!({
            "outcome": "prepared", "repositoryId": proposal.repository,
            "scope": scope, "path": proposal.path, "beforeSha256": sha256(proposal.before),
            "rollbackOf": rollback_of,
            "afterSha256": sha256(proposal.after),
        })
    )
    .map_err(unavailable)?;
    file.sync_all().map_err(unavailable)?;
    directory.sync_all().map_err(unavailable)?;
    Ok(file)
}

fn record(file: &mut File, outcome: &str) -> Result<(), Error> {
    writeln!(file, "{}", serde_json::json!({"outcome": outcome})).map_err(unavailable)?;
    file.sync_all().map_err(unavailable)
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
                    "repositoryId": repo, "scope": "repository", "path": "prompts/gpt.md",
                    "beforeSha256": sha256(b"repository prompt"),
                    "afterSha256": sha256(b"revised repository prompt")
                }]
            })
            .to_string(),
        )
        .unwrap();
        let repository = roots.config.join("repos").join(&repo).join("prompts");
        fs::create_dir_all(&repository).unwrap();
        let repository_prompt = repository.join("gpt.md");
        fs::write(&repository_prompt, "repository prompt").unwrap();
        let configured_prompt = fs::read(roots.config.join("prompts/gpt.md")).unwrap();
        apply(
            &roots,
            Proposal {
                repository: &repo,
                scope: Scope::Repository,
                path: "prompts/gpt.md",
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
            fs::read(roots.config.join("prompts/gpt.md")).unwrap(),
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
        let lineage = roots
            .data
            .join("repositories")
            .join(&repo)
            .join("harness/adoptions");
        let mut outcomes = Vec::new();
        for entry in fs::read_dir(lineage).unwrap() {
            let text = fs::read_to_string(entry.unwrap().path()).unwrap();
            let rows = text
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(rows[0]["outcome"], "prepared");
            assert_eq!(rows[0]["repositoryId"], repo);
            assert!(rows[0]["beforeSha256"].as_str().is_some());
            outcomes.extend(
                rows.iter()
                    .skip(1)
                    .map(|row| row["outcome"].as_str().unwrap().to_owned()),
            );
        }
        for expected in [
            "committed",
            "rolled-back",
            "conflict-before-exchange",
            "conflict-recovery-required",
        ] {
            assert!(
                outcomes.iter().any(|outcome| outcome == expected),
                "{expected}"
            );
        }
        fs::remove_dir_all(directory).unwrap();
    }
}
