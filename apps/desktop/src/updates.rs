//! Discovery and installation of signed native Desktop releases.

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
pub(crate) use install::{install, supported};

use compio::{buf::BufResult, io::AsyncReadExt as _, process::Command};
use serde::Deserialize;
use std::{cmp::Ordering, process::Stdio, time::Duration};

use crate::ui::DesktopUpdate;

const ENDPOINT: &str = "https://api.github.com/repos/Althenia/ycoding/releases?per_page=20";
const RELEASE_PAGE: &str = "https://github.com/Althenia/ycoding/releases/tag";
const DOWNLOAD_BASE: &str = "https://github.com/Althenia/ycoding/releases/download";
const MAX_BYTES: usize = 1024 * 1024;
const MAX_RELEASES: usize = 20;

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

fn eligible(release: &Release) -> Option<(&str, bool)> {
    if release.draft || release.prerelease {
        return None;
    }
    eligible_tag(&release.tag_name)
}

fn eligible_tag(tag: &str) -> Option<(&str, bool)> {
    let (version, combined) = if let Some(version) = tag.strip_prefix("desktop-v") {
        (version, false)
    } else {
        (tag.strip_prefix('v')?, true)
    };
    if !crate::resources::valid_version(version) || version.contains(['-', '+']) {
        return None;
    }
    Some((version, combined))
}

#[derive(Debug, Eq, PartialEq)]
struct ReleaseAssets {
    archive_name: String,
    archive_url: String,
    checksums_url: String,
}

fn canonical_assets(tag: &str, version: &str, combined: bool) -> (ReleaseAssets, String) {
    let archive_name = format!("YCoding-Desktop-v{version}-darwin-arm64.zip");
    let prefix = if combined { "" } else { "desktop-" };
    let checksums_name = format!("ycoding-{prefix}{version}-checksums.txt");
    let assets = ReleaseAssets {
        archive_url: format!("{DOWNLOAD_BASE}/{tag}/{archive_name}"),
        checksums_url: format!("{DOWNLOAD_BASE}/{tag}/{checksums_name}"),
        archive_name,
    };
    (assets, checksums_name)
}

fn release_assets(release: &Release) -> Option<ReleaseAssets> {
    let (version, combined) = eligible(release)?;
    let (assets, checksums_name) = canonical_assets(&release.tag_name, version, combined);
    let present = |name: &str, url: &str| {
        release
            .assets
            .iter()
            .any(|asset| asset.name == name && asset.browser_download_url == url)
    };
    (present(&assets.archive_name, &assets.archive_url)
        && present(&checksums_name, &assets.checksums_url))
    .then_some(assets)
}

fn is_newer(version: &str, current: &str) -> bool {
    let compare_current = compare_cores(version, current);
    let prerelease_current = current
        .split('+')
        .next()
        .is_some_and(|value| value.contains('-'));
    compare_current.is_gt() || compare_current.is_eq() && prerelease_current
}

fn metadata(bytes: &[u8], current: &str) -> Result<DesktopUpdate, Error> {
    if !crate::resources::valid_version(current) {
        return Err(Error::InvalidCurrentVersion);
    }
    if bytes.len() > MAX_BYTES {
        return Err(Error::InvalidMetadata);
    }
    let entries: Vec<serde_json::Value> =
        serde_json::from_slice(bytes).map_err(|_| Error::InvalidMetadata)?;
    if entries.len() > MAX_RELEASES {
        return Err(Error::InvalidMetadata);
    }
    let releases = entries
        .into_iter()
        .filter_map(|entry| serde_json::from_value::<Release>(entry).ok())
        .collect::<Vec<_>>();
    let (release, version, _) = releases
        .iter()
        .filter_map(|entry| eligible(entry).map(|(version, combined)| (entry, version, combined)))
        .max_by(|(a, left, left_combined), (b, right, right_combined)| {
            compare_cores(left, right)
                .then_with(|| {
                    release_assets(a)
                        .is_some()
                        .cmp(&release_assets(b).is_some())
                })
                .then_with(|| left_combined.cmp(right_combined))
        })
        .ok_or(Error::NoRelease)?;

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
        desktop_artifacts_listed: release_assets(release).is_some(),
    })
}

async fn fetch_metadata() -> Result<Vec<u8>, Error> {
    let mut child = Command::new("/usr/bin/curl")
        .args([
            "--disable",
            "--proto",
            "=https",
            "--silent",
            "--fail",
            "--max-time",
            "10",
            "--max-filesize",
            "1048576",
            "--header",
            "Accept: application/vnd.github+json",
            "--user-agent",
            "ycoding-desktop",
            "--write-out",
            "\n%{http_code}",
            ENDPOINT,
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
    let timeout = crate::runtime::timeout(Duration::from_secs(12), async move {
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

pub(crate) async fn check(current: &str) -> Result<DesktopUpdate, Error> {
    metadata(&fetch_metadata().await?, current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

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
    fn selects_the_initial_native_desktop_release() {
        let entries = json!([entry(
            "desktop-v0.1.0",
            false,
            false,
            &[
                "YCoding-Desktop-v0.1.0-darwin-arm64.zip",
                "ycoding-desktop-0.1.0-checksums.txt"
            ]
        )]);
        let result = metadata(&serde_json::to_vec(&entries).unwrap(), "0.1.0").unwrap();
        assert_eq!(result.version, "0.1.0");
        assert!(result.desktop_artifacts_listed);
        assert!(!result.available);
    }

    #[test]
    fn ranks_stable_native_releases_by_version_and_prefers_combined_ties() {
        let entries = json!([
            null,
            entry("v0.12.9", false, false, &[]),
            entry("v4.0.0", false, true, &[]),
            entry("v3.0.0", true, false, &[]),
            entry("web-v8.0.0", false, false, &[]),
            entry("desktop-v1.10.0", false, false, &[]),
            entry("v1.9.9", false, false, &[]),
            entry(
                "v1.10.0",
                false,
                false,
                &[
                    "YCoding-Desktop-v1.10.0-darwin-arm64.zip",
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
    fn selects_the_installable_desktop_release_when_the_matching_cli_tag_has_no_zip() {
        let desktop = entry(
            "desktop-v1.10.0",
            false,
            false,
            &[
                "YCoding-Desktop-v1.10.0-darwin-arm64.zip",
                "ycoding-desktop-1.10.0-checksums.txt",
            ],
        );
        let cli = entry("v1.10.0", false, false, &["ycoding-1.10.0-checksums.txt"]);
        for entries in [[&desktop, &cli], [&cli, &desktop]] {
            let result = metadata(&serde_json::to_vec(&entries).unwrap(), "1.9.99").unwrap();
            assert!(result.available && result.desktop_artifacts_listed);
            assert_eq!(
                result.release_url,
                format!("{RELEASE_PAGE}/desktop-v1.10.0")
            );
        }
    }

    #[test]
    fn respects_desktop_only_names_checksums_and_current_prerelease() {
        let mut release = entry(
            "desktop-v1.10.0",
            false,
            false,
            &[
                "YCoding-Desktop-v1.10.0-darwin-arm64.zip",
                "ycoding-desktop-1.10.0-checksums.txt",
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
    fn rejects_bad_or_unbounded_metadata_and_untrusted_asset_origins() {
        assert_eq!(metadata(b"{}", "1.2.3"), Err(Error::InvalidMetadata));
        assert_eq!(metadata(b"[]", "1.2.3"), Err(Error::NoRelease));
        assert_eq!(metadata(b"[]", "1.2"), Err(Error::InvalidCurrentVersion));
        assert_eq!(
            metadata(&vec![0; MAX_BYTES + 1], "1.2.3"),
            Err(Error::InvalidMetadata)
        );
        let mut release = entry(
            "desktop-v1.10.0",
            false,
            false,
            &[
                "YCoding-Desktop-v1.10.0-darwin-arm64.zip",
                "ycoding-desktop-1.10.0-checksums.txt",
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
}
