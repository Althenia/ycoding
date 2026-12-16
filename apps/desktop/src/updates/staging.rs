use std::{
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use compio::{
    buf::{BufResult, IntoInner as _, IoBuf as _},
    io::{AsyncRead, AsyncReadExt as _, AsyncWriteAtExt as _},
    process::Command,
};
use ring::{
    digest::{Context, SHA256},
    rand::{SecureRandom, SystemRandom},
};

use super::ReleaseAssets;

const MAX_CHECKSUMS: u64 = 1024 * 1024;
const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;
const CHECKSUM_TIMEOUT: Duration = Duration::from_secs(60);
const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, thiserror::Error)]
pub(crate) enum StageError {
    #[error("The installed application must be a bundle directory.")]
    Bundle,
    #[error("The update could not be downloaded.")]
    Download,
    #[error("The update exceeds its download size limit.")]
    TooLarge,
    #[error("The checksum file must list the Desktop and CLI archives exactly once each.")]
    ChecksumEntry,
    #[error("Checksum verification failed for the Desktop archive.")]
    ChecksumMismatch,
    #[error("The update staging area could not be written.")]
    Staging,
}

#[derive(Debug)]
struct StageDirectory {
    path: PathBuf,
    keep: bool,
}

impl StageDirectory {
    fn adjacent_to(installed: &Path) -> Result<Self, StageError> {
        let parent = installed.parent().ok_or(StageError::Bundle)?;
        if !installed.is_absolute()
            || installed
                .extension()
                .is_none_or(|extension| extension != "app")
            || !std::fs::symlink_metadata(installed).is_ok_and(|meta| meta.file_type().is_dir())
        {
            return Err(StageError::Bundle);
        }
        let mut random = [0_u8; 16];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| StageError::Staging)?;
        let suffix = digest_hex(&random);
        let path = parent.join(format!(".ycoding-desktop-update-{suffix}"));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| StageError::Staging)?;
        Ok(Self { path, keep: false })
    }
}

impl Drop for StageDirectory {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[derive(Debug)]
pub(super) struct StagedArchive {
    directory: StageDirectory,
    path: PathBuf,
    pub(super) cli_sha256: String,
}

impl StagedArchive {
    pub(super) fn directory(&self) -> &Path {
        &self.directory.path
    }

    pub(super) fn path(&self) -> &Path {
        // The private stage is retained for the lifetime of this receipt.
        debug_assert_eq!(self.path.parent(), Some(self.directory()));
        &self.path
    }

    pub(super) fn retain_backup(&mut self) {
        self.directory.keep = true;
    }

    pub(super) fn cleanup_scratch(&self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(self.directory.path.join("checksums"));
    }

    #[cfg(test)]
    pub(super) fn fixture(installed: &Path) -> Self {
        let directory = StageDirectory::adjacent_to(installed).unwrap();
        Self {
            path: directory.path.join("archive.zip"),
            directory,
            cli_sha256: "ab".repeat(32),
        }
    }
}

fn digest_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut digest = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(digest, "{byte:02x}").expect("writing to a String");
    }
    digest
}

fn checksum_entry(manifest: &str, asset: &str) -> Option<String> {
    let mut matching = manifest.lines().filter_map(|line| {
        let (digest, rest) = line.trim().split_once(char::is_whitespace)?;
        let name = rest.trim_start();
        let name = name.strip_prefix('*').unwrap_or(name);
        (name == asset).then_some(digest)
    });
    let digest = matching.next()?;
    (matching.next().is_none()
        && digest.len() == 64
        && digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
    .then(|| digest.to_ascii_lowercase())
}

async fn receive(
    reader: impl AsyncRead,
    destination: &Path,
    maximum: u64,
) -> Result<String, StageError> {
    let mut reader = reader.take(maximum + 1);
    let mut file = compio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(destination)
        .await
        .map_err(|_| StageError::Staging)?;
    let mut digest = Context::new(&SHA256);
    let mut buffer = Vec::with_capacity(32 * 1024);
    let mut size = 0_u64;
    loop {
        buffer.clear();
        let BufResult(res, returned) = reader.read(buffer).await;
        buffer = returned;
        let count = res.map_err(|_| StageError::Download)?;
        if count == 0 {
            break;
        }
        let offset = size;
        size += count as u64;
        if size > maximum {
            return Err(StageError::TooLarge);
        }
        digest.update(&buffer[..count]);
        let BufResult(res, returned) = file
            .write_all_at(buffer.slice(..count), offset)
            .await
            .into_inner();
        buffer = returned;
        res.map_err(|_| StageError::Staging)?;
    }
    file.close().await.map_err(|_| StageError::Staging)?;
    Ok(digest_hex(digest.finish().as_ref()))
}

async fn download(
    url: &str,
    destination: &Path,
    maximum: u64,
    timeout: Duration,
) -> Result<String, StageError> {
    let mut child = download_command(url, maximum, timeout.as_secs())
        .spawn()
        .map_err(|_| StageError::Download)?;
    let mut guard = crate::runtime::KillOnDrop::new(child.id());
    let stdout = child.stdout.take().ok_or(StageError::Download)?;
    let stderr = child.stderr.take().ok_or(StageError::Download)?;
    crate::runtime::timeout(timeout, async move {
        let digest = receive(stdout, destination, maximum).await?;
        let BufResult(res, status) = stderr.take(4).read_to_end(Vec::new()).await;
        res.map_err(|_| StageError::Download)?;
        let exit = child.wait().await.map_err(|_| StageError::Download)?;
        guard.disarm();
        if !exit.success() || !matches!(status.as_slice(), [b'2', b'0'..=b'9', b'0'..=b'9']) {
            return Err(StageError::Download);
        }
        Ok(digest)
    })
    .await
    .map_err(|_| StageError::Download)?
}

fn download_command(url: &str, maximum: u64, seconds: u64) -> Command {
    let mut command = Command::new("/usr/bin/curl");
    command
        .args([
            "--disable",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--location",
            "--max-redirs",
            "5",
            "--silent",
            "--fail",
            "--header",
            "Accept: application/octet-stream",
            "--user-agent",
            "ycoding-desktop",
            "--write-out",
            "%{stderr}%{http_code}",
        ])
        .arg("--max-time")
        .arg(seconds.to_string())
        .arg("--max-filesize")
        .arg(maximum.to_string())
        .arg("--")
        .arg(url)
        .stdin(Stdio::null())
        .unwrap()
        .stdout(Stdio::piped())
        .unwrap()
        .stderr(Stdio::piped())
        .unwrap();
    command
}

async fn prepare(
    installed: &Path,
    release: &ReleaseAssets,
    fetch: impl for<'a> AsyncFn(&'a str, &'a Path, u64, Duration) -> Result<String, StageError>,
) -> Result<StagedArchive, StageError> {
    let directory = StageDirectory::adjacent_to(installed)?;
    let checksums = directory.path.join("checksums");
    fetch(
        &release.checksums_url,
        &checksums,
        MAX_CHECKSUMS,
        CHECKSUM_TIMEOUT,
    )
    .await?;
    let manifest = compio::fs::read(&checksums)
        .await
        .map_err(|_| StageError::Staging)?;
    let manifest = std::str::from_utf8(&manifest).map_err(|_| StageError::ChecksumEntry)?;
    let expected =
        checksum_entry(manifest, &release.archive_name).ok_or(StageError::ChecksumEntry)?;
    let cli_sha256 =
        checksum_entry(manifest, &release.cli_name).ok_or(StageError::ChecksumEntry)?;
    let path = directory.path.join(&release.archive_name);
    let actual = fetch(&release.archive_url, &path, MAX_ARCHIVE, ARCHIVE_TIMEOUT).await?;
    if actual != expected {
        return Err(StageError::ChecksumMismatch);
    }
    Ok(StagedArchive {
        directory,
        path,
        cli_sha256,
    })
}

pub(super) async fn stage(
    installed: &Path,
    release: &ReleaseAssets,
) -> Result<StagedArchive, StageError> {
    prepare(installed, release, download).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const ARCHIVE: &[u8] = b"synthetic archive only";

    fn fixture_directory() -> StageDirectory {
        let mut random = [0_u8; 16];
        SystemRandom::new().fill(&mut random).unwrap();
        let path =
            std::env::temp_dir().join(format!("ycoding-update-test-{}", digest_hex(&random)));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        StageDirectory { path, keep: false }
    }

    fn assets() -> ReleaseAssets {
        super::super::release_assets(
            &serde_json::from_value(serde_json::json!({
                "tag_name": "v1.2.3", "draft": false, "prerelease": false,
                "assets": [
                    {"name":"YCoding-Desktop-v1.2.3-darwin-arm64.zip","browser_download_url":"https://github.com/Althenia/ycoding/releases/download/v1.2.3/YCoding-Desktop-v1.2.3-darwin-arm64.zip"},
                    {"name":"ycoding-1.2.3-darwin-arm64.tar.gz","browser_download_url":"https://github.com/Althenia/ycoding/releases/download/v1.2.3/ycoding-1.2.3-darwin-arm64.tar.gz"},
                    {"name":"ycoding-1.2.3-checksums.txt","browser_download_url":"https://github.com/Althenia/ycoding/releases/download/v1.2.3/ycoding-1.2.3-checksums.txt"}
                ]
            })).unwrap(),
        ).unwrap()
    }

    #[compio::test]
    async fn staging_only_retains_a_verified_archive_and_cleans_up_failures() {
        let root = fixture_directory();
        let installed = root.path.join("Desktop.app");
        std::fs::create_dir(&installed).unwrap();
        let release = assets();
        let good_digest = digest_hex(ring::digest::digest(&SHA256, ARCHIVE).as_ref());
        let desktop = format!(
            "{}  *{}\r\n",
            good_digest.to_uppercase(),
            release.archive_name
        );
        let cli = format!("{}  ycoding-1.2.3-darwin-arm64.tar.gz\n", "AB".repeat(32));
        let correct = format!("{desktop}{cli}");
        let wrong = format!("{}  {}\n{cli}", "0".repeat(64), release.archive_name);
        let duplicate = format!("{correct}{desktop}");
        let duplicate_cli = format!("{correct}{cli}");
        let malformed = format!("{desktop}invalid  ycoding-1.2.3-darwin-arm64.tar.gz\n");
        for manifest in [
            &correct,
            &wrong,
            &duplicate,
            &desktop,
            &duplicate_cli,
            &malformed,
        ] {
            let receipt = prepare(&installed, &release, async |url, path, maximum, timeout| {
                if url == release.checksums_url {
                    assert_eq!((maximum, timeout), (MAX_CHECKSUMS, CHECKSUM_TIMEOUT));
                    receive(manifest.as_bytes(), path, maximum).await
                } else {
                    assert_eq!(url, release.archive_url);
                    assert_eq!((maximum, timeout), (MAX_ARCHIVE, ARCHIVE_TIMEOUT));
                    assert!(
                        manifest == &correct || manifest == &wrong,
                        "both archives need unique checksums before downloading"
                    );
                    receive(ARCHIVE, path, maximum).await
                }
            })
            .await;
            if manifest == &correct {
                let receipt = receipt.unwrap();
                assert_eq!(std::fs::read(receipt.path()).unwrap(), ARCHIVE);
                assert_eq!(receipt.cli_sha256, "ab".repeat(32));
                let permissions =
                    |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
                assert_eq!(permissions(receipt.path()), 0o600);
                assert_eq!(permissions(receipt.path().parent().unwrap()), 0o700);
            } else if manifest == &wrong {
                assert!(matches!(receipt, Err(StageError::ChecksumMismatch)));
            } else {
                assert!(matches!(receipt, Err(StageError::ChecksumEntry)));
            }
            assert_eq!(std::fs::read_dir(&root.path).unwrap().count(), 1);
        }
    }

    #[compio::test]
    async fn production_entry_rejects_invalid_bundle_before_download() {
        assert!(matches!(
            stage(Path::new("not-a-bundle"), &assets()).await,
            Err(StageError::Bundle)
        ));
    }

    #[compio::test]
    async fn archive_receive_is_bounded_and_will_not_reopen_existing_file() {
        let root = fixture_directory();
        let file = root.path.join("archive");
        assert!(matches!(
            receive(ARCHIVE, &file, 1).await,
            Err(StageError::TooLarge)
        ));
        assert!(matches!(
            receive(ARCHIVE, &file, 100).await,
            Err(StageError::Staging)
        ));
    }

    #[test]
    fn downloader_uses_only_https_with_bounded_redirects_and_asset_size() {
        let release = assets();
        let command =
            download_command(&release.archive_url, MAX_ARCHIVE, ARCHIVE_TIMEOUT.as_secs());
        assert_eq!(command.get_program(), "/usr/bin/curl");
        let arguments = command.get_args().collect::<Vec<_>>();
        assert_eq!(
            arguments.first().copied(),
            Some(std::ffi::OsStr::new("--disable"))
        );
        for expected in [
            ["--proto", "=https"],
            ["--proto-redir", "=https"],
            ["--max-redirs", "5"],
            ["--max-time", "600"],
            ["--max-filesize", "536870912"],
        ] {
            assert!(arguments.windows(2).any(|pair| pair == expected));
        }
        assert_eq!(arguments.last().unwrap(), &release.archive_url.as_str());
    }
}
