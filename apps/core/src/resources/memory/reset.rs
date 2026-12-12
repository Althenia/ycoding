use super::{
    Error, GENERATED_INDEX, Scope, atomic, bundle::fresh_front, create_root, format::sha256,
};
use chrono::{DateTime, Utc};
use ring::digest::{Context, SHA256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

const MIGRATION_PREFIX: &str = ".ycoding-memory-migration-";
const RECALL: &str = "recall";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locations {
    pub base: PathBuf,
    pub data: PathBuf,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub targets: Vec<PathBuf>,
    pub repositories: Vec<String>,
    pub digest: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub removed: Vec<PathBuf>,
    pub archive: PathBuf,
    pub initialized: Vec<PathBuf>,
}

pub(super) fn kind(path: &Path) -> Result<Option<fs::Metadata>, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}
pub(super) fn children(path: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut entries = match fs::read_dir(path) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    entries.sort();
    Ok(entries)
}

pub fn plan(locations: &Locations) -> Result<Plan, Error> {
    if super::canonical(&locations.base)? != locations.base
        || super::canonical(&locations.data)? != locations.data
    {
        return Err(Error::UnsafePath);
    }
    let mut targets = Vec::new();
    let mut repositories = Vec::new();
    let repository_root = locations.base.join("repository");
    if let Some(meta) = kind(&repository_root)?
        && !meta.is_dir()
    {
        return Err(Error::UnsafePath);
    }
    for entry in children(&repository_root)? {
        let name = entry
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Error::UnsafePath)?;
        if !name.strip_prefix("repo_").is_some_and(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }) || !fs::symlink_metadata(&entry)?.is_dir()
        {
            return Err(Error::UnsafePath);
        }
        let index = entry.join("index.md");
        if !super::safe_path(&entry, &index)? {
            return Err(Error::UnsafePath);
        }
        let content = super::read_bounded(&index, super::Limits::default().max_bundle_bytes)?;
        let super::okf::Split::Block { yaml, .. } = super::okf::split(&content) else {
            return Err(Error::UnsafePath);
        };
        let metadata = super::okf::mapping(yaml).map_err(|_| Error::UnsafePath)?;
        if metadata["x-ycoding-repository"].as_str() != Some(name)
            || !content.contains(GENERATED_INDEX)
        {
            return Err(Error::UnsafePath);
        }
        repositories.push(name.to_owned());
    }
    for path in [
        repository_root,
        locations.base.join("knowledge"),
        locations.data.join(RECALL),
    ] {
        if kind(&path)?.is_some() {
            targets.push(path);
        }
    }
    if let Some(parent) = locations.base.parent() {
        for entry in children(parent)? {
            if entry
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(MIGRATION_PREFIX))
            {
                return Err(Error::UnsafePath);
            }
        }
    }
    targets.sort();
    targets.dedup();
    for target in &targets {
        let meta = kind(target)?.ok_or(Error::NotFound)?;
        if !meta.is_dir() {
            return Err(Error::UnsafePath);
        }
    }
    let mut inventory = Vec::new();
    for target in &targets {
        part(&mut inventory, target.as_os_str().as_encoded_bytes());
        describe(target, target, &mut inventory)?;
    }
    Ok(Plan {
        digest: sha256(inventory),
        targets,
        repositories,
    })
}

fn part(inventory: &mut Vec<u8>, value: &[u8]) {
    inventory.extend_from_slice(&(value.len() as u64).to_be_bytes());
    inventory.extend_from_slice(value);
}

fn describe(root: &Path, path: &Path, inventory: &mut Vec<u8>) -> Result<(), Error> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_symlink() || !(meta.is_dir() || meta.is_file()) {
        return Err(Error::UnsafePath);
    }
    inventory.push(if meta.is_dir() { b'd' } else { b'f' });
    part(
        inventory,
        path.strip_prefix(root)
            .map_err(|_| Error::UnsafePath)?
            .as_os_str()
            .as_encoded_bytes(),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        inventory.extend_from_slice(&meta.permissions().mode().to_be_bytes());
    }
    if meta.is_dir() {
        for child in children(path)? {
            describe(root, &child, inventory)?;
        }
    } else {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(Error::UnsafePath);
        }
        let mut digest = Context::new(&SHA256);
        let mut buffer = [0; 65536];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        part(inventory, digest.finish().as_ref());
    }
    Ok(())
}

pub(super) fn copy(source: &Path, destination: &Path) -> Result<(), Error> {
    let meta = fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        return Err(Error::UnsafePath);
    }
    if meta.is_dir() {
        fs::create_dir_all(destination)?;
        for child in children(source)? {
            copy(
                &child,
                &destination.join(child.file_name().ok_or(Error::UnsafePath)?),
            )?;
        }
        fs::set_permissions(destination, meta.permissions())?;
        return Ok(());
    }
    if !meta.is_file() {
        return Err(Error::UnsafePath);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        let mut input = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(source)?;
        let meta = input.metadata()?;
        if !meta.is_file() {
            return Err(Error::UnsafePath);
        }
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(destination)?;
        io::copy(&mut input, &mut output)?;
        output.set_permissions(meta.permissions())?;
        output.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        Err(Error::UnsafePath)
    }
}

fn verify(source: &Path, backup: &Path) -> Result<(), Error> {
    let mut original = Vec::new();
    let mut copied = Vec::new();
    describe(source, source, &mut original)?;
    describe(backup, backup, &mut copied)?;
    if original != copied {
        return Err(Error::Unavailable);
    }
    Ok(())
}

fn label(locations: &Locations, target: &Path) -> PathBuf {
    target
        .strip_prefix(&locations.data)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| {
            PathBuf::from("external").join(
                target
                    .to_string_lossy()
                    .trim_start_matches('/')
                    .replace('/', "_"),
            )
        })
}

fn hold_writers(locations: &Locations, plan: &Plan) -> Result<Vec<fs::File>, Error> {
    let mut held = Vec::new();
    for repository in &plan.repositories {
        let path = locations
            .base
            .join("repository")
            .join(repository)
            .join(".locks/collection.lock");
        let Some(meta) = kind(&path)? else {
            continue;
        };
        if !meta.is_file() {
            return Err(Error::UnsafePath);
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(&path)?;
        file.try_lock().map_err(|_| Error::Unavailable)?;
        held.push(file);
    }
    Ok(held)
}

pub fn apply(
    locations: &Locations,
    expected_digest: &str,
    archive: &Path,
    now: DateTime<Utc>,
) -> Result<Report, Error> {
    let plan = plan(locations)?;
    if plan.digest != expected_digest {
        return Err(Error::StaleContent);
    }
    if !archive.is_absolute()
        || super::canonical(archive)? != archive
        || plan
            .targets
            .iter()
            .any(|target| archive.starts_with(target) || target.starts_with(archive))
        || locations.base.starts_with(archive)
        || archive.starts_with(&locations.base)
    {
        return Err(Error::UnsafePath);
    }
    let _writers = hold_writers(locations, &plan)?;
    if let Some(meta) = kind(archive)? {
        if !meta.is_dir() || !children(archive)?.is_empty() {
            return Err(Error::UnsafePath);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(Error::UnsafePath);
            }
        }
    } else {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(archive)?;
    }
    let mut labels = std::collections::BTreeSet::new();
    for target in &plan.targets {
        if !labels.insert(label(locations, target)) {
            return Err(Error::UnsafePath);
        }
        copy(target, &archive.join(label(locations, target)))?;
    }
    for target in &plan.targets {
        let backup = archive.join(label(locations, target));
        verify(target, &backup)?;
    }
    if self::plan(locations)?.digest != expected_digest {
        return Err(Error::StaleContent);
    }
    for target in &plan.targets {
        fs::remove_dir_all(target)?;
    }
    let mut initialized = Vec::new();
    let mut bundles = vec![(Scope::Knowledge, None, locations.base.join("knowledge"))];
    bundles.extend(plan.repositories.iter().map(|id| {
        (
            Scope::Repository,
            Some(id.as_str()),
            locations.base.join("repository").join(id),
        )
    }));
    for (scope, repository, root) in bundles {
        create_root(&root)?;
        let index = format!("{}{}\n", fresh_front(scope, repository), GENERATED_INDEX);
        atomic(&root, &root.join("index.md"), index)?;
        let log = format!(
            "# Memory log\n\n## {}\n* **Initialization**: Created the memory bundle.\n",
            now.format("%Y-%m-%d")
        );
        atomic(&root, &root.join("log.md"), log)?;
        initialized.push(root);
    }
    Ok(Report {
        removed: plan.targets,
        archive: archive.to_path_buf(),
        initialized,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const REPOSITORY: &str =
        "repo_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    struct Fixture {
        root: PathBuf,
        locations: Locations,
    }

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "ycoding-memory-reset-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            let root = fs::canonicalize(root).unwrap();
            let data = root.join("data");
            let base = data.join("memory");
            let repository = base.join("repository").join(REPOSITORY);
            fs::create_dir_all(repository.join(".locks")).unwrap();
            fs::write(repository.join("old.md"), b"old1").unwrap();
            fs::write(
                repository.join("index.md"),
                format!(
                    "{}{}\n",
                    fresh_front(Scope::Repository, Some(REPOSITORY)),
                    GENERATED_INDEX
                ),
            )
            .unwrap();
            Self {
                root,
                locations: Locations { base, data },
            }
        }

        fn apply(&self, plan: &Plan, archive: &Path) -> Result<Report, Error> {
            apply(&self.locations, &plan.digest, archive, Utc::now())
        }

        fn old(&self) -> PathBuf {
            self.locations
                .base
                .join("repository")
                .join(REPOSITORY)
                .join("old.md")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).unwrap();
        }
    }

    #[test]
    fn same_length_replacement_invalidates_preview() {
        let fixture = Fixture::new();
        let preview = plan(&fixture.locations).unwrap();
        fs::write(fixture.old(), b"new2").unwrap();
        assert_eq!(
            fixture.apply(&preview, &fixture.root.join("archive")),
            Err(Error::StaleContent)
        );
        assert_eq!(fs::read(fixture.old()).unwrap(), b"new2");
    }

    #[test]
    fn active_writer_blocks_reset_and_preserves_source() {
        let fixture = Fixture::new();
        let lock_path = fixture
            .locations
            .base
            .join("repository")
            .join(REPOSITORY)
            .join(".locks/collection.lock");
        let lock = fs::File::create(lock_path).unwrap();
        lock.try_lock().unwrap();
        let preview = plan(&fixture.locations).unwrap();
        assert!(
            fixture
                .apply(&preview, &fixture.root.join("archive"))
                .is_err()
        );
        assert_eq!(fs::read(fixture.old()).unwrap(), b"old1");
    }

    #[test]
    fn held_collection_lock_refuses_reset_until_released() {
        let fixture = Fixture::new();
        let lock_path = fixture
            .locations
            .base
            .join("repository")
            .join(REPOSITORY)
            .join(".locks/collection.lock");
        let lock = fs::File::create(&lock_path).unwrap();
        lock.try_lock().unwrap();
        let preview = plan(&fixture.locations).unwrap();
        let archive = fixture.root.join("archive");
        assert_eq!(fixture.apply(&preview, &archive), Err(Error::Unavailable));
        assert_eq!(fs::read(fixture.old()).unwrap(), b"old1");
        assert_eq!(plan(&fixture.locations).unwrap(), preview);
        assert!(!archive.exists());
        drop(lock);
        let report = fixture.apply(&preview, &archive).unwrap();
        assert_eq!(report.archive, archive);
        assert!(!fixture.old().exists());
        assert_eq!(
            fs::read(
                archive
                    .join("memory/repository")
                    .join(REPOSITORY)
                    .join("old.md")
            )
            .unwrap(),
            b"old1"
        );
    }

    #[test]
    fn archive_comparison_checks_content_and_relative_paths() {
        let fixture = Fixture::new();
        let source = fixture.locations.base.join("repository").join(REPOSITORY);
        let backup = fixture.root.join("archive");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("nested/file"), b"aaaa").unwrap();
        copy(&source, &backup).unwrap();
        verify(&source, &backup).unwrap();
        fs::write(backup.join("nested/file"), b"bbbb").unwrap();
        assert_eq!(verify(&source, &backup), Err(Error::Unavailable));
        assert_eq!(fs::read(source.join("nested/file")).unwrap(), b"aaaa");
        fs::write(backup.join("nested/file"), b"aaaa").unwrap();
        fs::rename(backup.join("nested/file"), backup.join("file")).unwrap();
        assert_eq!(verify(&source, &backup), Err(Error::Unavailable));
    }

    #[cfg(unix)]
    #[test]
    fn archive_file_copy_preserves_content_and_refuses_existing_destination() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        let source = fixture.old();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
        let archive = fixture.root.join("archive-file");
        copy(&source, &archive).unwrap();
        assert_eq!(fs::read(&archive).unwrap(), b"old1");
        assert_eq!(
            fs::metadata(&archive).unwrap().permissions().mode() & 0o777,
            0o640
        );
        fs::write(&source, b"new2").unwrap();
        assert!(copy(&source, &archive).is_err());
        assert_eq!(fs::read(&archive).unwrap(), b"old1");
        assert_eq!(fs::read(&source).unwrap(), b"new2");
    }

    #[cfg(not(unix))]
    #[test]
    fn archive_file_copy_fails_closed_without_changing_source_or_destination() {
        let fixture = Fixture::new();
        let archive = fixture.root.join("archive-file");
        assert_eq!(copy(&fixture.old(), &archive), Err(Error::UnsafePath));
        assert!(!archive.exists());
        assert_eq!(fs::read(fixture.old()).unwrap(), b"old1");
    }

    #[cfg(unix)]
    #[test]
    fn archive_file_copy_rejects_symlinks_without_changing_their_targets() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let outside = fixture.root.join("outside");
        fs::write(&outside, b"preserve").unwrap();
        let source_link = fixture.root.join("source-link");
        symlink(&outside, &source_link).unwrap();
        let archive = fixture.root.join("archive-file");
        assert!(copy(&source_link, &archive).is_err());
        assert!(!archive.exists());
        symlink(&outside, &archive).unwrap();
        assert!(copy(&fixture.old(), &archive).is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"preserve");
        assert_eq!(fs::read(fixture.old()).unwrap(), b"old1");
    }

    #[test]
    fn unowned_repository_entry_blocks_the_plan() {
        let fixture = Fixture::new();
        let other = fixture.locations.base.join("repository/personal");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("keep"), b"unrelated").unwrap();
        assert_eq!(plan(&fixture.locations), Err(Error::UnsafePath));
        assert_eq!(fs::read(other.join("keep")).unwrap(), b"unrelated");
        assert_eq!(fs::read(fixture.old()).unwrap(), b"old1");
    }

    #[test]
    fn migration_prefix_without_ownership_evidence_blocks_the_plan() {
        let fixture = Fixture::new();
        let other = fixture
            .locations
            .data
            .join(".ycoding-memory-migration-personal");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("keep"), b"unrelated").unwrap();
        assert_eq!(plan(&fixture.locations), Err(Error::UnsafePath));
        assert_eq!(fs::read(other.join("keep")).unwrap(), b"unrelated");
        assert_eq!(fs::read(fixture.old()).unwrap(), b"old1");
    }

    #[test]
    fn successful_reset_is_not_repeated_against_new_content() {
        let fixture = Fixture::new();
        let first = plan(&fixture.locations).unwrap();
        let archive = fixture.root.join("archive-one");
        fixture.apply(&first, &archive).unwrap();
        assert_eq!(
            fs::read(
                archive
                    .join("memory/repository")
                    .join(REPOSITORY)
                    .join("old.md")
            )
            .unwrap(),
            b"old1"
        );
        fs::write(fixture.old(), b"new3").unwrap();
        assert_eq!(
            fixture.apply(&first, &fixture.root.join("archive-two")),
            Err(Error::StaleContent)
        );
        assert_eq!(fs::read(fixture.old()).unwrap(), b"new3");
    }

    #[test]
    fn reset_removes_only_memory_and_recall_and_preserves_unrelated_data() {
        let fixture = Fixture::new();
        let unrelated = [
            "skills/example/SKILL.md",
            "sessions/history",
            "credentials",
            "config",
        ];
        for path in unrelated {
            let target = fixture.locations.data.join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(target, b"keep").unwrap();
        }
        let preview = plan(&fixture.locations).unwrap();
        let archive = fixture.root.join("archive");
        fixture.apply(&preview, &archive).unwrap();
        assert!(!fixture.old().exists());
        assert_eq!(
            fs::read(
                archive
                    .join("memory/repository")
                    .join(REPOSITORY)
                    .join("old.md")
            )
            .unwrap(),
            b"old1"
        );
        for path in unrelated {
            assert_eq!(
                fs::read(fixture.locations.data.join(path)).unwrap(),
                b"keep"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn nested_symlink_is_never_lost_from_source_or_rollback() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let outside = fixture.root.join("outside");
        fs::write(&outside, b"keep").unwrap();
        let link = fixture
            .locations
            .base
            .join("repository")
            .join(REPOSITORY)
            .join("link");
        symlink(&outside, &link).unwrap();
        let preview = match plan(&fixture.locations) {
            Ok(preview) => preview,
            Err(Error::UnsafePath) => {
                assert_eq!(fs::read_link(link).unwrap(), outside);
                return;
            }
            Err(error) => panic!("unexpected error: {error}"),
        };
        let archive = fixture.root.join("archive");
        match fixture.apply(&preview, &archive) {
            Ok(_) => assert_eq!(
                fs::read_link(
                    archive
                        .join("memory/repository")
                        .join(REPOSITORY)
                        .join("link")
                )
                .unwrap(),
                outside
            ),
            Err(_) => assert_eq!(fs::read_link(link).unwrap(), outside),
        }
        assert_eq!(fs::read(outside).unwrap(), b"keep");
    }

    #[cfg(unix)]
    #[test]
    fn archive_symlink_alias_inside_memory_is_refused() {
        use std::os::unix::fs::symlink;
        let fixture = Fixture::new();
        let alias = fixture.root.join("alias");
        symlink(&fixture.locations.base, &alias).unwrap();
        let preview = plan(&fixture.locations).unwrap();
        assert!(fixture.apply(&preview, &alias.join("archive")).is_err());
        assert_eq!(fs::read(fixture.old()).unwrap(), b"old1");
    }
}
