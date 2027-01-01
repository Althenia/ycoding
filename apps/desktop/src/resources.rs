use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
#[cfg(any(target_os = "macos", all(test, unix)))]
use std::time::Duration;

use ring::digest::{Context, SHA256};
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};

#[cfg(all(feature = "local-bundle", not(debug_assertions)))]
compile_error!("local-bundle is only available in debug builds");

const EXECUTABLE: &str = "backend/ycoding-runtime";
const MANIFEST: &str = "backend-manifest.json";
const MANIFEST_BYTES: u64 = 1024 * 1024;
#[cfg(target_os = "macos")]
const ENV_START_MARKER: &[u8] = b"\0__YCODING_ENV_START__\0";
#[cfg(target_os = "macos")]
const ENV_END_MARKER: &[u8] = b"\0__YCODING_ENV_END__\0";
#[cfg(target_os = "macos")]
const SHELL_ENV_SCRIPT: &str = r"/usr/bin/printf '\0__YCODING_ENV_START__\0'; /usr/bin/env -0; /usr/bin/printf '\0__YCODING_ENV_END__\0'";
#[cfg(target_os = "macos")]
const INTERACTIVE_ENV_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(target_os = "macos")]
const LOGIN_ENV_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "macos")]
const SHELL_ENV_LIMIT: usize = 1024 * 1024;

pub const DEFAULT_CHANNEL: &str = match option_env!("YCODING_CHANNEL") {
    Some(channel) if !channel.is_empty() => channel,
    _ => {
        #[cfg(feature = "local-bundle")]
        {
            "local"
        }
        #[cfg(not(feature = "local-bundle"))]
        {
            "latest"
        }
    }
};

#[derive(Clone)]
pub struct Bundle {
    app: PathBuf,
    version: String,
    channel: String,
}

pub struct VerifiedRuntime {
    executable: PathBuf,
    sha256: String,
    version: String,
    channel: String,
    environment: BTreeMap<String, String>,
}

impl VerifiedRuntime {
    #[cfg(test)]
    pub(crate) fn fixture(version: &str, channel: &str) -> Self {
        Self::fixture_at(PathBuf::from("/unused/ycoding-runtime"), version, channel)
    }

    #[cfg(test)]
    pub(crate) fn fixture_at(executable: PathBuf, version: &str, channel: &str) -> Self {
        Self {
            executable,
            sha256: String::new(),
            version: version.into(),
            channel: channel.into(),
            environment: BTreeMap::new(),
        }
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    #[cfg(target_os = "macos")]
    pub(crate) async fn with_login_environment(mut self) -> Self {
        let Ok(shell) = crate::runtime::spawn_blocking(login_shell).await else {
            return self;
        };
        let home = std::env::home_dir();
        let inherited_path = std::env::var("PATH").ok();
        self.environment =
            resolve_login_environment(&shell, home.as_deref(), inherited_path.as_deref()).await;
        self
    }

    pub(crate) fn command(&self) -> compio::process::Command {
        let mut command = compio::process::Command::new(self.executable());
        command
            .envs(&self.environment)
            .env("YCODING_CHANNEL", self.channel())
            .env_remove("YCODING_PASSWORD")
            .env_remove("YCODING_SERVER_PASSWORD")
            .env_remove("YCODING_SERVICE_STARTUP_ERROR_FILE")
            .env_remove("YCODING_VERSION")
            .stdin(Stdio::null())
            .unwrap()
            .stderr(Stdio::null())
            .unwrap();
        command
    }

    pub(crate) fn std_command(&self) -> std::process::Command {
        let mut command = std::process::Command::new(self.executable());
        command
            .envs(&self.environment)
            .env("YCODING_CHANNEL", self.channel())
            .env_remove("YCODING_PASSWORD")
            .env_remove("YCODING_SERVER_PASSWORD")
            .env_remove("YCODING_SERVICE_STARTUP_ERROR_FILE")
            .env_remove("YCODING_VERSION")
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        command
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ResourceError {
    #[error(
        "Could not verify the Desktop bundle's release signature. Reinstall the signed application."
    )]
    Signature,
    #[error("The bundled backend manifest is missing or invalid. Reinstall Desktop.")]
    Manifest,
    #[error("The bundled backend is not from this Desktop release. Reinstall Desktop.")]
    Version,
    #[error(
        "Bundled backend files or permissions do not match the bundle manifest. Reinstall Desktop."
    )]
    Inventory,
}

impl Bundle {
    pub fn new(app: impl Into<PathBuf>, build_version: impl Into<String>) -> Self {
        Self {
            app: app.into(),
            version: build_version.into(),
            channel: DEFAULT_CHANNEL.into(),
        }
    }

    pub fn with_channel(mut self, channel: impl Into<String>) -> Self {
        self.channel = channel.into();
        self
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    pub async fn verify(&self) -> Result<VerifiedRuntime, ResourceError> {
        if !valid_version(&self.version) {
            return Err(ResourceError::Version);
        }
        if !self.app.is_absolute() {
            return Err(ResourceError::Signature);
        }
        #[cfg(target_os = "macos")]
        {
            #[cfg(feature = "local-bundle")]
            const REQUIREMENT: &str = r#"=identifier "app.ycoding.desktop.local""#;
            #[cfg(not(feature = "local-bundle"))]
            const REQUIREMENT: &str = r#"=identifier "app.ycoding.desktop" and certificate leaf = H"f1e7c84dcbf980e9bfd3aa046f56111796a7d363""#;
            let app = self.app.clone();
            let status = crate::runtime::timeout(
                Duration::from_secs(20),
                compio::runtime::spawn(async move {
                    let mut command = compio::process::Command::new("/usr/bin/codesign");
                    command
                        .args(["--verify", "--deep", "--strict", "-R", REQUIREMENT])
                        .arg(&app)
                        .env_clear()
                        .stdin(Stdio::null())
                        .unwrap()
                        .stdout(Stdio::null())
                        .unwrap()
                        .stderr(Stdio::null())
                        .unwrap();
                    let child = command.spawn()?;
                    let mut guard = crate::runtime::KillOnDrop::new(child.id());
                    let status = child.wait().await?;
                    guard.disarm();
                    Ok::<_, std::io::Error>(status)
                }),
            )
            .await;
            if !matches!(status, Ok(Ok(Ok(status))) if status.success()) {
                return Err(ResourceError::Signature);
            }
            let bundle = self.clone();
            let runtime = crate::runtime::spawn_blocking(move || bundle.verify_inventory())
                .await
                .map_err(|_| ResourceError::Inventory)??;
            let mut signed_version = compio::process::Command::new("/usr/bin/plutil");
            signed_version
                .args([
                    "-extract",
                    "YCodingReleaseVersion",
                    "raw",
                    "-expect",
                    "string",
                    "-n",
                    "--",
                ])
                .arg(self.app.join("Contents/Info.plist"));
            if !output_matches(signed_version, runtime.version().as_bytes()).await {
                return Err(ResourceError::Version);
            }
            let expected = format!("ycoding-runtime {}\n", runtime.version());
            let mut probe = compio::process::Command::new(runtime.executable());
            probe.arg("--version");
            if !output_matches(probe, expected.as_bytes()).await {
                return Err(ResourceError::Version);
            }
            Ok(runtime)
        }
        #[cfg(not(target_os = "macos"))]
        Err(ResourceError::Signature)
    }

    fn verify_inventory(&self) -> Result<VerifiedRuntime, ResourceError> {
        let contents = self.app.join("Contents");
        let resources = contents.join("Resources");
        let backend = resources.join("backend");
        for directory in [&self.app, &contents, &resources, &backend] {
            let metadata = fs::symlink_metadata(directory).map_err(|_| ResourceError::Inventory)?;
            if !metadata.is_dir() || !safe_mode(&metadata) {
                return Err(ResourceError::Inventory);
            }
        }
        let mut bytes = Vec::new();
        open_file(&resources.join(MANIFEST))
            .map_err(|_| ResourceError::Manifest)?
            .take(MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ResourceError::Manifest)?;
        if bytes.len() as u64 > MANIFEST_BYTES {
            return Err(ResourceError::Manifest);
        }
        let manifest: Manifest =
            serde_json::from_slice(&bytes).map_err(|_| ResourceError::Manifest)?;
        if !valid_version(&manifest.version) {
            return Err(ResourceError::Manifest);
        }
        if manifest.version != self.version {
            return Err(ResourceError::Version);
        }
        #[cfg(all(target_os = "macos", feature = "local-bundle"))]
        if manifest.files.0.get(EXECUTABLE).map(String::as_str)
            != Some(env!(
                "YCODING_LOCAL_RUNTIME_SHA256",
                "build local Desktop with script/build-local-native.sh"
            ))
        {
            return Err(ResourceError::Inventory);
        }
        let sha256 = manifest
            .files
            .0
            .get(EXECUTABLE)
            .ok_or(ResourceError::Manifest)?
            .clone();
        let mut files = manifest.files.0;
        let mut directories = BTreeSet::new();
        for (name, digest) in &files {
            if !name.starts_with("backend/")
                || name.contains(['\\', ':'])
                || name.chars().any(char::is_control)
                || name.split('/').any(|part| matches!(part, "" | "." | ".."))
                || digest.len() != 64
                || !digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
            {
                return Err(ResourceError::Manifest);
            }
            for (index, _) in name.match_indices('/').skip(1) {
                directories.insert(name[..index].to_owned());
            }
        }
        let mut pending = vec![backend.clone()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(&directory).map_err(|_| ResourceError::Inventory)? {
                let entry = entry.map_err(|_| ResourceError::Inventory)?;
                let path = entry.path();
                let name = path
                    .strip_prefix(&resources)
                    .ok()
                    .and_then(Path::to_str)
                    .ok_or(ResourceError::Inventory)?;
                let kind = entry.file_type().map_err(|_| ResourceError::Inventory)?;
                if kind.is_dir() {
                    let metadata =
                        fs::symlink_metadata(&path).map_err(|_| ResourceError::Inventory)?;
                    if !directories.remove(name) || !metadata.is_dir() || !safe_mode(&metadata) {
                        return Err(ResourceError::Inventory);
                    }
                    pending.push(path);
                } else if kind.is_file() {
                    let expected = files.remove(name).ok_or(ResourceError::Inventory)?;
                    let mut file = open_file(&path)?;
                    if name == EXECUTABLE && !executable(&file)? {
                        return Err(ResourceError::Inventory);
                    }
                    let mut digest = Context::new(&SHA256);
                    let mut buffer = [0u8; 32 * 1024];
                    loop {
                        let size = file
                            .read(&mut buffer)
                            .map_err(|_| ResourceError::Inventory)?;
                        if size == 0 {
                            break;
                        }
                        digest.update(&buffer[..size]);
                    }
                    if !digest
                        .finish()
                        .as_ref()
                        .iter()
                        .zip(expected.as_bytes().as_chunks::<2>().0.iter())
                        .all(|(&byte, pair)| {
                            const HEX: &[u8] = b"0123456789abcdef";
                            *pair == [HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]]
                        })
                    {
                        return Err(ResourceError::Inventory);
                    }
                } else {
                    return Err(ResourceError::Inventory);
                }
            }
        }
        if !files.is_empty() || !directories.is_empty() {
            return Err(ResourceError::Inventory);
        }
        Ok(VerifiedRuntime {
            executable: resources.join(EXECUTABLE),
            sha256,
            version: manifest.version,
            channel: self.channel.clone(),
            environment: BTreeMap::new(),
        })
    }
}

#[cfg(target_os = "macos")]
fn login_shell() -> PathBuf {
    use std::{ffi::CStr, os::unix::fs::PermissionsExt};

    let executable = |path: &PathBuf| {
        path.is_absolute()
            && path
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if let Some(shell) = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(executable)
    {
        return shell;
    }
    let mut record = std::mem::MaybeUninit::uninit();
    let mut result = std::ptr::null_mut();
    let mut buffer = [0; 16384];
    unsafe {
        if libc::getpwuid_r(
            libc::getuid(),
            record.as_mut_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut result,
        ) == 0
            && !result.is_null()
            && !(*result).pw_shell.is_null()
            && let Ok(shell) = CStr::from_ptr((*result).pw_shell).to_str()
            && executable(&PathBuf::from(shell))
        {
            return shell.into();
        }
    }
    "/bin/zsh".into()
}

#[cfg(target_os = "macos")]
async fn resolve_login_environment(
    shell: &Path,
    home: Option<&Path>,
    inherited_path: Option<&str>,
) -> BTreeMap<String, String> {
    let make = |program: &Path| {
        let mut command = compio::process::Command::new(program);
        if let Some(home) = home {
            command.current_dir(home);
        }
        command
    };
    let mut env = shell_environment_with_args(make(shell), "-ilc", INTERACTIVE_ENV_TIMEOUT).await;
    if env.is_empty() {
        env = shell_environment_with_args(make(shell), "-lc", LOGIN_ENV_TIMEOUT).await;
    }
    if env.is_empty() && shell != Path::new("/bin/zsh") {
        let fallback = Path::new("/bin/zsh");
        let is_file = crate::runtime::spawn_blocking(move || fallback.is_file())
            .await
            .unwrap_or(false);
        if is_file {
            env = shell_environment_with_args(make(fallback), "-lc", LOGIN_ENV_TIMEOUT).await;
        }
    }
    let base_path = env
        .get("PATH")
        .cloned()
        .or_else(|| inherited_path.map(ToOwned::to_owned));
    let home_owned = home.map(Path::to_path_buf);
    if let Ok(Some(path)) = crate::runtime::spawn_blocking(move || {
        let candidates = standard_tool_dirs(home_owned.as_deref());
        augment_path_with(base_path.as_deref(), &candidates)
    })
    .await
    {
        env.insert("PATH".into(), path);
    }
    env
}

#[cfg(target_os = "macos")]
fn standard_tool_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(home.join(".ycoding/bin"));
        dirs.push(home.join(".local/share/mise/shims"));
        dirs.push(home.join(".local/bin"));
        dirs.push(home.join(".cargo/bin"));
    }
    for system in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ] {
        dirs.push(PathBuf::from(system));
    }
    dirs
}

#[cfg(target_os = "macos")]
fn augment_path_with(base: Option<&str>, candidates: &[PathBuf]) -> Option<String> {
    let mut entries: Vec<String> = base
        .unwrap_or_default()
        .split(':')
        .filter(|entry| !entry.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let mut seen: BTreeSet<String> = entries
        .iter()
        .map(|entry| entry.trim_end_matches('/').to_owned())
        .collect();
    let mut additions = Vec::new();
    for candidate in candidates {
        if !candidate.is_dir() {
            continue;
        }
        let Some(text) = candidate.to_str() else {
            continue;
        };
        let normalized = text.trim_end_matches('/').to_owned();
        if seen.insert(normalized) {
            additions.push(text.to_owned());
        }
    }
    if additions.is_empty() {
        return base
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
    }
    let insert_at = entries
        .iter()
        .position(|entry| {
            matches!(
                entry.trim_end_matches('/'),
                "/usr/bin" | "/bin" | "/usr/sbin" | "/sbin"
            )
        })
        .unwrap_or(entries.len());
    entries.splice(insert_at..insert_at, additions);
    Some(entries.join(":"))
}

#[cfg(target_os = "macos")]
async fn shell_environment_with_args(
    mut command: compio::process::Command,
    flag: &str,
    timeout: Duration,
) -> BTreeMap<String, String> {
    let shell = command.get_program().to_owned();
    command
        .env("SHELL", shell)
        .env_remove("YCODING_PASSWORD")
        .env_remove("YCODING_SERVER_PASSWORD")
        .env_remove("YCODING_SERVICE_STARTUP_ERROR_FILE")
        .args([flag, SHELL_ENV_SCRIPT]);
    let Some(output) =
        bounded_marker_output(command, SHELL_ENV_LIMIT, timeout, ENV_END_MARKER).await
    else {
        return BTreeMap::new();
    };
    parse_marked_environment(&output)
}

#[cfg(target_os = "macos")]
fn parse_marked_environment(output: &[u8]) -> BTreeMap<String, String> {
    let Some(end) = find_subslice(output, ENV_END_MARKER) else {
        return BTreeMap::new();
    };
    let Some(start) = rfind_subslice(&output[..end], ENV_START_MARKER) else {
        return BTreeMap::new();
    };
    output[start + ENV_START_MARKER.len()..end]
        .split(|&b| b == 0)
        .filter_map(|entry| {
            let (key, value) = std::str::from_utf8(entry).ok()?.split_once('=')?;
            (!matches!(
                key,
                "" | "_"
                    | "SHLVL"
                    | "PWD"
                    | "OLDPWD"
                    | "YCODING_PASSWORD"
                    | "YCODING_SERVER_PASSWORD"
                    | "YCODING_SERVICE_STARTUP_ERROR_FILE"
            ))
            .then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(target_os = "macos")]
fn rfind_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

#[cfg(all(test, target_os = "macos"))]
async fn shell_environment(command: compio::process::Command) -> BTreeMap<String, String> {
    shell_environment_with_args(command, "-ilc", INTERACTIVE_ENV_TIMEOUT).await
}

#[cfg(target_os = "macos")]
async fn bounded_marker_output(
    mut command: compio::process::Command,
    limit: usize,
    timeout: Duration,
    end_marker: &'static [u8],
) -> Option<Vec<u8>> {
    use compio::{buf::BufResult, io::AsyncRead as _};

    crate::runtime::timeout(
        timeout,
        compio::runtime::spawn(async move {
            let mut child = command
                .stdin(Stdio::null())
                .unwrap()
                .stdout(Stdio::piped())
                .unwrap()
                .stderr(Stdio::null())
                .unwrap()
                .spawn()?;
            let mut guard = crate::runtime::KillOnDrop::new(child.id());
            let mut stdout = child
                .stdout
                .take()
                .ok_or_else(|| std::io::Error::other("missing probe output"))?;
            let mut output = Vec::new();
            let mut buf = Vec::with_capacity(8192);
            let mut saw_end = false;
            loop {
                buf.clear();
                let BufResult(res, returned) = stdout.read(buf).await;
                buf = returned;
                let read = res?;
                if read == 0 {
                    break;
                }
                output.extend_from_slice(&buf[..read]);
                if output.len() > limit {
                    return Ok::<_, std::io::Error>(None);
                }
                let scan_from = output.len().saturating_sub(read + end_marker.len());
                if find_subslice(&output[scan_from..], end_marker).is_some() {
                    saw_end = true;
                    break;
                }
            }
            drop(stdout);
            if !saw_end {
                return Ok(None);
            }
            let status = child.wait().await?;
            guard.disarm();
            Ok(status.success().then_some(output))
        }),
    )
    .await
    .ok()?
    .ok()?
    .ok()?
}

#[cfg(target_os = "macos")]
async fn output_matches(mut command: compio::process::Command, expected: &[u8]) -> bool {
    command.env_clear();
    bounded_output(command, expected.len()).await.as_deref() == Some(expected)
}

#[cfg(target_os = "macos")]
async fn bounded_output(mut command: compio::process::Command, limit: usize) -> Option<Vec<u8>> {
    use compio::{buf::BufResult, io::AsyncReadExt as _};

    crate::runtime::timeout(
        Duration::from_secs(5),
        compio::runtime::spawn(async move {
            let mut child = command
                .stdin(Stdio::null())
                .unwrap()
                .stdout(Stdio::piped())
                .unwrap()
                .stderr(Stdio::null())
                .unwrap()
                .spawn()?;
            let mut guard = crate::runtime::KillOnDrop::new(child.id());
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| std::io::Error::other("missing probe output"))?;
            let BufResult(res, output) =
                stdout.take(limit as u64 + 1).read_to_end(Vec::new()).await;
            res?;
            if output.len() > limit {
                return Ok::<_, std::io::Error>(None);
            }
            let status = child.wait().await?;
            guard.disarm();
            Ok(status.success().then_some(output))
        }),
    )
    .await
    .ok()?
    .ok()?
    .ok()?
}

fn open_file(path: &Path) -> Result<File, ResourceError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).map_err(|_| ResourceError::Inventory)?;
    let metadata = file.metadata().map_err(|_| ResourceError::Inventory)?;
    if !metadata.is_file() || !safe_mode(&metadata) {
        return Err(ResourceError::Inventory);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(ResourceError::Inventory);
        }
    }
    Ok(file)
}

#[cfg(unix)]
fn safe_mode(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o6022 == 0
}

#[cfg(not(unix))]
fn safe_mode(_: &fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn executable(file: &File) -> Result<bool, ResourceError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = file
        .metadata()
        .map_err(|_| ResourceError::Inventory)?
        .permissions()
        .mode();
    Ok(mode & 0o111 == 0o111)
}

#[cfg(not(unix))]
fn executable(_: &File) -> Result<bool, ResourceError> {
    Ok(false)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: String,
    files: Digests,
}

struct Digests(BTreeMap<String, String>);

impl<'de> Deserialize<'de> for Digests {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct DigestMap;
        impl<'de> Visitor<'de> for DigestMap {
            type Value = Digests;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map of backend file names to SHA-256 digests")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Digests, A::Error> {
                let mut files = BTreeMap::new();
                while let Some((name, digest)) = entries.next_entry()? {
                    if files.insert(name, digest).is_some() {
                        return Err(serde::de::Error::custom("duplicate backend file"));
                    }
                }
                Ok(Digests(files))
            }
        }
        deserializer.deserialize_map(DigestMap)
    }
}

pub(crate) fn valid_version(version: &str) -> bool {
    fn number(value: &str) -> bool {
        !value.is_empty()
            && (value.len() == 1 || !value.starts_with('0'))
            && value.bytes().all(|b| b.is_ascii_digit())
    }
    fn identifiers(value: &str, prerelease: bool) -> bool {
        value.split('.').all(|part| {
            !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && (!prerelease || part.bytes().any(|b| !b.is_ascii_digit()) || number(part))
        })
    }
    if version.len() > 128 {
        return false;
    }
    let (without_build, build) = version
        .split_once('+')
        .map_or((version, None), |(core, build)| (core, Some(build)));
    let (core, prerelease) = without_build
        .split_once('-')
        .map_or((without_build, None), |(core, prerelease)| {
            (core, Some(prerelease))
        });
    core.split('.').count() == 3
        && core.split('.').all(number)
        && build.is_none_or(|value| identifiers(value, false))
        && prerelease.is_none_or(|value| identifiers(value, true))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use ring::rand::{SecureRandom, SystemRandom};
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    #[ignore = "requires an extracted local inspection tree and its independently built runtime"]
    fn extracted_desktop_backend_matches_cli_and_pinned_voice_inventory() {
        let stage = PathBuf::from(std::env::var_os("YCODING_TEST_MAC_STAGE").unwrap());
        let original = PathBuf::from(std::env::var_os("YCODING_TEST_MAC_RUNTIME").unwrap());
        assert!(stage.is_absolute() && original.is_absolute());
        let version = std::env::var("YCODING_TEST_MAC_VERSION").unwrap();
        let bundle = Bundle::new(stage.join("desktop"), version);
        let verified = bundle.verify_inventory().unwrap();
        let cli = stage.join("bin/ycoding-runtime");
        let backend = verified.executable();
        for runtime in [cli.as_path(), backend] {
            assert!(executable(&open_file(runtime).unwrap()).unwrap());
            let voice = runtime.with_file_name("discord-voice");
            assert!(executable(&open_file(&voice.join("node")).unwrap()).unwrap());
            let pins: serde_json::Value = serde_json::from_str(include_str!(
                "../../../vendor/yecho-v2/extensions/discord-voice/platforms.json"
            ))
            .unwrap();
            let bytes = fs::read(voice.join("SHA256SUMS.json")).unwrap();
            let hash = ring::digest::digest(&SHA256, &bytes);
            let digest = pins["darwin-arm64"]["manifest_sha256"].as_str().unwrap();
            assert_eq!(digest.len(), 64);
            for (i, byte) in hash.as_ref().iter().enumerate() {
                assert_eq!(&digest[2 * i..2 * i + 2], format!("{byte:02x}"));
            }
            assert!(
                std::process::Command::new("/usr/bin/cmp")
                    .arg("-s")
                    .arg(runtime)
                    .arg(&original)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let mut nonce = [0u8; 16];
            SystemRandom::new().fill(&mut nonce).unwrap();
            let root = std::env::temp_dir().join(format!(
                "ycoding-desktop-bundle-test-{:032x}",
                u128::from_ne_bytes(nonce)
            ));
            fs::create_dir(&root).unwrap();
            let fixture = Self(root);
            let resources = fixture.resources();
            fs::create_dir_all(resources.join("backend/helpers")).unwrap();
            fs::write(resources.join(EXECUTABLE), b"abc").unwrap();
            fs::set_permissions(
                resources.join(EXECUTABLE),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
            fs::write(resources.join("backend/helpers/sealed"), b"").unwrap();
            fixture
        }

        fn resources(&self) -> PathBuf {
            self.0.join("Desktop.app/Contents/Resources")
        }

        fn inventory(&self) -> Result<VerifiedRuntime, ResourceError> {
            Bundle::new(self.0.join("Desktop.app"), "0.14.0").verify_inventory()
        }

        fn manifest(&self, data: &str) {
            fs::write(self.resources().join(MANIFEST), data).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const RUNTIME_HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const HELPER_HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn manifest(version: &str) -> String {
        format!(
            r#"{{"version":"{version}","files":{{"backend/ycoding-runtime":"{RUNTIME_HASH}","backend/helpers/sealed":"{HELPER_HASH}"}}}}"#
        )
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn login_probe_uses_the_selected_shell_and_ignores_failed_startup() {
        let fixture = Fixture::new();
        let profile = fixture.0.join(".bash_profile");
        let probe = || {
            let mut command = compio::process::Command::new("/bin/bash");
            command
                .env_clear()
                .env("HOME", &fixture.0)
                .env("YCODING_PASSWORD", "synthetic")
                .env("YCODING_SERVER_PASSWORD", "synthetic");
            shell_environment(command)
        };
        fs::write(
            &profile,
            r#"[ -z "${YCODING_PASSWORD+x}${YCODING_SERVER_PASSWORD+x}" ] || exit 2
export MCP_SHELL="$SHELL"
"#,
        )
        .unwrap();
        assert_eq!(probe().await["MCP_SHELL"], "/bin/bash");
        fs::write(&profile, "echo ignored; exit 1").unwrap();
        assert!(probe().await.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn login_probe_ignores_nul_banners_and_leaked_background_stdout() {
        let fixture = Fixture::new();
        let home = &fixture.0;
        fs::write(
            home.join(".zshrc"),
            r#"/usr/bin/printf 'banner\0with\0nuls\n'
/bin/sleep 60 &
print -r -- $! > "$HOME/leaked.pid"
export PROBE_OK=yes
"#,
        )
        .unwrap();
        let mut command = compio::process::Command::new("/bin/zsh");
        command
            .env_clear()
            .env("HOME", home)
            .env("ZDOTDIR", home)
            .env("PATH", "/usr/bin:/bin");
        let env = shell_environment(command).await;
        let leaked = fs::read_to_string(home.join("leaked.pid")).unwrap();
        let held_stdout = std::process::Command::new("/bin/kill")
            .arg(leaked.trim())
            .status()
            .unwrap()
            .success();
        assert!(
            held_stdout,
            "the leaked child exited before the probe returned"
        );
        assert_eq!(env.get("PROBE_OK").map(String::as_str), Some("yes"));
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn login_probe_falls_back_to_non_interactive_login_and_augments_tool_paths() {
        let fixture = Fixture::new();
        let home = &fixture.0;
        let mise = home.join(".local/share/mise/shims");
        let brew = home.join("homebrew/bin");
        let local_bin = home.join(".local/bin");
        fs::create_dir_all(&mise).unwrap();
        fs::create_dir_all(&brew).unwrap();
        fs::create_dir_all(&local_bin).unwrap();
        fs::write(
            home.join(".zprofile"),
            format!(
                "export FROM_ZPROFILE=present\nexport PATH=\"{}:$PATH\"\n",
                brew.display()
            ),
        )
        .unwrap();
        fs::write(home.join(".zshrc"), "exit 1\n").unwrap();

        let make = |program: &Path| {
            let mut command = compio::process::Command::new(program);
            command
                .env_clear()
                .env("HOME", home)
                .env("ZDOTDIR", home)
                .env("PATH", "/usr/bin:/bin");
            command
        };
        assert!(
            shell_environment_with_args(
                make(Path::new("/bin/zsh")),
                "-ilc",
                INTERACTIVE_ENV_TIMEOUT
            )
            .await
            .is_empty()
        );
        let mut fallback =
            shell_environment_with_args(make(Path::new("/bin/zsh")), "-lc", LOGIN_ENV_TIMEOUT)
                .await;
        assert_eq!(
            fallback.get("FROM_ZPROFILE").map(String::as_str),
            Some("present")
        );
        let candidates = vec![mise.clone(), local_bin.clone(), brew.clone()];
        let augmented = augment_path_with(fallback.get("PATH").map(String::as_str), &candidates)
            .expect("augmented PATH");
        fallback.insert("PATH".into(), augmented);
        let parts: Vec<&str> = fallback["PATH"].split(':').collect();
        let brew_pos = parts
            .iter()
            .position(|p| *p == brew.to_str().unwrap())
            .expect("brew in PATH");
        let mise_pos = parts
            .iter()
            .position(|p| *p == mise.to_str().unwrap())
            .expect("mise shims in PATH");
        let usr_bin_pos = parts
            .iter()
            .position(|p| *p == "/usr/bin")
            .expect("/usr/bin in PATH");
        assert!(brew_pos < mise_pos);
        assert!(mise_pos < usr_bin_pos);

        let minimal = augment_path_with(Some("/usr/bin:/bin"), &candidates).unwrap();
        let minimal_parts: Vec<&str> = minimal.split(':').collect();
        assert_eq!(
            minimal_parts,
            vec![
                mise.to_str().unwrap(),
                local_bin.to_str().unwrap(),
                brew.to_str().unwrap(),
                "/usr/bin",
                "/bin"
            ]
        );

        let already_complete = format!(
            "{}:{}:{}:/usr/bin:/bin",
            brew.display(),
            mise.display(),
            local_bin.display()
        );
        assert_eq!(
            augment_path_with(Some(&already_complete), &candidates).as_deref(),
            Some(already_complete.as_str())
        );
    }

    #[cfg(target_os = "macos")]
    #[compio::test]
    async fn desktop_shell_exports_reach_mcp_in_private_and_managed_launches() {
        use crate::backend::{Backend, NativeBackend};
        use crate::client::{Cancellation, ClientFactory, NativeClientFactory};

        let fixture = Fixture::new();
        let home = &fixture.0;
        fs::write(home.join(".zprofile"), "export MCP_STATE=$HOME\n").unwrap();
        fs::write(
            home.join(".zshrc"),
            r#"echo 'startup banner'
export PATH="$HOME/tools bin:$PATH"
export MCP_VALUE='first=line
second'
export YCODING_PASSWORD=ignored YCODING_SERVER_PASSWORD=ignored
export YCODING_CHANNEL=ignored YCODING_VERSION=ignored
"#,
        )
        .unwrap();
        let bin = home.join("tools bin");
        fs::create_dir(&bin).unwrap();
        let mcp = bin.join("fixture-mcp-server");
        fs::write(
            &mcp,
            "#!/bin/sh\n[ \"$MCP_VALUE\" = 'first=line\nsecond' ]\n",
        )
        .unwrap();
        fs::set_permissions(&mcp, fs::Permissions::from_mode(0o700)).unwrap();
        let executable = fixture.resources().join(EXECUTABLE);
        fs::write(
            &executable,
            r#"#!/bin/sh
set -eu
[ "$SHELL" = /bin/zsh ]
[ "$YCODING_CHANNEL" = synthetic ]
[ -z "${YCODING_VERSION+x}${YCODING_SERVER_PASSWORD+x}" ]
case "$*" in
    --paths) printf '{"state":"%s","serviceFilename":"service.json"}' "$MCP_STATE" ;;
    'serve --service')
        [ -z "${YCODING_PASSWORD+x}" ]
        fixture-mcp-server
        printf '{}' > "$MCP_STATE/service.json" ;;
    'serve --stdio --hostname 127.0.0.1 --port 0 --frontend-executable '*/Desktop.app/Contents/MacOS/ycoding-desktop)
        [ "${#YCODING_PASSWORD}" = 64 ]
        fixture-mcp-server
        printf '%s\n' '{"url":"http://127.0.0.1:43210"}'
        /bin/cat >/dev/null ;;
    *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        let mut shell = compio::process::Command::new("/bin/zsh");
        shell
            .env_clear()
            .env("HOME", home)
            .env("ZDOTDIR", home)
            .env("PATH", "/bin:/usr/bin");
        let mut runtime = VerifiedRuntime::fixture_at(executable, "1.0.0", "synthetic");
        runtime.environment = shell_environment(shell).await;
        let factory = NativeClientFactory::new();
        let registration = factory
            .discover_managed(&runtime, Cancellation::default())
            .await
            .expect("managed discovery must see login shell exports");
        assert_eq!(registration.path, home.join("service.json"));
        factory
            .ensure_managed(&runtime, &registration.path, Cancellation::default())
            .await
            .expect("managed runtime must find the MCP server");
        let backend = NativeBackend::new(Bundle::new(home, "1.0.0"));
        let mut child = backend.spawn(&runtime).unwrap();
        child
            .readiness
            .await
            .expect("private runtime must find the MCP server");
        child.process.retire().await.unwrap();
    }

    #[compio::test]
    async fn bundled_runtime_stdio_readiness_and_eof_retirement() {
        use crate::backend::{Backend, NativeBackend, Spawned};
        use crate::client::Endpoint;

        let fixture = Fixture::new();
        let executable = fixture.resources().join(EXECUTABLE);
        let script = br#"#!/bin/sh
set -eu
[ "$#" -eq 8 ]
[ "$1" = serve ] && [ "$2" = --stdio ] && [ "$3" = --hostname ] &&
    [ "$4" = 127.0.0.1 ] && [ "$5" = --port ] && [ "$6" = 0 ] &&
    [ "$7" = --frontend-executable ] || exit 1
case "$8" in
    */Desktop.app/Contents/MacOS/ycoding-desktop) ;;
    *) exit 1 ;;
esac
printf '%s\n' '{"url":"http://127.0.0.1:43210"}'
input=
if IFS= read -r input || [ -n "$input" ]; then
    exit 1
fi
blocks=256
while [ "$blocks" -gt 0 ]; do
    printf '%04096d\n' 0
    blocks=$((blocks - 1))
done
printf '%s\n' "$$" > "$0.eof"
"#;
        fs::write(&executable, script).unwrap();
        let digest: String = ring::digest::digest(&SHA256, script)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        fixture.manifest(&manifest("0.14.0").replace(RUNTIME_HASH, &digest));

        let bundle = Bundle::new(fixture.0.join("Desktop.app"), "0.14.0");
        let runtime = bundle.verify_inventory().unwrap();
        let Spawned {
            mut process,
            readiness,
        } = NativeBackend::new(bundle).spawn(&runtime).unwrap();
        let endpoint = crate::runtime::timeout(Duration::from_secs(5), readiness)
            .await
            .expect("synthetic child did not report readiness")
            .unwrap();
        let Endpoint::Private {
            origin,
            pid,
            version,
            ..
        } = endpoint
        else {
            panic!("expected a private endpoint");
        };
        assert_eq!(origin.as_str(), "http://127.0.0.1:43210/");
        assert_eq!(pid, process.id());
        assert_eq!(version, "0.14.0");
        let eof_marker = executable.with_extension("eof");
        assert!(!eof_marker.exists());
        assert!(!process.is_lost());

        crate::runtime::timeout(Duration::from_secs(10), process.retire())
            .await
            .expect("synthetic child did not retire")
            .unwrap();
        assert_eq!(fs::read_to_string(eof_marker).unwrap(), format!("{pid}\n"));
        assert!(process.is_lost());
        let root = fixture.0.clone();
        drop(fixture);
        assert!(!root.exists());
    }

    #[test]
    fn lifecycle_bundle_binds_exact_manifest_inventory_and_version() {
        let fixture = Fixture::new();
        fixture.manifest(&manifest("0.14.0"));
        let valid = fixture.inventory().unwrap();
        assert_eq!(valid.executable(), fixture.resources().join(EXECUTABLE));
        assert_eq!(valid.sha256(), RUNTIME_HASH);
        assert_eq!(valid.version(), "0.14.0");
        fixture.manifest(&manifest("0.14.1"));
        assert_eq!(fixture.inventory().err(), Some(ResourceError::Version));
        fixture.manifest(&manifest("00.14.0"));
        assert_eq!(fixture.inventory().err(), Some(ResourceError::Manifest));
        fixture.manifest(
            &manifest("0.14.0").replace("backend/helpers/sealed", "backend/../elsewhere"),
        );
        assert_eq!(fixture.inventory().err(), Some(ResourceError::Manifest));
        fixture.manifest(
            &manifest("0.14.0").replace("backend/helpers/sealed", "backend/ycoding-runtime"),
        );
        assert_eq!(fixture.inventory().err(), Some(ResourceError::Manifest));
        fixture.manifest(&manifest("0.14.0").replace("backend/ycoding-runtime", "ycoding-runtime"));
        assert_eq!(fixture.inventory().err(), Some(ResourceError::Manifest));
    }

    #[test]
    fn lifecycle_bundle_refuses_missing_extra_changed_non_regular_or_unsafe_entries() {
        for violation in [
            "missing",
            "extra-file",
            "extra-dir",
            "changed",
            "symlink",
            "permissions",
            "non-executable",
        ] {
            let fixture = Fixture::new();
            fixture.manifest(&manifest("0.14.0"));
            let resources = fixture.resources();
            let helper = resources.join("backend/helpers/sealed");
            match violation {
                "missing" => fs::remove_file(helper).unwrap(),
                "extra-file" => fs::write(resources.join("backend/unlisted"), b"").unwrap(),
                "extra-dir" => fs::create_dir(resources.join("backend/unlisted")).unwrap(),
                "changed" => fs::write(helper, b"different").unwrap(),
                "symlink" => {
                    fs::remove_file(&helper).unwrap();
                    symlink(resources.join(EXECUTABLE), helper).unwrap();
                }
                "permissions" => {
                    fs::set_permissions(helper, fs::Permissions::from_mode(0o666)).unwrap()
                }
                "non-executable" => fs::set_permissions(
                    resources.join(EXECUTABLE),
                    fs::Permissions::from_mode(0o644),
                )
                .unwrap(),
                _ => unreachable!(),
            }
            assert_eq!(
                fixture.inventory().err(),
                Some(ResourceError::Inventory),
                "{violation}"
            );
        }
    }
}
