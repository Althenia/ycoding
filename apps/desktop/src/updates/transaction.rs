use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    process::Output,
};

const BUNDLE_ID: &str = "app.ycoding.desktop";
const PIN: &str = "9dd524184b0db949ffac7f0ada0ae860ac7f5f85";

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
    #[error("The installed and staged applications must be separate bundle directories.")]
    UnsafePaths,
    #[error("The update verification command failed.")]
    VerificationCommand,
    #[error("The update bundle identifier is invalid.")]
    Identifier,
    #[error("The update is not signed by the pinned YCoding Desktop certificate.")]
    SigningRequirement,
    #[error("The previous application could not be moved into the staging directory.")]
    Backup(#[source] io::Error),
    #[error("Replacing the application failed. The previous application was restored.")]
    Replace(#[source] io::Error),
    #[error("Restoring the previous application failed. It remains at {backup}.")]
    Rollback {
        backup: PathBuf,
        #[source]
        source: io::Error,
    },
}

fn is_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir())
}

fn is_pinned_requirement(line: &str) -> bool {
    let Some(requirement) = line
        .trim()
        .strip_prefix("designated => identifier \"app.ycoding.desktop\" and certificate ")
    else {
        return false;
    };
    requirement
        .strip_prefix("leaf = H\"")
        .or_else(|| requirement.strip_prefix("root = H\""))
        .and_then(|value| value.strip_suffix('"'))
        .is_some_and(|value| value.eq_ignore_ascii_case(PIN))
}

fn verify_bundle(
    bundle: &Path,
    run: &mut impl FnMut(&str, &[OsString]) -> io::Result<Output>,
) -> Result<(), Error> {
    let mut checked = |command, values: &[&OsStr]| {
        let args: Vec<_> = values.iter().map(|value| value.to_os_string()).collect();
        run(command, &args)
            .ok()
            .filter(|output| output.status.success())
            .ok_or(Error::VerificationCommand)
    };
    let plist = bundle.join("Contents/Info.plist");
    let identifier = checked(
        "/usr/bin/plutil",
        &[
            OsStr::new("-extract"),
            OsStr::new("CFBundleIdentifier"),
            OsStr::new("raw"),
            OsStr::new("-o"),
            OsStr::new("-"),
            plist.as_os_str(),
        ],
    )?;
    if String::from_utf8_lossy(&identifier.stdout).trim() != BUNDLE_ID {
        return Err(Error::Identifier);
    }
    checked(
        "/usr/bin/codesign",
        &[
            OsStr::new("--verify"),
            OsStr::new("--deep"),
            OsStr::new("--strict"),
            bundle.as_os_str(),
        ],
    )?;
    let signature = checked(
        "/usr/bin/codesign",
        &[OsStr::new("-d"), OsStr::new("-r-"), bundle.as_os_str()],
    )?;
    if [&signature.stdout, &signature.stderr]
        .into_iter()
        .any(|output| {
            String::from_utf8_lossy(output)
                .lines()
                .any(is_pinned_requirement)
        })
    {
        Ok(())
    } else {
        Err(Error::SigningRequirement)
    }
}

/// Verify a prepared bundle immediately before moving either application.
/// The caller owns the private sibling staging directory and keeps it on rollback failure.
pub(super) fn replace_staged_bundle(
    installed: &Path,
    staging: &Path,
    staged: &Path,
    mut run: impl FnMut(&str, &[OsString]) -> io::Result<Output>,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<PathBuf, Error> {
    let backup = staging.join("previous.app");
    if !installed.is_absolute()
        || staging.parent() != installed.parent()
        || staging == installed
        || staged.parent() != Some(staging)
        || staged.extension() != Some(OsStr::new("app"))
        || !matches!(fs::symlink_metadata(&backup), Err(error) if error.kind() == io::ErrorKind::NotFound)
        || !is_directory(installed)
        || !is_directory(staging)
        || !is_directory(staged)
    {
        return Err(Error::UnsafePaths);
    }
    verify_bundle(staged, &mut run)?;
    rename(installed, &backup).map_err(Error::Backup)?;
    if let Err(error) = rename(staged, installed) {
        rename(&backup, installed).map_err(|source| Error::Rollback { backup, source })?;
        return Err(Error::Replace(error));
    }
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{fs::DirBuilderExt, process::ExitStatusExt};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture {
        root: PathBuf,
        installed: PathBuf,
        staging: PathBuf,
        staged: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "ycoding-update-fixture-{}-{nonce}",
                std::process::id()
            ));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            let installed = root.join("installed.app");
            let staging = root.join("stage");
            let staged = staging.join("next.app");
            for (path, content) in [(&installed, "old"), (&staged, "new")] {
                fs::create_dir_all(path).unwrap();
                fs::write(path.join("fixture"), content).unwrap();
            }
            Self {
                root,
                installed,
                staging,
                staged,
            }
        }

        fn content(path: &Path) -> String {
            fs::read_to_string(path.join("fixture")).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn verification(
        identifier: &'static str,
        validity_exit: i32,
        requirement: String,
    ) -> impl FnMut(&str, &[OsString]) -> io::Result<Output> {
        let mut call = 0;
        move |command, arguments| {
            assert!(
                arguments
                    .last()
                    .is_some_and(|path| Path::new(path).is_absolute())
            );
            let args = &arguments[..arguments.len() - 1];
            let (stdout, stderr, status) = match call {
                0 => {
                    assert_eq!(command, "/usr/bin/plutil");
                    assert_eq!(args, ["-extract", "CFBundleIdentifier", "raw", "-o", "-"]);
                    (identifier, "", 0)
                }
                1 => {
                    assert_eq!(command, "/usr/bin/codesign");
                    assert_eq!(args, ["--verify", "--deep", "--strict"]);
                    ("", "", validity_exit)
                }
                2 => {
                    assert_eq!(command, "/usr/bin/codesign");
                    assert_eq!(args, ["-d", "-r-"]);
                    ("", requirement.as_str(), 0)
                }
                _ => panic!("Unexpected verification command"),
            };
            call += 1;
            Ok(Output {
                status: std::process::ExitStatus::from_raw(status << 8),
                stdout: stdout.as_bytes().to_vec(),
                stderr: stderr.as_bytes().to_vec(),
            })
        }
    }

    fn requirement() -> String {
        format!("designated => identifier \"{BUNDLE_ID}\" and certificate leaf = H\"{PIN}\"")
    }

    #[test]
    fn installed_update_is_unchanged_before_all_signature_checks_pass() {
        let valid = requirement();
        let invalid_requirements = [
            valid.replace(PIN, &"0".repeat(40)),
            valid.replace(BUNDLE_ID, "app.ycoding.other"),
            format!("{valid} or true"),
            String::new(),
        ];
        let fixture = Fixture::new();
        for run in [
            verification("app.ycoding.other", 0, valid.clone()),
            verification(BUNDLE_ID, 1, valid),
        ]
        .into_iter()
        .chain(
            invalid_requirements
                .into_iter()
                .map(|value| verification(BUNDLE_ID, 0, value)),
        ) {
            let error = replace_staged_bundle(
                &fixture.installed,
                &fixture.staging,
                &fixture.staged,
                run,
                |_, _| panic!("verification failure must not move a bundle"),
            )
            .unwrap_err();
            assert!(matches!(
                error,
                Error::Identifier | Error::VerificationCommand | Error::SigningRequirement
            ));
            assert_eq!(Fixture::content(&fixture.installed), "old");
        }
    }

    #[test]
    fn staged_bundle_rejects_symlinks_and_preserves_a_preexisting_backup() {
        let fixture = Fixture::new();
        let symlink = fixture.staging.join("symlink.app");
        std::os::unix::fs::symlink(&fixture.staged, &symlink).unwrap();
        for staged in [&symlink, &fixture.staged] {
            if staged == &fixture.staged {
                fs::create_dir(fixture.staging.join("previous.app")).unwrap();
            }
            assert!(matches!(
                replace_staged_bundle(
                    &fixture.installed,
                    &fixture.staging,
                    staged,
                    |_, _| panic!("unsafe paths must be rejected before verification"),
                    |_, _| panic!("unsafe paths must not move a bundle"),
                ),
                Err(Error::UnsafePaths)
            ));
            assert_eq!(Fixture::content(&fixture.installed), "old");
        }
    }

    #[test]
    fn default_signing_requirement_accepts_only_leaf_or_root_with_exact_pin() {
        assert!(is_pinned_requirement(&requirement()));
        assert!(is_pinned_requirement(
            &requirement()
                .replace("leaf", "root")
                .replace(PIN, &PIN.to_uppercase())
        ));
        assert!(!is_pinned_requirement(
            &requirement().replace("leaf", "intermediate")
        ));
        assert!(!is_pinned_requirement(&format!("prefix {}", requirement())));
    }

    #[test]
    fn update_replacement_keeps_backup_and_restores_on_failure() {
        for rollback_fails in [None, Some(false), Some(true)] {
            let fixture = Fixture::new();
            let mut step = 0;
            let result = replace_staged_bundle(
                &fixture.installed,
                &fixture.staging,
                &fixture.staged,
                verification(BUNDLE_ID, 0, requirement()),
                |from, to| {
                    step += 1;
                    if step == 2 && rollback_fails.is_some()
                        || step == 3 && rollback_fails == Some(true)
                    {
                        return Err(io::Error::other("synthetic rename failure"));
                    }
                    fs::rename(from, to)
                },
            );
            match rollback_fails {
                None => {
                    assert_eq!(Fixture::content(&fixture.installed), "new");
                    assert_eq!(Fixture::content(&result.unwrap()), "old");
                }
                Some(false) => {
                    assert!(matches!(result, Err(Error::Replace(_))));
                    assert_eq!(Fixture::content(&fixture.installed), "old");
                    assert!(!fixture.staging.join("previous.app").exists());
                }
                Some(true) => {
                    let Err(Error::Rollback { backup, .. }) = result else {
                        panic!("expected retained backup")
                    };
                    assert!(!fixture.installed.exists());
                    assert_eq!(Fixture::content(&backup), "old");
                }
            }
        }
    }
}
