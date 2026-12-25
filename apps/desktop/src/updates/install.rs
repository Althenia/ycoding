use std::path::Path;

use crate::ui::DesktopUpdate;

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
use super::staging::StagedArchive;

pub(crate) const fn supported() -> bool {
    cfg!(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    ))
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[allow(dead_code)]
    #[error("In-app updates require a signed Apple silicon Desktop installation.")]
    Unsupported,
    #[cfg(any(
        test,
        all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "local-bundle")
        )
    ))]
    #[error("The selected release changed. Check for updates again.")]
    ReleaseChanged,
    #[cfg(any(
        test,
        all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "local-bundle")
        )
    ))]
    #[error("The update archive could not be unpacked as a Desktop application.")]
    Archive,
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    ))]
    #[error(transparent)]
    Stage(#[from] super::staging::StageError),
    #[cfg(any(
        test,
        all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "local-bundle")
        )
    ))]
    #[error(transparent)]
    Verification(#[from] crate::resources::ResourceError),
    #[cfg(any(
        test,
        all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "local-bundle")
        )
    ))]
    #[error("The application could not be exchanged. The installed copy is unchanged.")]
    Exchange,
    #[cfg(any(
        all(test, unix),
        all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "local-bundle")
        )
    ))]
    #[error("The TUI and runtime update failed. The previous Desktop application was restored.")]
    Cli,
    #[cfg(any(
        all(test, unix),
        all(
            target_os = "macos",
            target_arch = "aarch64",
            not(feature = "local-bundle")
        )
    ))]
    #[error(
        "The TUI and runtime update failed. Desktop could not be restored. The previous application is in the hidden .ycoding-desktop-update- folder beside Desktop."
    )]
    Rollback,
}

impl Error {
    pub(crate) fn restored_previous(&self) -> bool {
        match self {
            #[cfg(any(
                test,
                all(
                    target_os = "macos",
                    target_arch = "aarch64",
                    not(feature = "local-bundle")
                )
            ))]
            Self::Cli => true,
            _ => false,
        }
    }
}

pub(crate) async fn install(
    installed: &Path,
    current: &str,
    release: &DesktopUpdate,
    restart_service: bool,
) -> Result<(), Error> {
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    ))]
    {
        use crate::resources::Bundle;
        use std::{process::Stdio, time::Duration};

        let assets = selected_assets(current, release)?;
        Bundle::new(installed, current).verify().await?;
        let mut receipt = super::staging::stage(installed, &assets).await?;
        let mut extract = compio::process::Command::new("/usr/bin/ditto");
        extract
            .args(["-x", "-k"])
            .arg(receipt.path())
            .arg(receipt.directory())
            .env_clear()
            .stdin(Stdio::null())
            .unwrap()
            .stdout(Stdio::null())
            .unwrap()
            .stderr(Stdio::null())
            .unwrap();
        let child = extract.spawn().map_err(|_| Error::Archive)?;
        let mut guard = crate::runtime::KillOnDrop::new(child.id());
        if !matches!(
            crate::runtime::timeout(Duration::from_secs(120), async move {
                let status = child.wait().await;
                guard.disarm();
                status
            })
            .await,
            Ok(Ok(status)) if status.success()
        ) {
            return Err(Error::Archive);
        }
        apply_staged(
            installed,
            &mut receipt,
            &release.version,
            async |path, version| {
                // Enforce the actual leaf requirement, signed release version and runtime integrity.
                Bundle::new(path, version)
                    .verify()
                    .await
                    .map(|runtime| runtime.sha256().to_owned())
            },
            atomic_exchange,
            super::cli::install,
        )
        .await?;
        if restart_service
            && let Some(home) =
                std::env::var_os("HOME").filter(|home| Path::new(home).is_absolute())
        {
            super::cli::restart_service(Path::new(&home)).await;
        }
        Ok(())
    }
    #[cfg(not(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )))]
    {
        let _ = (installed, current, release, restart_service);
        Err(Error::Unsupported)
    }
}

#[cfg(any(
    test,
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn selected_assets(current: &str, release: &DesktopUpdate) -> Result<super::ReleaseAssets, Error> {
    let tag = release
        .release_url
        .strip_prefix(super::RELEASE_PAGE)
        .and_then(|path| path.strip_prefix('/'))
        .ok_or(Error::ReleaseChanged)?;
    let version = super::eligible_tag(tag).ok_or(Error::ReleaseChanged)?;
    if version != release.version
        || !release.available
        || !release.desktop_artifacts_listed
        || !crate::resources::valid_version(current)
        || !super::is_newer(version, current)
    {
        return Err(Error::ReleaseChanged);
    }
    Ok(super::canonical_assets(version).0)
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
async fn apply_staged(
    installed: &Path,
    receipt: &mut StagedArchive,
    version: &str,
    verify: impl AsyncFn(&Path, &str) -> Result<String, crate::resources::ResourceError>,
    exchange: impl Fn(&Path, &Path) -> std::io::Result<()>,
    install_cli: impl AsyncFnOnce(&str, &str, &str) -> bool,
) -> Result<(), Error> {
    struct Rollback<'a, F: FnOnce() -> std::io::Result<()>> {
        receipt: &'a mut StagedArchive,
        restore: Option<F>,
    }

    impl<F: FnOnce() -> std::io::Result<()>> Rollback<'_, F> {
        fn rollback(&mut self) -> Result<(), Error> {
            if let Some(restore) = self.restore.take()
                && restore().is_err()
            {
                self.receipt.retain_backup();
                return Err(Error::Rollback);
            }
            Ok(())
        }
    }

    impl<F: FnOnce() -> std::io::Result<()>> Drop for Rollback<'_, F> {
        fn drop(&mut self) {
            let _ = self.rollback();
        }
    }

    let staged = extracted_app(receipt.directory()).map_err(|_| Error::Archive)?;
    let runtime_sha256 = verify(&staged, version).await?;
    replace(installed, &staged, &exchange)?;
    let mut guard = Rollback {
        receipt,
        restore: Some(|| exchange(installed, &staged)),
    };
    if !install_cli(version, &guard.receipt.cli_sha256, &runtime_sha256).await {
        guard.rollback()?;
        return Err(Error::Cli);
    }
    guard.restore = None;
    guard.receipt.retain_backup();
    guard.receipt.cleanup_scratch();
    let _ = write_rollback_manifest(
        installed,
        version,
        &runtime_sha256,
        guard.receipt.directory(),
        &staged,
    );
    Ok(())
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
const ROLLBACK_MANIFEST_FILE: &str = ".ycoding-desktop-rollback-manifest.json";
#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
const ROLLBACK_MANIFEST_SCHEMA: u32 = 1;
#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
const ROLLBACK_MANIFEST_OWNER: &str = "ycoding-desktop-updater";
#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
const ROLLBACK_MANIFEST_STATE_COMMITTED: &str = "committed";
#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
const ROLLBACK_DIR_PREFIX: &str = ".ycoding-desktop-update-";
#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
const MAX_ROLLBACK_MANIFEST_BYTES: u64 = 16 * 1024;
#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
const MAX_ROLLBACK_WALK_ENTRIES: usize = 65_536;

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DesktopRollbackManifest {
    schema_version: u32,
    owner: String,
    state: String,
    target_app_name: String,
    target_version: String,
    target_runtime_sha256: String,
    rollback_dir_name: String,
    rollback_dir_identity: String,
    rollback_app_name: String,
    rollback_app_identity: String,
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
#[derive(Debug, Eq, PartialEq)]
enum DesktopRollbackOutcome {
    None,
    Removed(u64),
    Retained,
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
#[derive(Debug, Eq, PartialEq)]
struct RollbackCleanupReport {
    desktop: DesktopRollbackOutcome,
    cli_cleaned: bool,
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn current_euid() -> u32 {
    unsafe { libc::geteuid() }
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn entry_identity(meta: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!(
        "{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.ctime(),
        meta.ctime_nsec()
    )
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn is_valid_rollback_dir_name(name: &str) -> bool {
    let Some(suffix) = name.strip_prefix(ROLLBACK_DIR_PREFIX) else {
        return false;
    };
    suffix.len() == 32
        && suffix
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn is_valid_app_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    ) && Path::new(name)
        .extension()
        .is_some_and(|extension| extension == "app")
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn owned_directory(path: &Path, euid: u32) -> Option<std::fs::Metadata> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path).ok()?;
    (meta.file_type().is_dir() && meta.uid() == euid).then_some(meta)
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn directory_writable(path: &Path) -> bool {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(c_path.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn write_rollback_manifest(
    installed: &Path,
    version: &str,
    runtime_sha256: &str,
    rollback_dir: &Path,
    rollback_app: &Path,
) -> std::io::Result<()> {
    use ring::rand::{SecureRandom, SystemRandom};
    use std::{
        fs::OpenOptions,
        io::{ErrorKind, Write},
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };

    let euid = current_euid();
    let parent = installed
        .parent()
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "missing app parent"))?;
    let _ = owned_directory(parent, euid)
        .ok_or_else(|| std::io::Error::new(ErrorKind::PermissionDenied, "untrusted app parent"))?;
    let target_app_name = installed
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_valid_app_name(name))
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "invalid app name"))?;
    let rollback_dir_name = rollback_dir
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_valid_rollback_dir_name(name))
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "invalid rollback dir"))?;
    let rollback_app_name = rollback_app
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_valid_app_name(name))
        .ok_or_else(|| std::io::Error::new(ErrorKind::InvalidInput, "invalid rollback app"))?;
    if rollback_dir.parent() != Some(parent)
        || rollback_app.parent() != Some(rollback_dir)
        || !is_valid_sha256_hex(runtime_sha256)
        || !crate::resources::valid_version(version)
    {
        return Err(std::io::Error::new(
            ErrorKind::InvalidInput,
            "invalid rollback manifest inputs",
        ));
    }
    let dir_meta = owned_directory(rollback_dir, euid).ok_or_else(|| {
        std::io::Error::new(ErrorKind::PermissionDenied, "untrusted rollback dir")
    })?;
    let app_meta = owned_directory(rollback_app, euid).ok_or_else(|| {
        std::io::Error::new(ErrorKind::PermissionDenied, "untrusted rollback app")
    })?;

    let manifest_path = parent.join(ROLLBACK_MANIFEST_FILE);
    match std::fs::symlink_metadata(&manifest_path) {
        Ok(meta) if meta.file_type().is_file() && meta.uid() == euid => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        _ => {
            return Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "untrusted existing rollback manifest",
            ));
        }
    }

    let manifest = DesktopRollbackManifest {
        schema_version: ROLLBACK_MANIFEST_SCHEMA,
        owner: ROLLBACK_MANIFEST_OWNER.into(),
        state: ROLLBACK_MANIFEST_STATE_COMMITTED.into(),
        target_app_name: target_app_name.into(),
        target_version: version.into(),
        target_runtime_sha256: runtime_sha256.into(),
        rollback_dir_name: rollback_dir_name.into(),
        rollback_dir_identity: entry_identity(&dir_meta),
        rollback_app_name: rollback_app_name.into(),
        rollback_app_identity: entry_identity(&app_meta),
    };
    let bytes = serde_json::to_vec(&manifest)
        .map_err(|error| std::io::Error::new(ErrorKind::InvalidData, error))?;
    let mut random = [0_u8; 8];
    SystemRandom::new()
        .fill(&mut random)
        .map_err(|_| std::io::Error::other("randomness unavailable"))?;
    let mut suffix = String::with_capacity(16);
    for byte in random {
        use std::fmt::Write as _;
        let _ = write!(suffix, "{byte:02x}");
    }
    let temp_path = parent.join(format!(".ycoding-desktop-rollback-manifest.{suffix}.tmp"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp_path)?;
    if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    drop(file);
    if let Err(error) = std::fs::rename(&temp_path, &manifest_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    Ok(())
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn verified_rollback_dir_bytes(
    rollback_dir: &Path,
    expected_app_name: &str,
    expected_app_identity: &str,
    euid: u32,
) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let mut top_entries = std::fs::read_dir(rollback_dir).ok()?;
    let first = top_entries.next()?.ok()?;
    if top_entries.next().is_some() || first.file_name().to_str() != Some(expected_app_name) {
        return None;
    }
    let rollback_app = rollback_dir.join(expected_app_name);
    let app_meta = owned_directory(&rollback_app, euid)?;
    if entry_identity(&app_meta) != expected_app_identity {
        return None;
    }
    let mut stack = vec![rollback_app];
    let mut seen = 0_usize;
    let mut total_bytes = 0_u64;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).ok()? {
            seen = seen.checked_add(1)?;
            if seen > MAX_ROLLBACK_WALK_ENTRIES {
                return None;
            }
            let entry = entry.ok()?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).ok()?;
            if meta.uid() != euid {
                return None;
            }
            let file_type = meta.file_type();
            if file_type.is_symlink() {
                return None;
            } else if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
            } else {
                return None;
            }
        }
    }
    Some(total_bytes)
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn cleanup_desktop_rollback_manifest(
    installed: &Path,
    current: &str,
    verified_runtime_sha256: &str,
) -> DesktopRollbackOutcome {
    use std::{io::ErrorKind, os::unix::fs::MetadataExt};

    let euid = current_euid();
    let Some(parent) = installed.parent() else {
        return DesktopRollbackOutcome::Retained;
    };
    let Some(installed_name) = installed
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_valid_app_name(name))
    else {
        return DesktopRollbackOutcome::Retained;
    };
    if owned_directory(parent, euid).is_none() || owned_directory(installed, euid).is_none() {
        return DesktopRollbackOutcome::Retained;
    }
    let manifest_path = parent.join(ROLLBACK_MANIFEST_FILE);
    let manifest_meta = match std::fs::symlink_metadata(&manifest_path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return DesktopRollbackOutcome::None,
        Err(_) => return DesktopRollbackOutcome::Retained,
    };
    if !manifest_meta.file_type().is_file()
        || manifest_meta.uid() != euid
        || manifest_meta.len() > MAX_ROLLBACK_MANIFEST_BYTES
    {
        return DesktopRollbackOutcome::Retained;
    }
    let Ok(raw) = std::fs::read(&manifest_path) else {
        return DesktopRollbackOutcome::Retained;
    };
    let Ok(manifest) = serde_json::from_slice::<DesktopRollbackManifest>(&raw) else {
        return DesktopRollbackOutcome::Retained;
    };
    if manifest.schema_version != ROLLBACK_MANIFEST_SCHEMA
        || manifest.owner != ROLLBACK_MANIFEST_OWNER
        || manifest.state != ROLLBACK_MANIFEST_STATE_COMMITTED
        || manifest.target_app_name != installed_name
        || manifest.target_version != current
        || !is_valid_sha256_hex(&manifest.target_runtime_sha256)
        || manifest.target_runtime_sha256 != verified_runtime_sha256
        || !is_valid_rollback_dir_name(&manifest.rollback_dir_name)
        || !is_valid_app_name(&manifest.rollback_app_name)
    {
        return DesktopRollbackOutcome::Retained;
    }
    let rollback_dir = parent.join(&manifest.rollback_dir_name);
    let reclaimed = match std::fs::symlink_metadata(&rollback_dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Ok(dir_meta) => {
            if !dir_meta.file_type().is_dir()
                || dir_meta.uid() != euid
                || entry_identity(&dir_meta) != manifest.rollback_dir_identity
            {
                return DesktopRollbackOutcome::Retained;
            }
            let Some(bytes) = verified_rollback_dir_bytes(
                &rollback_dir,
                &manifest.rollback_app_name,
                &manifest.rollback_app_identity,
                euid,
            ) else {
                return DesktopRollbackOutcome::Retained;
            };
            if !directory_writable(parent) {
                return DesktopRollbackOutcome::Retained;
            }
            if std::fs::remove_dir_all(&rollback_dir).is_err() {
                return DesktopRollbackOutcome::Retained;
            }
            Some(bytes)
        }
        Err(_) => return DesktopRollbackOutcome::Retained,
    };
    if std::fs::remove_file(&manifest_path).is_err() {
        return DesktopRollbackOutcome::Retained;
    }
    match reclaimed {
        Some(bytes) => DesktopRollbackOutcome::Removed(bytes),
        None => DesktopRollbackOutcome::None,
    }
}

#[cfg(any(
    all(test, unix),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
async fn cleanup_verified_rollback_with(
    installed: &Path,
    current: &str,
    ready: bool,
    verify: impl AsyncFn(&Path, &str) -> Result<String, crate::resources::ResourceError>,
    cleanup_cli: impl AsyncFnOnce() -> bool,
) -> RollbackCleanupReport {
    let manifest_present = installed.parent().is_some_and(|parent| {
        std::fs::symlink_metadata(parent.join(ROLLBACK_MANIFEST_FILE)).is_ok()
    });
    if !ready {
        return RollbackCleanupReport {
            desktop: if manifest_present {
                DesktopRollbackOutcome::Retained
            } else {
                DesktopRollbackOutcome::None
            },
            cli_cleaned: false,
        };
    }
    let Ok(runtime_sha256) = verify(installed, current).await else {
        return RollbackCleanupReport {
            desktop: if manifest_present {
                DesktopRollbackOutcome::Retained
            } else {
                DesktopRollbackOutcome::None
            },
            cli_cleaned: false,
        };
    };
    let installed = installed.to_path_buf();
    let current = current.to_owned();
    let desktop = crate::runtime::spawn_blocking(move || {
        cleanup_desktop_rollback_manifest(&installed, &current, &runtime_sha256)
    })
    .await
    .unwrap_or(DesktopRollbackOutcome::Retained);
    let cli_cleaned = desktop != DesktopRollbackOutcome::Retained && cleanup_cli().await;
    RollbackCleanupReport {
        desktop,
        cli_cleaned,
    }
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "local-bundle")
))]
pub(crate) async fn finish_abandoned_install(
    installed: &Path,
    current: &str,
) -> Result<bool, String> {
    if !super::cli::abandoned_install_present(current) {
        return Ok(false);
    }
    let Ok(runtime) = crate::resources::Bundle::new(installed, current)
        .verify()
        .await
    else {
        return Err(super::cli::unfinished_message(current));
    };
    if super::cli::finish_install(current, runtime.sha256()).await {
        Ok(true)
    } else {
        Err(super::cli::unfinished_message(current))
    }
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "local-bundle")
))]
pub(crate) async fn cleanup_verified_rollback(installed: &Path, current: &str) -> bool {
    let desktop_manifest_present = installed.parent().is_some_and(|parent| {
        std::fs::symlink_metadata(parent.join(ROLLBACK_MANIFEST_FILE)).is_ok()
    });
    let cli_manifest_present = super::cli::rollback_manifest_present();
    if !desktop_manifest_present && !cli_manifest_present {
        return true;
    }
    let report = cleanup_verified_rollback_with(
        installed,
        current,
        true,
        async |path, version| {
            crate::resources::Bundle::new(path, version)
                .verify()
                .await
                .map(|runtime| runtime.sha256().to_owned())
        },
        super::cli::cleanup_rollback,
    )
    .await;
    match report.desktop {
        DesktopRollbackOutcome::None => report.cli_cleaned,
        DesktopRollbackOutcome::Removed(bytes) => {
            let _ = bytes;
            report.cli_cleaned
        }
        DesktopRollbackOutcome::Retained => false,
    }
}

#[cfg(any(
    test,
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn extracted_app(directory: &Path) -> std::io::Result<std::path::PathBuf> {
    let mut app = None;
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        if entry
            .path()
            .extension()
            .is_some_and(|extension| extension == "app")
        {
            if app.is_some() || !entry.file_type()?.is_dir() {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            app = Some(entry.path());
        }
    }
    app.ok_or_else(|| std::io::ErrorKind::NotFound.into())
}

#[cfg(any(
    test,
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )
))]
fn replace(
    installed: &Path,
    staged: &Path,
    exchange: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), Error> {
    let directory = |path| std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir());
    let stage = staged.parent().ok_or(Error::Exchange)?;
    if !installed.is_absolute()
        || installed == stage
        || stage.parent() != installed.parent()
        || !directory(installed)
        || !directory(stage)
        || !directory(staged)
    {
        return Err(Error::Exchange);
    }
    exchange(installed, staged).map_err(|_| Error::Exchange)
}

#[cfg(all(
    target_os = "macos",
    any(test, all(target_arch = "aarch64", not(feature = "local-bundle")))
))]
fn atomic_exchange(installed: &Path, staged: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let installed = CString::new(installed.as_os_str().as_bytes())?;
    let staged = CString::new(staged.as_os_str().as_bytes())?;
    // Both verified directories are on the same volume. Failure leaves both names intact.
    let result = unsafe {
        libc::renameatx_np(
            libc::AT_FDCWD,
            installed.as_ptr(),
            libc::AT_FDCWD,
            staged.as_ptr(),
            libc::RENAME_SWAP,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> DesktopUpdate {
        DesktopUpdate {
            version: "1.2.3".into(),
            available: true,
            release_url: "https://github.com/Althenia/ycoding/releases/tag/v1.2.3".into(),
            notes: String::new(),
            desktop_artifacts_listed: true,
        }
    }

    #[test]
    fn uses_only_canonical_newer_release_assets() {
        let mut release = release();
        let assets = selected_assets("1.2.2", &release).unwrap();
        assert!(
            assets
                .checksums_url
                .ends_with("/v1.2.3/ycoding-1.2.3-checksums.txt")
        );
        assert!(selected_assets("1.2.3", &release).is_err());
        assert!(selected_assets("1.2.3-rc.1", &release).is_ok());
        release.desktop_artifacts_listed = false;
        assert!(selected_assets("1.2.2", &release).is_err());
        release.desktop_artifacts_listed = true;
        release.release_url = release.release_url.replace("/v1.2.3", "/desktop-v1.2.3");
        assert!(selected_assets("1.2.2", &release).is_err());
        release.release_url = format!("{}/v1.2.4", super::super::RELEASE_PAGE);
        assert!(selected_assets("1.2.2", &release).is_err());
        release.release_url = format!("{}/v1.2.3", super::super::RELEASE_PAGE);
        release.release_url = release.release_url.replace("github.com", "example.invalid");
        assert!(selected_assets("1.2.2", &release).is_err());
    }

    #[cfg(unix)]
    #[compio::test]
    async fn synthetic_validation_and_exchange_failure_preserve_the_original() {
        use crate::resources::ResourceError;
        use std::fs;
        let root = std::env::temp_dir().join(format!(
            "ycoding-update-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let installed = root.join("installed.app");
        fs::create_dir(&installed).unwrap();
        let mut receipt = StagedArchive::fixture(&installed);
        let staged = receipt.directory().join("staged.app");
        fs::write(installed.join("fixture"), b"original").unwrap();
        assert!(matches!(
            apply_staged(
                &installed,
                &mut receipt,
                "1.2.3",
                async |_, _| panic!(),
                |_, _| panic!(),
                async |_, _, _| panic!()
            )
            .await,
            Err(Error::Archive)
        ));
        fs::create_dir(&staged).unwrap();
        assert!(matches!(
            apply_staged(
                &installed,
                &mut receipt,
                "1.2.3",
                async |_, _| Err(ResourceError::Signature),
                |_, _| panic!(),
                async |_, _, _| panic!()
            )
            .await,
            Err(Error::Verification(ResourceError::Signature))
        ));
        assert!(matches!(
            apply_staged(
                &installed,
                &mut receipt,
                "1.2.3",
                async |path, version| {
                    assert_eq!(path, staged);
                    assert_eq!(version, "1.2.3");
                    Ok("cd".repeat(32))
                },
                |left, right| {
                    assert_eq!(left, installed);
                    assert_eq!(right, staged);
                    Err(std::io::Error::other("synthetic exchange failure"))
                },
                async |_, _, _| panic!()
            )
            .await,
            Err(Error::Exchange)
        ));
        assert_eq!(fs::read(installed.join("fixture")).unwrap(), b"original");
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn signed_swap_commits_only_with_cli_or_restores_or_retains_the_backup() {
        use std::{cell::Cell, fs, future::pending};
        for (success, cancel, fail_restore) in [
            (true, false, false),
            (false, false, false),
            (false, false, true),
            (false, true, false),
            (false, true, true),
        ] {
            let root = std::env::temp_dir().join(format!(
                "ycoding-swap-test-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            fs::create_dir(&root).unwrap();
            let installed = root.join("installed.app");
            fs::create_dir(&installed).unwrap();
            fs::write(installed.join("fixture"), "original").unwrap();
            let mut receipt = StagedArchive::fixture(&installed);
            let staged = receipt.directory().join("next.app");
            fs::create_dir(&staged).unwrap();
            fs::write(staged.join("fixture"), "next").unwrap();
            let called = Cell::new(false);
            let content = |app: &Path| fs::read_to_string(app.join("fixture")).unwrap();
            let update = apply_staged(
                &installed,
                &mut receipt,
                "0.1.2",
                async |path, version| {
                    assert_eq!((path, version), (staged.as_path(), "0.1.2"));
                    assert_eq!(content(&installed), "original");
                    Ok("cd".repeat(32))
                },
                |left, right| {
                    if called.get() && fail_restore {
                        return Err(std::io::Error::other("restore failed"));
                    }
                    atomic_exchange(left, right)
                },
                async |version, cli_sha256, runtime_sha256| {
                    assert!(!called.replace(true));
                    assert_eq!(version, "0.1.2");
                    assert_eq!(cli_sha256, "ab".repeat(32));
                    assert_eq!(runtime_sha256, "cd".repeat(32));
                    assert_eq!(content(&installed), "next");
                    assert_eq!(content(&staged), "original");
                    if cancel {
                        pending::<()>().await;
                    }
                    success
                },
            );
            if cancel {
                assert!(futures_util::FutureExt::now_or_never(update).is_none());
            } else {
                match (success, fail_restore, update.await) {
                    (true, false, Ok(()))
                    | (false, false, Err(Error::Cli))
                    | (false, true, Err(Error::Rollback)) => (),
                    outcome => panic!("unexpected transaction outcome: {outcome:?}"),
                }
            }
            drop(receipt);
            assert!(called.get());
            assert_eq!(
                content(&installed),
                if success || fail_restore {
                    "next"
                } else {
                    "original"
                }
            );
            if success || fail_restore {
                assert_eq!(content(&staged), "original");
                let manifest = root.join(".ycoding-desktop-rollback-manifest.json");
                assert_eq!(manifest.exists(), success);
            } else {
                assert!(!staged.parent().unwrap().exists());
            }
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn post_readiness_cleanup_verifies_identity_retries_permission_errors_and_preserves_user_backups()
     {
        use crate::resources::ResourceError;
        use std::{cell::Cell, fs, os::unix::fs::PermissionsExt};

        let root = std::env::temp_dir().join(format!(
            "ycoding-desktop-readiness-cleanup-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());

        let installed = root.join("YCoding Desktop.app");
        let user_backup = root.join("YCoding Desktop.app.user-backup");
        fs::create_dir(&installed).unwrap();
        fs::write(installed.join("fixture"), "original-bytes").unwrap();
        fs::create_dir(&user_backup).unwrap();
        fs::write(user_backup.join("keep"), "user-backup").unwrap();

        let mut receipt = StagedArchive::fixture(&installed);
        fs::write(receipt.path(), b"disposable-archive").unwrap();
        let staged = receipt.directory().join("YCoding Desktop.app");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("fixture"), "next").unwrap();
        let rollback_dir = receipt.directory().to_path_buf();
        let manifest_path = root.join(ROLLBACK_MANIFEST_FILE);
        let runtime_sha = "cd".repeat(32);

        apply_staged(
            &installed,
            &mut receipt,
            "0.15.0",
            async |_, _| Ok(runtime_sha.clone()),
            atomic_exchange,
            async |_, _, _| true,
        )
        .await
        .unwrap();
        drop(receipt);

        // Disposable archive scratch is removed on commit while rollback app and manifest stay intact.
        assert!(!rollback_dir.join("archive.zip").exists());
        assert_eq!(
            fs::read_to_string(rollback_dir.join("YCoding Desktop.app/fixture")).unwrap(),
            "original-bytes"
        );
        assert!(manifest_path.exists());

        // 1) Before verified readiness, nothing is verified or removed.
        let cli_calls = Cell::new(0_usize);
        let not_ready = cleanup_verified_rollback_with(
            &installed,
            "0.15.0",
            false,
            async |_, _| panic!("must not verify before readiness"),
            async || {
                cli_calls.set(cli_calls.get() + 1);
                true
            },
        )
        .await;
        assert_eq!(
            not_ready,
            RollbackCleanupReport {
                desktop: DesktopRollbackOutcome::Retained,
                cli_cleaned: false,
            }
        );
        assert_eq!(cli_calls.get(), 0);
        assert!(rollback_dir.exists());
        assert!(manifest_path.exists());

        // 2) Failed active bundle verification retains both Desktop and CLI rollback artifacts.
        let unverified = cleanup_verified_rollback_with(
            &installed,
            "0.15.0",
            true,
            async |_, _| Err(ResourceError::Signature),
            async || {
                cli_calls.set(cli_calls.get() + 1);
                true
            },
        )
        .await;
        assert_eq!(unverified.desktop, DesktopRollbackOutcome::Retained);
        assert!(!unverified.cli_cleaned);
        assert_eq!(cli_calls.get(), 0);
        assert!(rollback_dir.exists());

        // 3) Version or runtime digest mismatch retains Desktop rollback copy.
        let wrong_version = cleanup_verified_rollback_with(
            &installed,
            "0.14.0",
            true,
            async |_, _| Ok(runtime_sha.clone()),
            async || true,
        )
        .await;
        assert_eq!(wrong_version.desktop, DesktopRollbackOutcome::Retained);
        assert!(rollback_dir.exists());
        assert!(manifest_path.exists());

        let wrong_sha = cleanup_verified_rollback_with(
            &installed,
            "0.15.0",
            true,
            async |_, _| Ok("ef".repeat(32)),
            async || true,
        )
        .await;
        assert_eq!(wrong_sha.desktop, DesktopRollbackOutcome::Retained);
        assert!(
            !wrong_sha.cli_cleaned,
            "keep the paired CLI until the Desktop identity matches"
        );
        assert!(rollback_dir.exists());
        assert!(manifest_path.exists());

        // 4) Permission denial on parent retains rollback bundle whole and retains manifest for retry.
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        let denied = cleanup_verified_rollback_with(
            &installed,
            "0.15.0",
            true,
            async |_, _| Ok(runtime_sha.clone()),
            async || true,
        )
        .await;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(denied.desktop, DesktopRollbackOutcome::Retained);
        assert!(manifest_path.exists());
        assert_eq!(
            fs::read_to_string(rollback_dir.join("YCoding Desktop.app/fixture")).unwrap(),
            "original-bytes"
        );

        // 5) Once ready and verified, removes only manifest-owned rollback dir + manifest, preserving user backup.
        let cleaned = cleanup_verified_rollback_with(
            &installed,
            "0.15.0",
            true,
            async |_, _| Ok(runtime_sha.clone()),
            async || {
                cli_calls.set(cli_calls.get() + 1);
                true
            },
        )
        .await;
        assert_eq!(
            cleaned,
            RollbackCleanupReport {
                desktop: DesktopRollbackOutcome::Removed("original-bytes".len() as u64),
                cli_cleaned: true,
            }
        );
        assert_eq!(cli_calls.get(), 1);
        assert!(!rollback_dir.exists());
        assert!(!manifest_path.exists());
        assert_eq!(
            fs::read_to_string(user_backup.join("keep")).unwrap(),
            "user-backup"
        );

        // 6) Repeat cleanup is idempotent.
        let repeat = cleanup_verified_rollback_with(
            &installed,
            "0.15.0",
            true,
            async |_, _| Ok(runtime_sha.clone()),
            async || true,
        )
        .await;
        assert_eq!(
            repeat,
            RollbackCleanupReport {
                desktop: DesktopRollbackOutcome::None,
                cli_cleaned: true,
            }
        );
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn post_readiness_cleanup_retains_same_name_replaced_or_symlinked_rollback_directories() {
        use std::{fs, os::unix::fs::symlink};

        let root = std::env::temp_dir().join(format!(
            "ycoding-desktop-replace-guard-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());

        let installed = root.join("YCoding Desktop.app");
        let user_target = root.join("user-precious.txt");
        fs::create_dir(&installed).unwrap();
        fs::write(installed.join("fixture"), "original").unwrap();
        fs::write(&user_target, "do-not-delete").unwrap();

        let mut receipt = StagedArchive::fixture(&installed);
        let staged = receipt.directory().join("YCoding Desktop.app");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("fixture"), "next").unwrap();
        let rollback_dir = receipt.directory().to_path_buf();
        let manifest_path = root.join(ROLLBACK_MANIFEST_FILE);
        let runtime_sha = "cd".repeat(32);

        apply_staged(
            &installed,
            &mut receipt,
            "0.15.0",
            async |_, _| Ok(runtime_sha.clone()),
            atomic_exchange,
            async |_, _, _| true,
        )
        .await
        .unwrap();
        drop(receipt);

        // Symlink planted inside rollback dir must abort deletion.
        let planted_link = rollback_dir.join("YCoding Desktop.app/link");
        symlink(&user_target, &planted_link).unwrap();
        let with_symlink = cleanup_verified_rollback_with(
            &installed,
            "0.15.0",
            true,
            async |_, _| Ok(runtime_sha.clone()),
            async || true,
        )
        .await;
        assert_eq!(with_symlink.desktop, DesktopRollbackOutcome::Retained);
        assert!(rollback_dir.exists());
        assert_eq!(fs::read_to_string(&user_target).unwrap(), "do-not-delete");
        fs::remove_file(&planted_link).unwrap();

        // Replacing the rollback directory with a same-name user directory must be retained.
        fs::remove_dir_all(&rollback_dir).unwrap();
        fs::create_dir_all(rollback_dir.join("YCoding Desktop.app")).unwrap();
        fs::write(
            rollback_dir.join("YCoding Desktop.app/user.txt"),
            "same-name-replacement",
        )
        .unwrap();
        let replaced = cleanup_verified_rollback_with(
            &installed,
            "0.15.0",
            true,
            async |_, _| Ok(runtime_sha.clone()),
            async || true,
        )
        .await;
        assert_eq!(replaced.desktop, DesktopRollbackOutcome::Retained);
        assert_eq!(
            fs::read_to_string(rollback_dir.join("YCoding Desktop.app/user.txt")).unwrap(),
            "same-name-replacement"
        );
        assert!(manifest_path.exists());
    }

    #[cfg(not(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )))]
    #[compio::test]
    async fn unsupported_targets_exit_before_opening_paths_or_network() {
        assert!(!supported());
        assert!(matches!(
            install(
                Path::new("/nonexistent/fixture.app"),
                "1.2.2",
                &release(),
                false
            )
            .await,
            Err(Error::Unsupported)
        ));
    }
}
