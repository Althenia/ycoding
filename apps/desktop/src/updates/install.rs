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

pub(crate) async fn install(
    installed: &Path,
    current: &str,
    release: &DesktopUpdate,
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
        .await
    }
    #[cfg(not(all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    )))]
    {
        let _ = (installed, current, release);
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
    Ok(())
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
            if fail_restore {
                assert_eq!(content(&staged), "original");
            } else {
                assert!(!staged.parent().unwrap().exists());
            }
            fs::remove_dir_all(root).unwrap();
        }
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
            install(Path::new("/nonexistent/fixture.app"), "1.2.2", &release()).await,
            Err(Error::Unsupported)
        ));
    }
}
