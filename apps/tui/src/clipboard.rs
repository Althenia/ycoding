use std::{
    cell::RefCell,
    fmt,
    io::{self, Read as _},
    path::{Path, PathBuf},
};

const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
const MAX_PASTE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_IMAGE_SIDE: usize = 8192;
const MAX_IMAGE_RGBA_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct File {
    pub name: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Content {
    Files(Vec<File>),
    Text(String),
    Empty,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    TooLarge { name: String },
    TotalTooLarge { count: usize },
    Unreadable { name: String, reason: String },
    Mislabeled { name: String, mime: &'static str },
    ImageDimensions { width: usize, height: usize },
    ImageTooLarge,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const LIMIT: usize = MAX_ATTACHMENT_BYTES / (1024 * 1024);
        match self {
            Self::TooLarge { name } => {
                write!(f, "{name} exceeds the {LIMIT} MiB attachment limit")
            }
            Self::TotalTooLarge { count } => write!(
                f,
                "{count} files exceed the {} MiB total attachment limit",
                MAX_PASTE_BYTES / (1024 * 1024)
            ),
            Self::Unreadable { name, reason } => write!(f, "{name} could not be read: {reason}"),
            Self::Mislabeled { name, mime } => write!(f, "{name} does not contain {mime} data"),
            Self::ImageDimensions { width, height } => write!(
                f,
                "Clipboard image {width}x{height} has unsupported dimensions"
            ),
            Self::ImageTooLarge => {
                write!(
                    f,
                    "Clipboard image exceeds the {LIMIT} MiB attachment limit"
                )
            }
        }
    }
}

impl std::error::Error for Refusal {}

impl From<Refusal> for io::Error {
    fn from(refusal: Refusal) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, refusal)
    }
}

pub(crate) trait Source {
    fn file_list(&mut self) -> io::Result<Option<Vec<PathBuf>>>;
    fn image(&mut self) -> io::Result<Option<arboard::ImageData<'static>>>;
    fn text(&mut self) -> io::Result<Option<String>>;
}

impl Source for arboard::Clipboard {
    fn file_list(&mut self) -> io::Result<Option<Vec<PathBuf>>> {
        available(self.get().file_list())
    }

    fn image(&mut self) -> io::Result<Option<arboard::ImageData<'static>>> {
        available(self.get_image())
    }

    fn text(&mut self) -> io::Result<Option<String>> {
        available(self.get_text())
    }
}

fn available<T>(result: Result<T, arboard::Error>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(error) => Err(io::Error::other(error)),
    }
}

// A probe can fail for one format (an X11 owner may answer a target it does not
// offer with another type), so a failure surfaces only when no format has content.
pub(crate) fn read_from(source: &mut impl Source) -> io::Result<Content> {
    let mut failure = None;
    if let Some(paths) = settle(source.file_list(), &mut failure).filter(|paths| !paths.is_empty())
    {
        return from_paths(&paths);
    }
    if let Some(image) = settle(source.image(), &mut failure) {
        return Ok(Content::Files(vec![png(&image)?]));
    }
    match settle(source.text(), &mut failure) {
        Some(text) => from_text(text),
        None => failure.map_or(Ok(Content::Empty), Err),
    }
}

fn settle<T>(result: io::Result<Option<T>>, failure: &mut Option<io::Error>) -> Option<T> {
    result.unwrap_or_else(|error| {
        failure.get_or_insert(error);
        None
    })
}

pub(crate) fn from_text(text: String) -> io::Result<Content> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    match pasted_entries(&normalized) {
        Some(entries) if !entries.is_empty() => Ok(Content::Files(load_all(entries)?)),
        _ if normalized.is_empty() => Ok(Content::Empty),
        _ => Ok(Content::Text(normalized)),
    }
}

fn from_paths(paths: &[PathBuf]) -> io::Result<Content> {
    let paths: Vec<_> = paths.iter().map(|path| native(path)).collect();
    let entries: Option<Vec<_>> = paths.iter().map(|path| inspect(path)).collect();
    match entries {
        Some(entries) => Ok(Content::Files(load_all(entries)?)),
        None => Ok(Content::Text(
            paths
                .iter()
                .map(|path| path.to_string_lossy())
                .collect::<Vec<_>>()
                .join("\n"),
        )),
    }
}

fn native(path: &Path) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_suffix('\r')) {
        Some(stripped) if !path.exists() => stripped.into(),
        _ => path.to_path_buf(),
    }
}

fn pasted_entries(text: &str) -> Option<Vec<Result<Pending, Refusal>>> {
    let mut entries = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(entry) = inspect_text(line) {
            entries.push(entry);
            continue;
        }
        let mut chars = line.chars().peekable();
        while chars.peek().is_some() {
            let mut token = String::new();
            let mut quote = None;
            while let Some(ch) = chars.next() {
                match ch {
                    ' ' | '\t' if quote.is_none() => break,
                    '\'' | '"' if quote.is_none() => quote = Some(ch),
                    _ if quote == Some(ch) => quote = None,
                    '\\' if cfg!(unix) && quote != Some('\'') => {
                        if let Some(next) = chars.next_if(|&next| {
                            next.is_ascii_whitespace() || "\\'\"$`!#&()[]{};*?<>|~".contains(next)
                        }) {
                            token.push(next);
                        } else {
                            token.push(ch);
                        }
                    }
                    _ => token.push(ch),
                }
            }
            if quote.is_some() {
                return None;
            }
            entries.push(inspect_text(&token)?);
            while chars.next_if(|&ch| matches!(ch, ' ' | '\t')).is_some() {}
        }
    }
    Some(entries)
}

fn inspect_text(input: &str) -> Option<Result<Pending, Refusal>> {
    if !input.starts_with("file:") {
        return inspect(Path::new(input));
    }
    let uri = url::Url::parse(input).ok()?;
    if uri.has_host() || uri.query().is_some() || uri.fragment().is_some() {
        return None;
    }
    inspect(&uri.to_file_path().ok()?)
}

fn declared(path: &Path) -> Option<(&'static str, bool)> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => ("image/png", true),
            "jpg" | "jpeg" => ("image/jpeg", true),
            "gif" => ("image/gif", true),
            "webp" => ("image/webp", true),
            "avif" => ("image/avif", false),
            "svg" => ("image/svg+xml", false),
            "pdf" => ("application/pdf", false),
            "xls" => ("application/vnd.ms-excel", false),
            "xlsx" => (
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                false,
            ),
            _ => return None,
        },
    )
}

fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

struct Pending {
    path: PathBuf,
    name: String,
    declared: &'static str,
    verified: bool,
    len: u64,
}

fn inspect(path: &Path) -> Option<Result<Pending, Refusal>> {
    let (declared, verified) = declared(path)?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let info = match std::fs::metadata(path) {
        Ok(info) if info.is_file() => info,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            return Some(Err(Refusal::Unreadable {
                name,
                reason: error.to_string(),
            }));
        }
        _ => return None,
    };
    if info.len() > MAX_ATTACHMENT_BYTES as u64 {
        return Some(Err(Refusal::TooLarge { name }));
    }
    Some(Ok(Pending {
        path: path.to_path_buf(),
        name,
        declared,
        verified,
        len: info.len(),
    }))
}

fn load_all(entries: Vec<Result<Pending, Refusal>>) -> Result<Vec<File>, Refusal> {
    let entries = entries.into_iter().collect::<Result<Vec<_>, _>>()?;
    let count = entries.len();
    if entries.iter().map(|entry| entry.len).sum::<u64>() > MAX_PASTE_BYTES {
        return Err(Refusal::TotalTooLarge { count });
    }
    let mut total = 0u64;
    entries
        .into_iter()
        .map(|entry| {
            let file = load(entry)?;
            total += file.bytes.len() as u64;
            if total > MAX_PASTE_BYTES {
                return Err(Refusal::TotalTooLarge { count });
            }
            Ok(file)
        })
        .collect()
}

fn load(entry: Pending) -> Result<File, Refusal> {
    let Pending {
        path,
        name,
        declared,
        verified,
        ..
    } = entry;
    let mut bytes = Vec::new();
    if let Err(error) = std::fs::File::open(&path).and_then(|file| {
        file.take(MAX_ATTACHMENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
    }) {
        return Err(Refusal::Unreadable {
            name,
            reason: error.to_string(),
        });
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(Refusal::TooLarge { name });
    }
    let mime = match (sniff(&bytes), verified) {
        (Some(found), false) => found,
        (None, false) => declared,
        (Some(found), true) if found == declared => found,
        _ => {
            return Err(Refusal::Mislabeled {
                name,
                mime: declared,
            });
        }
    };
    Ok(File { name, mime, bytes })
}

fn png(image: &arboard::ImageData<'_>) -> io::Result<File> {
    use ::image::ImageEncoder as _;
    let (width, height) = (image.width, image.height);
    let rgba = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4));
    if width == 0
        || height == 0
        || width > MAX_IMAGE_SIDE
        || height > MAX_IMAGE_SIDE
        || rgba.is_none_or(|rgba| rgba > MAX_IMAGE_RGBA_BYTES || rgba != image.bytes.len())
    {
        return Err(Refusal::ImageDimensions { width, height }.into());
    }
    let mut bytes = Vec::new();
    ::image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            &image.bytes,
            width as u32,
            height as u32,
            ::image::ExtendedColorType::Rgba8,
        )
        .map_err(io::Error::other)?;
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(Refusal::ImageTooLarge.into());
    }
    Ok(File {
        name: "clipboard.png".into(),
        mime: "image/png",
        bytes,
    })
}

pub(crate) fn read_with(reader: impl FnOnce() -> io::Result<Content>) -> io::Result<Content> {
    reader()
}

pub(crate) fn is_remote_or_headless_env() -> bool {
    let set = |key: &str| std::env::var_os(key).is_some_and(|value| !value.is_empty());
    set("SSH_CONNECTION")
        || set("SSH_TTY")
        || set("SSH_CLIENT")
        || (cfg!(all(unix, not(target_os = "macos"))) && !set("DISPLAY") && !set("WAYLAND_DISPLAY"))
}

pub(crate) fn write_with(
    text: &str,
    terminal: impl FnOnce(&str) -> io::Result<()>,
    platform: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        write_native_first(text, is_remote_or_headless_env(), terminal, platform)
    }
    #[cfg(not(target_os = "macos"))]
    {
        write_with_mode(text, is_remote_or_headless_env(), terminal, platform)
    }
}

#[cfg(any(test, target_os = "macos"))]
fn write_native_first(
    text: &str,
    osc52_sufficient: bool,
    terminal: impl FnOnce(&str) -> io::Result<()>,
    platform: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<()> {
    let platform_result = platform(text);
    match terminal(text) {
        Ok(()) => match platform_result {
            Ok(()) => Ok(()),
            Err(_) if osc52_sufficient => Ok(()),
            Err(error) => Err(error),
        },
        Err(error) => {
            if osc52_sufficient && platform_result.is_ok() {
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}

#[cfg(any(test, not(target_os = "macos")))]
pub(crate) fn write_with_mode(
    text: &str,
    osc52_sufficient: bool,
    terminal: impl FnOnce(&str) -> io::Result<()>,
    platform: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<()> {
    match terminal(text) {
        Ok(()) => match platform(text) {
            Ok(()) => Ok(()),
            Err(_) if osc52_sufficient => Ok(()),
            Err(error) => Err(error),
        },
        Err(error) => {
            if osc52_sufficient && platform(text).is_ok() {
                Ok(())
            } else {
                Err(error)
            }
        }
    }
}

thread_local! {
    static CLIPBOARD: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) };
}

fn with_clipboard<T>(
    action: impl FnOnce(&mut arboard::Clipboard) -> io::Result<T>,
) -> io::Result<T> {
    CLIPBOARD.with(|slot| {
        let mut slot = slot.try_borrow_mut().map_err(io::Error::other)?;
        let clipboard = match slot.take() {
            Some(clipboard) => clipboard,
            None => arboard::Clipboard::new().map_err(io::Error::other)?,
        };
        action(slot.insert(clipboard))
    })
}

pub(crate) fn read() -> io::Result<Content> {
    with_clipboard(read_from)
}

pub(crate) fn read_text() -> io::Result<Option<String>> {
    with_clipboard(Source::text)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn write_platform(text: &str) -> io::Result<()> {
    with_clipboard(|clipboard| clipboard.set_text(text).map_err(io::Error::other))
}

#[cfg(target_os = "macos")]
pub(crate) fn write_platform(text: &str) -> io::Result<()> {
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command.arg("--ycoding-clipboard-write-helper");
    write_to_child(command, text)
}

#[cfg(target_os = "macos")]
pub(crate) fn write_helper() -> io::Result<()> {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text)?;
    with_clipboard(|clipboard| clipboard.set_text(text).map_err(io::Error::other))
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn write_to_child(mut command: std::process::Command, text: &str) -> io::Result<()> {
    use std::{io::Write as _, process::Stdio};

    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let input = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(text.as_bytes());
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        return Err(io::Error::other(if detail.is_empty() {
            format!("Clipboard helper failed: {}", output.status)
        } else {
            format!("Clipboard helper failed: {detail}")
        }));
    }
    input
}

pub(crate) async fn upload(
    client: &ycoding_client::Client,
    session: &str,
    files: &[File],
) -> io::Result<Vec<serde_json::Value>> {
    use ycoding_client::Scope;
    upload_with(files, |request| async move {
        compio::time::timeout(
            crate::wire::READ_TIMEOUT,
            client.call(
                "session.attachment.upload",
                Scope::Session(session.to_owned()),
                request,
            ),
        )
        .await
        .map_err(|_| io::Error::other("Attachment upload timed out"))?
        .map_err(upload_error)
    })
    .await
}

fn upload_error(error: ycoding_client::Error) -> io::Error {
    if matches!(
        error,
        ycoding_client::Error::Unsent
            | ycoding_client::Error::Unknown
            | ycoding_client::Error::Transport(_)
    ) {
        return io::Error::new(io::ErrorKind::ConnectionAborted, error);
    }
    if let ycoding_client::Error::Server { type_name, payload } = &error
        && matches!(
            type_name.as_str(),
            "ycoding.v5.Connector_Error" | "ycoding.v5.InvalidRequestError"
        )
        && let Ok(value) = crate::wire::decode(payload.clone())
        && let Some(message) = crate::wire::field(&value, "message")
    {
        let kind = if value["kind"] == "unavailable" {
            io::ErrorKind::Other
        } else {
            io::ErrorKind::InvalidInput
        };
        return io::Error::new(kind, message.to_owned());
    }
    io::Error::other(error)
}

pub(crate) async fn upload_with<F, Fut>(
    files: &[File],
    mut call: F,
) -> io::Result<Vec<serde_json::Value>>
where
    F: FnMut(ycoding_client::Domain) -> Fut,
    Fut: std::future::Future<Output = io::Result<ycoding_client::Domain>>,
{
    use ycoding_client::Domain;
    const CHUNK_BYTES: usize = 21_000;
    let mut output = Vec::new();
    for file in files {
        if file.bytes.is_empty() {
            output.push(
                serde_json::json!({"uri":format!("data:{};base64,",file.mime),"name":file.name}),
            );
            continue;
        }
        let random = crate::launch::random_hex()?;
        let id = format!(
            "{}-{}-4{}-8{}-{}",
            &random[..8],
            &random[8..12],
            &random[13..16],
            &random[17..20],
            &random[20..32]
        );
        let mut uri = None;
        for (index, data) in file.bytes.chunks(CHUNK_BYTES).enumerate() {
            let offset = index * CHUNK_BYTES;
            let sent = offset + data.len();
            let last = sent == file.bytes.len();
            let payload = Domain::Object(vec![
                ("uploadID".encode_utf16().collect(), wire_string(&id)),
                (
                    "index".encode_utf16().collect(),
                    Domain::Number(index as f64),
                ),
                (
                    "offset".encode_utf16().collect(),
                    Domain::Number(offset as f64),
                ),
                ("last".encode_utf16().collect(), Domain::Bool(last)),
                (
                    "data".encode_utf16().collect(),
                    Domain::Bytes(data.to_vec()),
                ),
            ]);
            let request = Domain::Object(vec![("payload".encode_utf16().collect(), payload)]);
            let value = crate::wire::decode(call(request).await?)?;
            if last {
                uri = value["uri"].as_str().map(str::to_owned);
            } else if value["received"].as_u64() != Some(sent as u64) {
                return Err(io::Error::other(
                    "Attachment upload chunk was not acknowledged",
                ));
            }
        }
        let expected = format!("ycoding-upload://{id}");
        if uri.as_deref() != Some(expected.as_str()) {
            return Err(io::Error::other("Attachment upload was not confirmed"));
        }
        output.push(serde_json::json!({"uri":expected,"name":file.name}));
    }
    Ok(output)
}

fn wire_string(value: &str) -> ycoding_client::Domain {
    ycoding_client::Domain::Text(value.encode_utf16().collect())
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct Memory {
    pub files: Option<Vec<PathBuf>>,
    pub image: Option<arboard::ImageData<'static>>,
    pub text: Option<String>,
    pub failing: Vec<&'static str>,
    pub calls: Vec<&'static str>,
}

#[cfg(test)]
impl Memory {
    fn probe<T: Clone>(
        &mut self,
        format: &'static str,
        value: &Option<T>,
    ) -> io::Result<Option<T>> {
        self.calls.push(format);
        if self.failing.contains(&format) {
            return Err(io::Error::other("incorrect type received from clipboard"));
        }
        Ok(value.clone())
    }
}

#[cfg(test)]
impl Source for Memory {
    fn file_list(&mut self) -> io::Result<Option<Vec<PathBuf>>> {
        let files = self.files.clone();
        self.probe("files", &files)
    }

    fn image(&mut self) -> io::Result<Option<arboard::ImageData<'static>>> {
        let image = self.image.clone();
        self.probe("image", &image)
    }

    fn text(&mut self) -> io::Result<Option<String>> {
        let text = self.text.clone();
        self.probe("text", &text)
    }
}

#[cfg(test)]
pub(crate) fn rgba(width: usize, height: usize, bytes: Vec<u8>) -> arboard::ImageData<'static> {
    arboard::ImageData {
        width,
        height,
        bytes: bytes.into(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};
    use ycoding_client::Domain;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "ycoding-clipboard-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn refusal(error: &io::Error) -> &Refusal {
        error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<Refusal>())
            .expect("typed refusal")
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic";

    #[test]
    fn read_prefers_files_then_image_then_text() {
        let scratch = Scratch::new();
        let pdf = scratch.file("one.pdf", b"%PDF-1.7 synthetic");
        let image = rgba(1, 1, vec![1, 2, 3, 4]);
        let mut all = Memory {
            files: Some(vec![pdf.clone()]),
            image: Some(image.clone()),
            text: Some("text".into()),
            ..Memory::default()
        };
        let Content::Files(files) = read_from(&mut all).unwrap() else {
            panic!("file list")
        };
        assert_eq!(files[0].bytes, b"%PDF-1.7 synthetic");
        assert_eq!(files[0].mime, "application/pdf");
        assert_eq!(all.calls, ["files"]);
        let mut image_and_text = Memory {
            files: Some(Vec::new()),
            image: Some(image),
            text: Some("text".into()),
            ..Memory::default()
        };
        let Content::Files(files) = read_from(&mut image_and_text).unwrap() else {
            panic!("image")
        };
        assert_eq!(files[0].name, "clipboard.png");
        assert!(files[0].bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(image_and_text.calls, ["files", "image"]);
        let mut text = Memory {
            text: Some("héllo".into()),
            ..Memory::default()
        };
        assert_eq!(read_from(&mut text).unwrap(), Content::Text("héllo".into()));
        assert_eq!(text.calls, ["files", "image", "text"]);
        assert_eq!(read_from(&mut Memory::default()).unwrap(), Content::Empty);
    }

    #[test]
    fn a_failing_format_probe_does_not_hide_a_later_available_format() {
        let mut image_only = Memory {
            image: Some(rgba(1, 1, vec![1, 2, 3, 4])),
            failing: vec!["files"],
            ..Memory::default()
        };
        let Content::Files(files) = read_from(&mut image_only).unwrap() else {
            panic!("image")
        };
        assert_eq!(files[0].name, "clipboard.png");
        assert_eq!(image_only.calls, ["files", "image"]);
        let mut text_only = Memory {
            text: Some("plain".into()),
            failing: vec!["files", "image"],
            ..Memory::default()
        };
        assert_eq!(
            read_from(&mut text_only).unwrap(),
            Content::Text("plain".into())
        );
        let mut nothing = Memory {
            failing: vec!["image"],
            ..Memory::default()
        };
        assert_eq!(
            read_from(&mut nothing).unwrap_err().to_string(),
            "incorrect type received from clipboard"
        );
    }

    #[test]
    fn pasted_files_share_one_aggregate_byte_budget_checked_before_reading() {
        let scratch = Scratch::new();
        let paths: Vec<PathBuf> = (0..4)
            .map(|index| {
                let path = scratch.0.join(format!("part{index}.pdf"));
                std::fs::File::create(&path)
                    .unwrap()
                    .set_len(MAX_ATTACHMENT_BYTES as u64)
                    .unwrap();
                path
            })
            .collect();
        let mut source = Memory {
            files: Some(paths.clone()),
            ..Memory::default()
        };
        let error = read_from(&mut source).unwrap_err();
        assert_eq!(refusal(&error), &Refusal::TotalTooLarge { count: 4 });
        assert_eq!(
            error.to_string(),
            "4 files exceed the 64 MiB total attachment limit"
        );
        let text = paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let error = from_text(text).unwrap_err();
        assert_eq!(refusal(&error), &Refusal::TotalTooLarge { count: 4 });
        let quoted = paths
            .iter()
            .map(|path| format!("\"{}\"", path.display()))
            .collect::<Vec<_>>()
            .join(" ");
        let error = from_text(quoted).unwrap_err();
        assert_eq!(refusal(&error), &Refusal::TotalTooLarge { count: 4 });
        let mut three = Memory {
            files: Some(paths[..3].to_vec()),
            ..Memory::default()
        };
        let Content::Files(files) = read_from(&mut three).unwrap() else {
            panic!("expected files");
        };
        assert_eq!(files.len(), 3);
        assert!(
            files
                .iter()
                .all(|file| file.bytes.len() == MAX_ATTACHMENT_BYTES)
        );
    }

    #[test]
    fn oversized_file_is_refused_instead_of_pasted_as_text() {
        let scratch = Scratch::new();
        let small = scratch.file("small.pdf", b"%PDF");
        let large = scratch.0.join("large.pdf");
        std::fs::File::create(&large)
            .unwrap()
            .set_len(MAX_ATTACHMENT_BYTES as u64 + 1)
            .unwrap();
        let mut source = Memory {
            files: Some(vec![small.clone(), large.clone()]),
            ..Memory::default()
        };
        let error = read_from(&mut source).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            refusal(&error),
            &Refusal::TooLarge {
                name: "large.pdf".into()
            }
        );
        assert_eq!(
            error.to_string(),
            "large.pdf exceeds the 20 MiB attachment limit"
        );
        let text = [small, large]
            .map(|path| path.to_string_lossy().into_owned())
            .join("\n");
        let error = from_text(text).unwrap_err();
        assert_eq!(
            refusal(&error),
            &Refusal::TooLarge {
                name: "large.pdf".into()
            }
        );
    }

    #[test]
    fn file_mime_comes_from_content_and_mislabeled_images_are_refused() {
        let scratch = Scratch::new();
        let cases: [(&str, &[u8], &str); 10] = [
            ("real.png", PNG, "image/png"),
            ("photo.JPEG", b"\xff\xd8\xff\xe0synthetic", "image/jpeg"),
            ("anim.gif", b"GIF89asynthetic", "image/gif"),
            ("still.webp", b"RIFF\x04\0\0\0WEBPVP8 ", "image/webp"),
            ("vector.svg", b"<svg/>", "image/svg+xml"),
            ("photo.avif", b"\0\0\0\x1cftypavif", "image/avif"),
            ("doc.pdf", b"%PDF-1.7", "application/pdf"),
            ("sheet.xls", b"synthetic", "application/vnd.ms-excel"),
            (
                "sheet.xlsx",
                b"PK\x03\x04",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            ("png-inside.pdf", PNG, "image/png"),
        ];
        let paths: Vec<_> = cases
            .iter()
            .map(|(name, bytes, _)| scratch.file(name, bytes))
            .collect();
        let mut source = Memory {
            files: Some(paths),
            ..Memory::default()
        };
        let Content::Files(files) = read_from(&mut source).unwrap() else {
            panic!("files")
        };
        assert_eq!(
            files
                .iter()
                .map(|file| (file.name.as_str(), file.bytes.as_slice(), file.mime))
                .collect::<Vec<_>>(),
            cases
        );
        let mislabeled: [(&str, &[u8], &str); 3] = [
            ("fake.png", b"not an image", "image/png"),
            ("swapped.jpg", PNG, "image/jpeg"),
            ("empty.webp", b"", "image/webp"),
        ];
        for (name, bytes, mime) in mislabeled {
            let path = scratch.file(name, bytes);
            let expected = Refusal::Mislabeled {
                name: name.into(),
                mime,
            };
            let error = from_text(path.to_string_lossy().into_owned()).unwrap_err();
            assert_eq!(refusal(&error), &expected);
            let mut source = Memory {
                files: Some(vec![path]),
                ..Memory::default()
            };
            assert_eq!(refusal(&read_from(&mut source).unwrap_err()), &expected);
        }
        let notes = scratch.file("notes.txt", b"plain");
        let mut source = Memory {
            files: Some(vec![notes.clone()]),
            image: Some(rgba(1, 1, vec![0; 4])),
            ..Memory::default()
        };
        assert_eq!(
            read_from(&mut source).unwrap(),
            Content::Text(notes.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn rgba_image_becomes_png_and_invalid_dimensions_are_refused() {
        let pixels = vec![255, 0, 0, 255, 0, 128, 255, 128];
        let mut source = Memory {
            image: Some(rgba(2, 1, pixels.clone())),
            ..Memory::default()
        };
        let Content::Files(files) = read_from(&mut source).unwrap() else {
            panic!("image attachment")
        };
        assert_eq!(files[0].mime, "image/png");
        let decoded =
            ::image::load_from_memory_with_format(&files[0].bytes, ::image::ImageFormat::Png)
                .unwrap()
                .to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 1));
        assert_eq!(decoded.into_raw(), pixels);
        for (width, height, bytes) in [
            (2, 2, vec![1, 2, 3, 4]),
            (0, 1, Vec::new()),
            (1, 0, Vec::new()),
            (MAX_IMAGE_SIDE + 1, 1, Vec::new()),
            (1, MAX_IMAGE_SIDE + 1, Vec::new()),
            (MAX_IMAGE_SIDE, 2049, Vec::new()),
            (usize::MAX, 2, Vec::new()),
        ] {
            let mut source = Memory {
                image: Some(rgba(width, height, bytes)),
                text: Some("fallback".into()),
                ..Memory::default()
            };
            let error = read_from(&mut source).unwrap_err();
            assert_eq!(refusal(&error), &Refusal::ImageDimensions { width, height });
        }
    }

    #[test]
    fn file_drop_accepts_quoted_paths_escaped_spaces_and_uri_lists() {
        let scratch = Scratch::new();
        let first = scratch.file("one file.pdf", b"first");
        let second = scratch.file("two (界).png", PNG);
        let a = first.display();
        let b = second.display();
        let expected = from_paths(&[first.clone(), second.clone()]).unwrap();
        for text in [
            format!("'{a}' \"{b}\" "),
            format!("{a}\r\n{b}"),
            format!(
                "{} {}",
                url::Url::from_file_path(&first).unwrap(),
                url::Url::from_file_path(&second).unwrap()
            ),
            #[cfg(unix)]
            format!(
                "{} {}",
                a.to_string().replace(' ', "\\ "),
                b.to_string()
                    .replace(' ', "\\ ")
                    .replace('(', "\\(")
                    .replace(')', "\\)")
            ),
        ] {
            assert_eq!(from_text(text).unwrap(), expected);
        }
    }

    #[test]
    fn file_drop_preserves_mixed_or_malformed_text_as_a_whole() {
        let scratch = Scratch::new();
        let path = scratch.file("one file.pdf", b"first");
        let a = path.display();
        let uri = url::Url::from_file_path(&path).unwrap();
        for text in [
            format!("\"{a}\" and notes"),
            format!("\"{a}\"\nmissing.png"),
            format!("'{a}\""),
            format!("'{a}"),
            format!("{uri} # notes"),
            format!("{uri}?query"),
            format!("{uri} https://example.test/file.pdf"),
        ] {
            assert_eq!(from_text(text.clone()).unwrap(), Content::Text(text));
        }
    }

    #[test]
    fn text_path_lists_become_ordered_files_and_crlf_is_normalized() {
        let scratch = Scratch::new();
        let first = scratch.file("one file.pdf", b"first");
        let second = scratch.file("two file.png", PNG);
        let input = [
            url::Url::from_file_path(&first).unwrap().to_string(),
            url::Url::from_file_path(&second).unwrap().to_string(),
        ]
        .join("\r\n");
        let Content::Files(files) = from_text(input).unwrap() else {
            panic!("file attachments")
        };
        assert_eq!(
            files
                .iter()
                .map(|file| (file.name.as_str(), file.bytes.as_slice()))
                .collect::<Vec<_>>(),
            [("one file.pdf", b"first".as_slice()), ("two file.png", PNG)]
        );
        let mut crlf = second.as_os_str().to_owned();
        crlf.push("\r");
        let mut source = Memory {
            files: Some(vec![first, crlf.into()]),
            ..Memory::default()
        };
        assert_eq!(read_from(&mut source).unwrap(), Content::Files(files));
        assert_eq!(
            from_text("héllo\r\n世界\rend".into()).unwrap(),
            Content::Text("héllo\n世界\nend".into())
        );
        let missing = scratch.0.join("missing.pdf").to_string_lossy().into_owned();
        assert_eq!(from_text(missing.clone()).unwrap(), Content::Text(missing));
        assert_eq!(from_text(String::new()).unwrap(), Content::Empty);
    }

    #[test]
    fn write_calls_terminal_and_platform_helpers_once() {
        let calls = RefCell::new(Vec::new());
        write_with(
            "selected",
            |text| {
                calls.borrow_mut().push(("terminal", text.to_owned()));
                Ok(())
            },
            |text| {
                calls.borrow_mut().push(("platform", text.to_owned()));
                Ok(())
            },
        )
        .unwrap();
        let expected = if cfg!(target_os = "macos") {
            vec![
                ("platform", "selected".to_owned()),
                ("terminal", "selected".to_owned()),
            ]
        } else {
            vec![
                ("terminal", "selected".to_owned()),
                ("platform", "selected".to_owned()),
            ]
        };
        assert_eq!(*calls.borrow(), expected);
    }

    #[test]
    fn native_first_copy_preserves_failures_and_remote_fallback() {
        let calls = RefCell::new(Vec::new());
        let error = write_native_first(
            "text",
            false,
            |_| {
                calls.borrow_mut().push("terminal");
                Ok(())
            },
            |_| {
                calls.borrow_mut().push("platform");
                Err(io::Error::other("native failure"))
            },
        )
        .unwrap_err();
        assert_eq!(*calls.borrow(), ["platform", "terminal"]);
        assert_eq!(error.to_string(), "native failure");
        assert!(
            write_native_first(
                "text",
                true,
                |_| Ok(()),
                |_| Err(io::Error::other("native failure"))
            )
            .is_ok()
        );
        assert!(
            write_native_first(
                "text",
                true,
                |_| Err(io::Error::other("terminal failure")),
                |_| Ok(())
            )
            .is_ok()
        );
        let error = write_native_first(
            "text",
            false,
            |_| Err(io::Error::other("terminal failure")),
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "terminal failure");
    }

    #[cfg(unix)]
    #[test]
    fn clipboard_helper_transfers_text_and_captures_failure() {
        let scratch = Scratch::new();
        let path = scratch.0.join("text");
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "cat > \"$1\"", "clipboard-test"]);
        command.arg(&path);
        let text = "héllo 世界\n{\\rtf1}\0";
        write_to_child(command, text).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), text.as_bytes());

        let mut command = std::process::Command::new("/bin/sh");
        command.args([
            "-c",
            "cat >/dev/null; printf '%s' 'native failure' >&2; exit 7",
        ]);
        let error = write_to_child(command, text).unwrap_err();
        assert_eq!(error.to_string(), "Clipboard helper failed: native failure");
    }

    #[test]
    fn write_propagates_terminal_and_platform_failures() {
        let called = std::cell::Cell::new(false);
        let result = write_with_mode(
            "synthetic",
            false,
            |_| Err(io::Error::other("terminal failed")),
            |_| {
                called.set(true);
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "terminal failed");
        assert!(!called.get());
        let result = write_with_mode(
            "synthetic",
            false,
            |_| Ok(()),
            |_| Err(io::Error::other("platform failed")),
        );
        assert_eq!(result.unwrap_err().to_string(), "platform failed");
    }

    #[test]
    fn write_succeeds_in_remote_or_headless_when_osc52_succeeds_and_platform_is_unavailable() {
        assert!(
            write_with_mode(
                "remote text",
                true,
                |_| Ok(()),
                |_| Err(io::Error::other("no display")),
            )
            .is_ok()
        );
        let both_failed = write_with_mode(
            "remote text",
            true,
            |_| Err(io::Error::other("osc52 failed")),
            |_| Err(io::Error::other("no display")),
        );
        assert_eq!(both_failed.unwrap_err().to_string(), "osc52 failed");
    }

    #[test]
    #[ignore = "reads and writes the real system clipboard"]
    fn system_clipboard_round_trips_text() {
        let previous = with_clipboard(|clipboard| clipboard.text()).unwrap();
        let text = "ycoding clipboard héllo 世界\nsecond line";
        let written = write_platform(text);
        let read = read();
        match previous {
            Some(previous) => write_platform(&previous).unwrap(),
            None => {
                with_clipboard(|clipboard| clipboard.clear().map_err(io::Error::other)).unwrap()
            }
        }
        written.unwrap();
        assert_eq!(read.unwrap(), Content::Text(text.into()));
    }

    #[compio::test]
    async fn upload_sends_ordered_chunks_and_returns_confirmed_file() {
        let file = File {
            name: "image.png".into(),
            mime: "image/png",
            bytes: vec![7; 42_001],
        };
        let calls = Rc::new(RefCell::new(Vec::new()));
        let result = upload_with(&[file], |request| {
            let calls = calls.clone();
            async move {
                let Domain::Object(request) = request else {
                    panic!("request");
                };
                let Domain::Object(payload) = &request[0].1 else {
                    panic!("payload");
                };
                let field = |name: &str| {
                    payload
                        .iter()
                        .find(|(key, _)| String::from_utf16_lossy(key) == name)
                        .map(|(_, value)| value)
                        .unwrap()
                };
                let Domain::Text(id) = field("uploadID") else {
                    panic!("uploadID");
                };
                let id = String::from_utf16(id).unwrap();
                let Domain::Number(index) = field("index") else {
                    panic!("index");
                };
                let Domain::Number(offset) = field("offset") else {
                    panic!("offset");
                };
                let Domain::Bool(last) = field("last") else {
                    panic!("last");
                };
                let Domain::Bytes(bytes) = field("data") else {
                    panic!("data");
                };
                calls
                    .borrow_mut()
                    .push((*index as usize, *offset as usize, *last, bytes.len()));
                Ok(if *last {
                    crate::wire::encode(serde_json::json!({"uri":format!("ycoding-upload://{id}")}))
                } else {
                    crate::wire::encode(
                        serde_json::json!({"received":*offset as usize + bytes.len()}),
                    )
                })
            }
        })
        .await
        .unwrap();
        assert_eq!(
            *calls.borrow(),
            vec![
                (0, 0, false, 21_000),
                (1, 21_000, false, 21_000),
                (2, 42_000, true, 1)
            ]
        );
        assert_eq!(result[0]["name"], "image.png");
        assert!(
            result[0]["uri"]
                .as_str()
                .unwrap()
                .starts_with("ycoding-upload://")
        );
    }

    #[compio::test]
    async fn upload_stops_before_the_next_chunk_after_a_wrong_cumulative_receipt() {
        let file = File {
            name: "image.png".into(),
            mime: "image/png",
            bytes: vec![7; 42_001],
        };
        let mut calls = 0;
        let error = upload_with(&[file], |_| {
            calls += 1;
            std::future::ready(Ok(crate::wire::encode(
                serde_json::json!({"received":21_000}),
            )))
        })
        .await
        .unwrap_err();
        assert_eq!(calls, 2);
        assert_eq!(
            error.to_string(),
            "Attachment upload chunk was not acknowledged"
        );
    }

    #[test]
    fn upload_error_distinguishes_connection_loss_from_request_failure() {
        use ycoding_client::Error;
        for error in [
            Error::Unsent,
            Error::Unknown,
            Error::Transport("test closed"),
        ] {
            assert_eq!(upload_error(error).kind(), io::ErrorKind::ConnectionAborted);
        }
        assert_eq!(
            upload_error(Error::Domain("malformed response")).kind(),
            io::ErrorKind::Other
        );
    }

    #[test]
    fn upload_error_reports_public_rejection_messages() {
        use ycoding_client::Error;
        for (name, message) in [
            (
                "ycoding.v5.Connector_Error",
                "Attachment exceeds the upload size limit",
            ),
            (
                "ycoding.v5.InvalidRequestError",
                "Invalid attachment upload chunk",
            ),
        ] {
            let error = Error::Server {
                type_name: name.into(),
                payload: crate::wire::encode(serde_json::json!({"message":message})),
            };
            let error = upload_error(error);
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(error.to_string(), message);
        }
        let error = Error::Server {
            type_name: "ycoding.v5.Connector_Error".into(),
            payload: crate::wire::encode(serde_json::json!({})),
        };
        let fallback = error.to_string();
        assert_eq!(upload_error(error).to_string(), fallback);
    }
}
