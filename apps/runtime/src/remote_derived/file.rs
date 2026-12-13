use super::target;
use crate::{
    convert,
    dispatch::{Failure, Invocation},
};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Component, Path},
};
use ycoding_protocol::v5;

const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SAFE_SIZE: u64 = 9_007_199_254_740_991;

pub async fn open(
    invocation: Invocation,
    request: v5::SessionFileOpenRequest,
) -> Result<v5::SessionFileOpenResult, Failure> {
    invocation.session(&request.params.session_id)?;
    let (info, _) = target::session_async(&invocation).await?;
    let path = convert::domain(&request.params.path)?
        .to_utf8()
        .map_err(|_| target::error(1, "Invalid file path"))?;
    let directory = info
        .location
        .directory
        .as_lossless()
        .to_utf8()
        .map_err(|_| target::error(1, "Invalid Session directory"))?;
    ycoding_core::exec::spawn_blocking(move || open_html(Path::new(&directory), Path::new(&path)))
        .await
        .map_err(|_| target::error(10, "File opener worker failed"))?
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => target::error(7, "HTML file or opener not found"),
            io::ErrorKind::PermissionDenied => target::error(12, "HTML file access denied"),
            io::ErrorKind::Unsupported => target::error(
                10,
                "Opening HTML on the Session machine is unavailable on this platform",
            ),
            _ => target::error(1, "HTML file could not be opened on the Session machine"),
        })?;
    Ok(v5::SessionFileOpenResult { started: true })
}

fn html_path(directory: &Path, path: &Path) -> io::Result<std::path::PathBuf> {
    let path = if let Ok(relative) = path.strip_prefix("~") {
        std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Home directory unavailable"))?
            .join(relative)
    } else if path.is_absolute() {
        path.to_owned()
    } else {
        directory.join(path)
    };
    if !path.is_absolute() || !std::fs::metadata(&path)?.is_file() || !is_html(&path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Not an HTML file",
        ));
    }
    Ok(path)
}

fn is_html(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| {
            value.eq_ignore_ascii_case("html") || value.eq_ignore_ascii_case("htm")
        })
}

fn open_html(directory: &Path, path: &Path) -> io::Result<()> {
    let path = html_path(directory, path)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(opener)
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(drop)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = path;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Platform opener unavailable",
        ))
    }
}

pub async fn read(
    invocation: Invocation,
    request: v5::SessionFileReadRequest,
) -> Result<v5::SessionFileReadResult, Failure> {
    invocation.session(&request.params.session_id)?;
    let info = target::session_recorded_async(&invocation).await?;
    let path = convert::domain(&request.params.path)?
        .to_utf8()
        .map_err(|_| target::error(1, "Invalid file path"))?;
    let directory = info
        .location
        .directory
        .as_lossless()
        .to_utf8()
        .map_err(|_| target::error(1, "Invalid Session directory"))?;
    let data = ycoding_core::exec::spawn_read_blocking(move || {
        read_file(Path::new(&directory), Path::new(&path))
    })
    .await
    .map_err(|_| target::error(10, "File read worker failed"))?
    .map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => target::error(7, "File not found"),
        io::ErrorKind::PermissionDenied => target::error(
            12,
            "File is outside the Session directory or access was denied",
        ),
        io::ErrorKind::InvalidData => target::error(2, "File exceeds 4 MiB"),
        io::ErrorKind::Unsupported => {
            target::error(10, "Session file reads are unavailable on this platform")
        }
        _ => target::error(1, "File could not be opened"),
    })?;
    Ok(v5::SessionFileReadResult { data })
}

pub async fn artifact(
    invocation: Invocation,
    request: v5::SessionArtifactReadRequest,
) -> Result<v5::SessionArtifactReadResult, Failure> {
    let params = request.params;
    invocation.session(&params.session_id)?;
    let info = target::session_recorded_async(&invocation).await?;
    let path_text = |value: &v5::LosslessString| {
        convert::domain(value)?
            .to_utf8()
            .map_err(|_| target::error(1, "Invalid artifact path"))
    };
    let path = path_text(&params.path)?;
    let resource = params.resource.as_ref().map(path_text).transpose()?;
    let directory = info
        .location
        .directory
        .as_lossless()
        .to_utf8()
        .map_err(|_| target::error(1, "Invalid Session directory"))?;
    ycoding_core::exec::spawn_read_blocking(move || {
        let file = open_artifact(Path::new(&directory), Path::new(&path), resource.as_deref())?;
        read_range(file, params.offset, params.length)
    })
    .await
    .map_err(|_| target::error(10, "Artifact read worker failed"))?
    .map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => target::error(7, "Artifact not found"),
        io::ErrorKind::PermissionDenied => target::error(12, "Artifact path is not allowed"),
        io::ErrorKind::InvalidData => target::error(2, "Artifact size exceeds the supported range"),
        io::ErrorKind::Unsupported => target::error(
            10,
            "Session artifact reads are unavailable on this platform",
        ),
        _ => target::error(1, "Artifact could not be read"),
    })
}

fn open_artifact(directory: &Path, path: &Path, resource: Option<&str>) -> io::Result<File> {
    let relative = relative_file(directory, path)?;
    let Some(resource) = resource else {
        return open_file(directory, relative);
    };
    let invalid = || io::Error::new(io::ErrorKind::PermissionDenied, "Invalid report companion");
    let parent = relative
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(invalid)?;
    let static_path = |path: &str| {
        !path.contains(['\\', '\0'])
            && path
                .split('/')
                .all(|part| !part.is_empty() && !part.starts_with('.'))
    };
    let entry = Path::new(relative.file_name().ok_or_else(invalid)?);
    let companion = Path::new(resource);
    if !relative.to_str().is_some_and(static_path)
        || !is_html(entry)
        || !static_path(resource)
        || !is_static_resource(companion)
    {
        return Err(invalid());
    }
    let parent = open_file(directory, parent)?;
    if !open_relative(&parent, entry)?.metadata()?.is_file() {
        return Err(invalid());
    }
    open_relative(&parent, companion)
}

fn is_static_resource(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|value| value.to_str()) else {
        return false;
    };
    [
        "html", "htm", "js", "mjs", "css", "json", "avif", "bmp", "gif", "ico", "jpeg", "jpg",
        "png", "svg", "webp", "otf", "ttf", "woff", "woff2", "aac", "flac", "m4a", "mp3", "oga",
        "ogg", "opus", "wav", "m4v", "mov", "mp4", "ogv", "webm", "vtt", "zip",
    ]
    .iter()
    .any(|allowed| extension.eq_ignore_ascii_case(allowed))
}

fn read_range(
    mut file: File,
    offset: u64,
    length: u32,
) -> io::Result<v5::SessionArtifactReadResult> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("Not a regular file"));
    }
    let size = metadata.len();
    if size > MAX_SAFE_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Artifact size exceeds safe integer range",
        ));
    }
    let length = u64::from(length).min(size.saturating_sub(offset));
    let mut data = Vec::with_capacity(length as usize);
    if length != 0 {
        file.seek(SeekFrom::Start(offset))?;
        file.take(length).read_to_end(&mut data)?;
    }
    Ok(v5::SessionArtifactReadResult { data, size })
}

fn relative_file<'a>(directory: &Path, path: &'a Path) -> io::Result<&'a Path> {
    let relative = if path.is_absolute() {
        path.strip_prefix(directory).map_err(|_| {
            io::Error::new(io::ErrorKind::PermissionDenied, "Outside Session directory")
        })?
    } else {
        path
    };
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Invalid file path",
        ));
    }
    Ok(relative)
}

fn read_file(directory: &Path, path: &Path) -> io::Result<Vec<u8>> {
    let file = open_file(directory, relative_file(directory, path)?)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Not a regular file"));
    }
    let mut data = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "File exceeds 4 MiB",
        ));
    }
    Ok(data)
}

#[cfg(unix)]
fn open_file(directory: &Path, relative: &Path) -> io::Result<File> {
    open_relative(&File::open(directory)?, relative)
}

#[cfg(unix)]
fn open_relative(directory: &File, relative: &Path) -> io::Result<File> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
    };
    let mut current = None;
    let mut parts = relative.components().peekable();
    while let Some(Component::Normal(name)) = parts.next() {
        let name =
            CString::new(name.as_bytes()).map_err(|_| io::Error::other("Invalid file path"))?;
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if parts.peek().is_some() {
                libc::O_DIRECTORY
            } else {
                0
            };
        let fd = unsafe {
            libc::openat(
                current.as_ref().unwrap_or(directory).as_raw_fd(),
                name.as_ptr(),
                flags,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        current = Some(unsafe { File::from_raw_fd(fd) });
    }
    current.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Empty file path"))
}

#[cfg(not(unix))]
fn open_file(_: &Path, _: &Path) -> io::Result<File> {
    Err(file_reads_unavailable())
}

#[cfg(not(unix))]
fn open_relative(_: &File, _: &Path) -> io::Result<File> {
    Err(file_reads_unavailable())
}

#[cfg(not(unix))]
fn file_reads_unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Session file reads are unavailable on this platform",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_handoff_accepts_external_regular_html_files_only() {
        let root = std::env::temp_dir().join(format!(
            "ycoding-html-open-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let session = root.join("session");
        let report = root.join("result.HTM");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::write(&report, b"<html></html>").unwrap();
        std::fs::write(root.join("other.txt"), b"text").unwrap();
        assert_eq!(html_path(&session, &report).unwrap(), report);
        assert_eq!(
            html_path(&session, Path::new("../result.HTM")).unwrap(),
            session.join("../result.HTM")
        );
        assert!(html_path(&session, &root.join("other.txt")).is_err());
        assert!(html_path(&session, &root).is_err());
        assert!(html_path(&session, &root.join("missing.html")).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reads_only_bounded_regular_files_inside_the_session_directory() {
        let root = std::env::temp_dir().join(format!(
            "ycoding-file-read-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("file.txt"), b"hello").unwrap();
        assert_eq!(read_file(&root, Path::new("file.txt")).unwrap(), b"hello");
        assert!(read_file(&root, Path::new("../outside.txt")).is_err());
        assert!(read_file(&root, Path::new("/outside.txt")).is_err());
        assert!(read_file(&root, Path::new(".")).is_err());
        std::fs::write(root.join("large"), vec![0; MAX_BYTES as usize + 1]).unwrap();
        assert!(read_file(&root, Path::new("large")).is_err());
        std::os::unix::fs::symlink(root.join("file.txt"), root.join("link")).unwrap();
        assert!(read_file(&root, Path::new("link")).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
