//! Discovery and installation of signed native Desktop releases.

#[cfg(any(
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    ),
    all(test, unix)
))]
mod cli;
mod install;
#[cfg(any(
    all(
        target_os = "macos",
        target_arch = "aarch64",
        not(feature = "local-bundle")
    ),
    all(test, unix)
))]
mod staging;
#[cfg(all(test, unix))]
mod transaction;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use install::Error as InstallError;
#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    not(feature = "local-bundle")
))]
pub(crate) use install::{cleanup_verified_rollback, finish_abandoned_install};
pub(crate) use install::{install, supported};

use compio::{buf::BufResult, io::AsyncReadExt as _, process::Command};
use serde::Deserialize;
use std::{cmp::Ordering, process::Stdio, time::Duration};

use crate::ui::DesktopUpdate;
use ycoding_schema::update_record::{Outcome, Record};

const ENDPOINT: &str = "https://api.github.com/repos/Althenia/ycoding/releases?per_page=20";
const RELEASE_PAGE: &str = "https://github.com/Althenia/ycoding/releases/tag";
const DOWNLOAD_BASE: &str = "https://github.com/Althenia/ycoding/releases/download";
const MAX_BYTES: usize = 1024 * 1024;
const MAX_RELEASES: usize = 20;
const MAX_PAGES: usize = 8;

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub(crate) enum Error {
    #[error("The Desktop release list could not be read. Try checking again.")]
    Unavailable,
    #[error("The Desktop release list was invalid.")]
    InvalidMetadata,
    #[error("No stable native Desktop release was reported.")]
    NoRelease,
    #[error("This build has no valid Desktop version.")]
    InvalidCurrentVersion,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

fn version_core(version: &str) -> [&str; 3] {
    let mut parts = version
        .split_once(['-', '+'])
        .map_or(version, |(core, _)| core)
        .split('.');
    [
        parts.next().unwrap_or("0"),
        parts.next().unwrap_or("0"),
        parts.next().unwrap_or("0"),
    ]
}

fn numeric(left: &str, right: &str) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

fn compare_cores(left: &str, right: &str) -> Ordering {
    version_core(left)
        .into_iter()
        .zip(version_core(right))
        .map(|(left, right)| numeric(left, right))
        .find(|order| *order != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

fn eligible(release: &Release) -> Option<&str> {
    if release.draft || release.prerelease {
        return None;
    }
    eligible_tag(&release.tag_name)
}

fn eligible_tag(tag: &str) -> Option<&str> {
    let version = tag.strip_prefix('v')?;
    if !crate::resources::valid_version(version)
        || version.contains(['-', '+'])
        || (compare_cores(version, "0.7.0").is_ge() && compare_cores(version, "0.13.0").is_lt())
    {
        return None;
    }
    Some(version)
}

#[derive(Debug, Eq, PartialEq)]
struct ReleaseAssets {
    archive_name: String,
    archive_url: String,
    cli_name: String,
    checksums_url: String,
}

fn canonical_assets(version: &str) -> (ReleaseAssets, String) {
    let archive_name = format!("YCoding-Desktop-v{version}-darwin-arm64.zip");
    let checksums_name = format!("ycoding-{version}-checksums.txt");
    let assets = ReleaseAssets {
        archive_url: format!("{DOWNLOAD_BASE}/v{version}/{archive_name}"),
        checksums_url: format!("{DOWNLOAD_BASE}/v{version}/{checksums_name}"),
        cli_name: format!("ycoding-{version}-darwin-arm64.tar.gz"),
        archive_name,
    };
    (assets, checksums_name)
}

fn release_assets(release: &Release) -> Option<ReleaseAssets> {
    let version = eligible(release)?;
    let (assets, checksums_name) = canonical_assets(version);
    let present = |name: &str, url: &str| {
        release
            .assets
            .iter()
            .any(|asset| asset.name == name && asset.browser_download_url == url)
    };
    (present(&assets.archive_name, &assets.archive_url)
        && present(
            &assets.cli_name,
            &format!("{DOWNLOAD_BASE}/v{version}/{}", assets.cli_name),
        )
        && present(&checksums_name, &assets.checksums_url))
    .then_some(assets)
}

fn is_prerelease(version: &str) -> bool {
    version
        .split('+')
        .next()
        .is_some_and(|value| value.contains('-'))
}

fn is_newer(version: &str, current: &str) -> bool {
    match compare_cores(version, current) {
        Ordering::Greater => true,
        Ordering::Equal => !is_prerelease(version) && is_prerelease(current),
        Ordering::Less => false,
    }
}

#[derive(Default)]
struct Discovery {
    best: Option<Release>,
}

impl Discovery {
    fn read_page(&mut self, bytes: &[u8], page_size: usize) -> Result<bool, Error> {
        if bytes.len() > MAX_BYTES {
            return Err(Error::InvalidMetadata);
        }
        let entries: Vec<Option<Release>> =
            serde_json::from_slice(bytes).map_err(|_| Error::InvalidMetadata)?;
        if entries.len() > page_size {
            return Err(Error::InvalidMetadata);
        }
        let complete = entries.len() < page_size;
        for release in entries.into_iter().flatten() {
            let Some(version) = eligible(&release) else {
                continue;
            };
            if let Some(best) = self.best.as_ref().and_then(eligible) {
                match compare_cores(version, best) {
                    Ordering::Less => continue,
                    Ordering::Equal => return Err(Error::InvalidMetadata),
                    Ordering::Greater => {}
                }
            }
            self.best = Some(release);
        }
        Ok(complete)
    }
}

fn selected(best: Option<Release>, current: &str) -> Result<DesktopUpdate, Error> {
    if !crate::resources::valid_version(current) {
        return Err(Error::InvalidCurrentVersion);
    }
    let release = best.ok_or(Error::NoRelease)?;
    let version = eligible(&release).ok_or(Error::InvalidMetadata)?;

    let notes = release.body.as_deref().unwrap_or_default().trim();
    let mut preview = notes.chars().take(600).collect::<String>();
    if preview.len() < notes.len() {
        preview.push('…');
    }
    Ok(DesktopUpdate {
        version: version.into(),
        available: is_newer(version, current),
        release_url: format!("{RELEASE_PAGE}/{}", release.tag_name),
        notes: preview,
        desktop_artifacts_listed: release_assets(&release).is_some(),
    })
}

async fn fetch_metadata(page: usize) -> Result<Vec<u8>, Error> {
    let mut child = Command::new("/usr/bin/curl")
        .args([
            "--disable",
            "--proto",
            "=https",
            "--silent",
            "--fail",
            "--max-time",
            "6",
            "--max-filesize",
            "1048576",
            "--header",
            "Accept: application/vnd.github+json",
            "--user-agent",
            "ycoding-desktop",
            "--write-out",
            "\n%{http_code}",
            &format!("{ENDPOINT}&page={page}"),
        ])
        .stdin(Stdio::null())
        .unwrap()
        .stdout(Stdio::piped())
        .unwrap()
        .stderr(Stdio::null())
        .unwrap()
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    let mut guard = crate::runtime::KillOnDrop::new(child.id());
    let stdout = child.stdout.take().ok_or(Error::Unavailable)?;
    let timeout = crate::runtime::timeout(Duration::from_secs(8), async move {
        // Keep a local bound even with curl versions that only check Content-Length.
        let BufResult(res, mut bytes) = stdout
            .take((MAX_BYTES + 5) as u64)
            .read_to_end(Vec::new())
            .await;
        res.map_err(|_| Error::Unavailable)?;
        if bytes.len() > MAX_BYTES + 4 {
            return Err(Error::InvalidMetadata);
        }
        let status = child.wait().await.map_err(|_| Error::Unavailable)?;
        guard.disarm();
        if !status.success() || !bytes.ends_with(b"\n200") {
            return Err(Error::Unavailable);
        }
        bytes.truncate(bytes.len() - 4);
        Ok(bytes)
    });
    timeout.await.map_err(|_| Error::Unavailable)?
}

fn newer_bundle(plist: &str, current: &str) -> Option<String> {
    let (_, rest) = plist.split_once("<key>YCodingReleaseVersion</key>")?;
    let version = rest
        .trim_start()
        .strip_prefix("<string>")?
        .split_once("</string>")?
        .0;
    (crate::resources::valid_version(version) && is_newer(version, current))
        .then(|| version.to_owned())
}

/// The release version of the bundle at `app` when it is newer than the running build, as after
/// `ycoding update` replaced the installed Desktop while this copy kept running.
pub(crate) async fn replaced_bundle(app: &std::path::Path) -> Option<String> {
    let plist = compio::fs::read(app.join("Contents/Info.plist"))
        .await
        .ok()?;
    newer_bundle(
        std::str::from_utf8(&plist).ok()?,
        crate::application::APP_VERSION,
    )
}

async fn discover(current: &str) -> Result<DesktopUpdate, Error> {
    let mut discovery = Discovery::default();
    for page in 1..=MAX_PAGES {
        if discovery.read_page(&fetch_metadata(page).await?, MAX_RELEASES)? {
            return selected(discovery.best, current);
        }
    }
    Err(Error::Unavailable)
}

pub(crate) async fn check(current: &str) -> Result<DesktopUpdate, Error> {
    let update = discover(current).await?;
    let available = update.available.then(|| update.version.clone());
    record(record_directory(), move |directory| {
        Record::checked(directory, available.as_deref())
    })
    .await;
    Ok(update)
}

pub(crate) fn record_directory() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .map(|home| ycoding_schema::update_record::directory(std::path::Path::new(&home)))
}

async fn record(
    directory: Option<std::path::PathBuf>,
    change: impl FnOnce(&std::path::Path) + Send + 'static,
) {
    let Some(directory) = directory else {
        return;
    };
    let _ = compio::runtime::spawn_blocking(move || change(&directory)).await;
}

pub(crate) async fn recorded_install(
    directory: Option<std::path::PathBuf>,
    version: &str,
    install: impl std::future::Future<Output = Result<(), install::Error>>,
) -> Result<(), install::Error> {
    record(directory.clone(), |directory| {
        Record::advanced(directory, "Installing", None)
    })
    .await;
    let result = install.await;
    let outcome = match &result {
        Ok(()) => Outcome::Installed,
        Err(error) if error.restored_previous() => Outcome::RolledBack,
        Err(_) => Outcome::Failed,
    };
    let version = version.to_owned();
    record(directory, move |directory| {
        Record::finished(directory, outcome, &version)
    })
    .await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn metadata(bytes: &[u8], current: &str) -> Result<DesktopUpdate, Error> {
        let mut discovery = Discovery::default();
        if !discovery.read_page(bytes, MAX_RELEASES)? {
            return Err(Error::Unavailable);
        }
        selected(discovery.best, current)
    }

    #[test]
    fn preserved_release_pages_require_complete_discovery() {
        let rows: Vec<Value> = serde_json::from_str(include_str!(
            "../../../script/ycoding-releases-through-alpha6.json"
        ))
        .unwrap();
        assert_eq!(rows.len(), 35);
        for page_size in [MAX_RELEASES, 12] {
            let pages = rows
                .chunks(page_size)
                .map(|rows| serde_json::to_vec(rows).unwrap())
                .collect::<Vec<_>>();
            let select = |input: &[Vec<u8>]| {
                let mut discovery = Discovery::default();
                for page in input {
                    if discovery.read_page(page, page_size)? {
                        return selected(discovery.best, "0.4.1");
                    }
                }
                Err(Error::Unavailable)
            };
            assert_eq!(select(&pages).unwrap().version, "0.4.2");
            assert_eq!(select(&pages[..1]), Err(Error::Unavailable));
            if pages.len() > 2 {
                assert_eq!(metadata(&pages[0], "0.4.1"), Err(Error::NoRelease));
                assert_eq!(select(&pages[..2]), Err(Error::Unavailable));
            }
            let mut truncated = pages;
            truncated.last_mut().unwrap().pop();
            assert_eq!(select(&truncated), Err(Error::InvalidMetadata));
        }
    }

    fn entry(tag: &str, draft: bool, prerelease: bool, assets: &[&str]) -> Value {
        json!({
            "tag_name":tag, "draft":draft, "prerelease":prerelease,
            "html_url":"https://example.invalid/untrusted",
            "body":"Published release notes",
            "assets":assets.iter().map(|name| json!({
                "name":name, "browser_download_url":format!("{DOWNLOAD_BASE}/{tag}/{name}")
            })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn reads_the_release_version_a_replaced_bundle_carries() {
        let plist = "<?xml version=\"1.0\"?>\n<plist version=\"1.0\"><dict>\n<key>CFBundleVersion</key><string>0.3.3</string>\n<key>YCodingReleaseVersion</key>\n  <string>0.3.3</string>\n</dict></plist>\n";
        assert_eq!(newer_bundle(plist, "0.3.2").as_deref(), Some("0.3.3"));
        assert_eq!(newer_bundle(plist, "0.3.3"), None);
        assert_eq!(newer_bundle(plist, "0.3.4"), None);
        assert_eq!(newer_bundle(plist, "0.3.3-rc.1").as_deref(), Some("0.3.3"));
        for broken in [
            "<key>YCodingReleaseVersion</key><string>bad</string>",
            "<key>CFBundleVersion</key><string>9.9.9</string>",
            "<key>YCodingReleaseVersion</key>",
            "",
        ] {
            assert_eq!(newer_bundle(broken, "0.3.2"), None, "{broken}");
        }
    }

    #[test]
    fn ignores_desktop_only_tags() {
        let entries = json!([entry("desktop-v0.1.2", false, false, &[])]);
        assert_eq!(
            metadata(&serde_json::to_vec(&entries).unwrap(), "0.1.1"),
            Err(Error::NoRelease)
        );
    }

    #[test]
    fn ranks_only_stable_unified_releases_by_version() {
        let entries = json!([
            null,
            entry("v0.12.9", false, false, &[]),
            entry("v4.0.0", false, true, &[]),
            entry("v3.0.0", true, false, &[]),
            entry("web-v8.0.0", false, false, &[]),
            entry("desktop-v2.0.0", false, false, &[]),
            entry("v1.9.9", false, false, &[]),
            entry(
                "v1.10.0",
                false,
                false,
                &[
                    "YCoding-Desktop-v1.10.0-darwin-arm64.zip",
                    "ycoding-1.10.0-darwin-arm64.tar.gz",
                    "ycoding-1.10.0-checksums.txt"
                ]
            ),
        ]);
        let result = metadata(&serde_json::to_vec(&entries).unwrap(), "1.9.99").unwrap();
        assert_eq!(result.version, "1.10.0");
        assert!(result.available);
        assert!(result.desktop_artifacts_listed);
        assert_eq!(result.release_url, format!("{RELEASE_PAGE}/v1.10.0"));
        assert_eq!(result.notes, "Published release notes");
    }

    #[test]
    fn requires_all_three_canonical_assets_on_the_checked_tag() {
        let names = [
            "YCoding-Desktop-v0.1.2-darwin-arm64.zip",
            "ycoding-0.1.2-darwin-arm64.tar.gz",
            "ycoding-0.1.2-checksums.txt",
        ];
        for (index, name) in names.iter().enumerate() {
            let mut missing = entry("v0.1.2", false, false, &names);
            missing["assets"].as_array_mut().unwrap().remove(index);
            let mut wrong_tag = entry("v0.1.2", false, false, &names);
            wrong_tag["assets"][index]["browser_download_url"] =
                json!(format!("{DOWNLOAD_BASE}/v0.1.1/{name}"));
            for release in [missing, wrong_tag] {
                let result = metadata(&serde_json::to_vec(&[release]).unwrap(), "0.1.1").unwrap();
                assert!(result.available);
                assert!(!result.desktop_artifacts_listed, "{name}");
            }
        }
    }

    #[test]
    fn respects_current_prerelease_and_bounds_notes() {
        let mut release = entry(
            "v1.10.0",
            false,
            false,
            &[
                "YCoding-Desktop-v1.10.0-darwin-arm64.zip",
                "ycoding-1.10.0-darwin-arm64.tar.gz",
                "ycoding-1.10.0-checksums.txt",
            ],
        );
        release["body"] = json!("🌱".repeat(601));
        let bytes = serde_json::to_vec(&json!([release])).unwrap();
        let preview = metadata(&bytes, "1.10.0-rc.1+build").unwrap();
        assert!(preview.available);
        assert!(preview.desktop_artifacts_listed);
        assert_eq!(preview.notes.chars().count(), 601);
        assert!(!metadata(&bytes, "1.10.0+build").unwrap().available);
        assert!(!metadata(&bytes, "1.10.1").unwrap().available);
    }

    #[test]
    fn same_core_only_treats_stable_over_prerelease_as_newer() {
        assert!(is_newer("0.4.1", "0.4.1-local.1"));
        assert!(is_newer("0.4.2", "0.4.1"));
        assert!(is_newer("0.4.2-rc.1", "0.4.1"));
        assert!(!is_newer("0.4.1-local.1", "0.4.1-local.1"));
        assert!(!is_newer("0.4.1-local.1", "0.4.1-local.2"));
        assert!(!is_newer("0.4.1+build2", "0.4.1+build1"));
        assert!(!is_newer("0.4.1-local.1+build2", "0.4.1-local.1+build1"));
        assert!(!is_newer("0.4.1-local.1", "0.4.1"));
        assert!(!is_newer("0.4.1", "0.4.1"));
        let plist = |v: &str| format!("<key>YCodingReleaseVersion</key><string>{v}</string>");
        assert_eq!(newer_bundle(&plist("0.4.1-local.1"), "0.4.1-local.1"), None);
        assert_eq!(newer_bundle(&plist("0.4.1-local.1"), "0.4.1-local.2"), None);
        assert_eq!(
            newer_bundle(&plist("0.4.1-local.1+b2"), "0.4.1-local.1+b1"),
            None
        );
        assert_eq!(newer_bundle(&plist("0.4.1-local.1"), "0.4.1"), None);
        assert_eq!(
            newer_bundle(&plist("0.4.1"), "0.4.1-local.1").as_deref(),
            Some("0.4.1")
        );
        assert_eq!(
            newer_bundle(&plist("0.4.2"), "0.4.1-local.1").as_deref(),
            Some("0.4.2")
        );
    }

    #[test]
    fn rejects_bad_or_unbounded_metadata_and_untrusted_asset_origins() {
        assert_eq!(metadata(b"{}", "1.2.3"), Err(Error::InvalidMetadata));
        assert_eq!(metadata(b"[]", "1.2.3"), Err(Error::NoRelease));
        assert_eq!(metadata(b"[]", "1.2"), Err(Error::InvalidCurrentVersion));
        assert_eq!(
            metadata(&vec![0; MAX_BYTES + 1], "1.2.3"),
            Err(Error::InvalidMetadata)
        );
        let mut release = entry(
            "v1.10.0",
            false,
            false,
            &[
                "YCoding-Desktop-v1.10.0-darwin-arm64.zip",
                "ycoding-1.10.0-darwin-arm64.tar.gz",
                "ycoding-1.10.0-checksums.txt",
            ],
        );
        release["assets"][0]["browser_download_url"] = json!("https://example.invalid/archive.zip");
        let bytes = serde_json::to_vec(&json!([release])).unwrap();
        assert!(!metadata(&bytes, "0.14.0").unwrap().desktop_artifacts_listed);
    }

    #[compio::test]
    #[ignore = "makes a read-only request to the production release metadata endpoint"]
    async fn reads_release_metadata_from_the_live_public_endpoint() {
        let result = check(crate::application::APP_VERSION).await.unwrap();
        assert!(crate::resources::valid_version(&result.version));
        assert!(result.release_url.starts_with(RELEASE_PAGE));
    }

    #[test]
    fn a_desktop_install_records_success_failure_and_rollback() {
        let directory =
            std::env::temp_dir().join(format!("ycoding-desktop-record-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let runtime = compio::runtime::Runtime::new().unwrap();
        let run = |result: Result<(), install::Error>| {
            let succeeded = result.is_ok();
            let answer = runtime.block_on(recorded_install(
                Some(directory.clone()),
                "0.4.3",
                async move { result },
            ));
            assert_eq!(answer.is_ok(), succeeded);
            Record::read(&directory).unwrap()
        };
        assert_eq!(run(Ok(())).result, Some(Outcome::Installed));
        let failed = run(Err(install::Error::Archive));
        assert_eq!(failed.result, Some(Outcome::Failed));
        assert_eq!(failed.rolled_back(), None);
        assert_eq!(run(Err(install::Error::Cli)).rolled_back(), Some("0.4.3"));
        std::fs::remove_dir_all(directory).unwrap();
    }
}
