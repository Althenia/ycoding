#[cfg(target_os = "macos")]
use std::process::Command;
use std::{io, path::Path};

const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;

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

pub(crate) fn from_text(text: String) -> Content {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let paths: Vec<_> = normalized
        .trim()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let files: Option<Vec<File>> = paths.iter().map(|path| read_file(path)).collect();
    match files {
        Some(files) if !files.is_empty() => Content::Files(files),
        _ if normalized.is_empty() => Content::Empty,
        _ => Content::Text(normalized),
    }
}

fn read_file(input: &str) -> Option<File> {
    let literal = Path::new(input);
    let input = input.trim_matches(['\'', '"']);
    let path = if input.starts_with("file:") {
        url::Url::parse(input).ok()?.to_file_path().ok()?
    } else if literal.exists() {
        literal.to_path_buf()
    } else if cfg!(windows) || Path::new(input).exists() {
        input.into()
    } else {
        let mut unescaped = String::new();
        let mut chars = input.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\'
                && chars.peek().is_some_and(|next| {
                    next.is_ascii_whitespace() || "\\'\"$`!#&()[]{};*?<>|~".contains(*next)
                })
            {
                unescaped.push(chars.next().unwrap());
            } else {
                unescaped.push(ch);
            }
        }
        unescaped.into()
    };
    read_path(&path)
}

fn read_path(path: &Path) -> Option<File> {
    let mime = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => return None,
    };
    let info = std::fs::metadata(path).ok()?;
    if !info.is_file() || info.len() > MAX_ATTACHMENT_BYTES as u64 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(File {
        name: path.file_name()?.to_string_lossy().into_owned(),
        mime,
        bytes,
    })
}

#[cfg(all(unix, any(not(target_os = "macos"), test)))]
fn files_from_paths(paths: &[std::path::PathBuf]) -> Option<Content> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let files: Option<Vec<_>> = paths
        .iter()
        .map(|path| {
            read_path(path).or_else(|| {
                let bytes = path.as_os_str().as_bytes().strip_suffix(b"\r")?;
                read_path(Path::new(&std::ffi::OsString::from_vec(bytes.to_vec())))
            })
        })
        .collect();
    files.filter(|files| !files.is_empty()).map(Content::Files)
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
    write_with_mode(text, is_remote_or_headless_env(), terminal, platform)
}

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

#[cfg(all(unix, not(target_os = "macos")))]
thread_local! {
    static COPY_CLIPBOARD: std::cell::RefCell<Option<arboard::Clipboard>> = const { std::cell::RefCell::new(None) };
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn write_platform(text: &str) -> io::Result<()> {
    COPY_CLIPBOARD.with(|slot| {
        let mut slot = slot.try_borrow_mut().map_err(io::Error::other)?;
        if slot.is_none() {
            *slot = Some(arboard::Clipboard::new().map_err(io::Error::other)?);
        }
        slot.as_mut()
            .ok_or_else(|| io::Error::other("Clipboard unavailable"))?
            .set_text(text)
            .map_err(io::Error::other)
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn write_platform(text: &str) -> io::Result<()> {
    write_macos(text, None)
}

#[cfg(target_os = "macos")]
pub(crate) fn write_macos(text: &str, name: Option<&str>) -> io::Result<()> {
    let script = r#"
ObjC.import('AppKit');
function run(argv) {
  const board = argv.length ? $.NSPasteboard.pasteboardWithName(argv[0]) : $.NSPasteboard.generalPasteboard;
  const data = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;
  const text = $.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding);
  if (text.isNil()) throw new Error('Invalid UTF-8');
  board.clearContents;
  if (!board.setStringForType(text, $.NSPasteboardTypeString)) throw new Error('Clipboard write failed');
}
"#;
    let mut command = Command::new("/usr/bin/osascript");
    command.args(["-l", "JavaScript", "-e", script]);
    if let Some(name) = name {
        command.arg(name);
    }
    write_macos_process(command, text)
}

#[cfg(target_os = "macos")]
fn write_macos_process(mut command: Command, text: &str) -> io::Result<()> {
    use std::{io::Write, process::Stdio};
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("Clipboard input unavailable"))
        .and_then(|mut input| input.write_all(text.as_bytes()));
    let status = child.wait();
    written?;
    if status?.success() {
        Ok(())
    } else {
        Err(io::Error::other("Clipboard write failed"))
    }
}

#[cfg(unix)]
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

#[cfg(unix)]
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
        return io::Error::other(message.to_owned());
    }
    io::Error::other(error)
}

#[cfg(unix)]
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

#[cfg(unix)]
fn wire_string(value: &str) -> ycoding_client::Domain {
    ycoding_client::Domain::Text(value.encode_utf16().collect())
}

#[cfg(target_os = "macos")]
pub(crate) fn read() -> io::Result<Content> {
    read_macos(None)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn read() -> io::Result<Content> {
    let mut clipboard = arboard::Clipboard::new().map_err(io::Error::other)?;
    match clipboard.get().file_list() {
        Ok(paths) => {
            if let Some(files) = files_from_paths(&paths) {
                return Ok(files);
            }
        }
        Err(arboard::Error::ContentNotAvailable) => {}
        Err(error) => return Err(io::Error::other(error)),
    }
    match clipboard.get_image() {
        Ok(image) => return image_file(image),
        Err(arboard::Error::ContentNotAvailable) => {}
        Err(error) => return Err(io::Error::other(error)),
    }
    match clipboard.get_text() {
        Ok(text) => Ok(from_text(text)),
        Err(arboard::Error::ContentNotAvailable) => Ok(Content::Empty),
        Err(error) => Err(io::Error::other(error)),
    }
}

#[cfg(all(unix, any(not(target_os = "macos"), test)))]
fn image_file(image: arboard::ImageData<'_>) -> io::Result<Content> {
    let width = u32::try_from(image.width).map_err(io::Error::other)?;
    let height = u32::try_from(image.height).map_err(io::Error::other)?;
    let expected = image
        .width
        .checked_mul(image.height)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| io::Error::other("Invalid clipboard image dimensions"))?;
    if width == 0 || height == 0 || expected != image.bytes.len() {
        return Err(io::Error::other("Invalid clipboard image dimensions"));
    }
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(io::Error::other)?;
        writer
            .write_image_data(&image.bytes)
            .map_err(io::Error::other)?;
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(io::Error::other("Clipboard image too large"));
    }
    Ok(Content::Files(vec![File {
        name: "clipboard.png".into(),
        mime: "image/png",
        bytes,
    }]))
}

#[cfg(target_os = "macos")]
pub(crate) fn read_macos(name: Option<&str>) -> io::Result<Content> {
    let script = r#"
ObjC.import('AppKit');
function run(argv) {
  const board = argv.length > 1 ? $.NSPasteboard.pasteboardWithName(argv[1]) : $.NSPasteboard.generalPasteboard;
  const only = $.NSDictionary.dictionaryWithObjectForKey($.NSNumber.numberWithBool(true), $.NSPasteboardURLReadingFileURLsOnlyKey);
  const files = board.readObjectsForClassesOptions($.NSArray.arrayWithObject($.NSURL), only);
  if (!files.isNil() && files.count > 0) {
    const urls = [];
    for (let i = 0; i < files.count; i++) urls.push(ObjC.unwrap(files.objectAtIndex(i).absoluteString));
    return JSON.stringify({text: urls.join('\n')});
  }
  let png = board.dataForType($.NSPasteboardTypePNG);
  if (png.isNil() || Number(png.length) === 0) {
    const types = board.types;
    const imageTypes = $.NSImage.imageTypes;
    for (let i = 0; !types.isNil() && i < types.count; i++) {
      const type = types.objectAtIndex(i);
      if (!imageTypes.containsObject(type)) continue;
      const data = board.dataForType(type);
      if (data.isNil() || Number(data.length) === 0) continue;
      const image = $.NSImage.alloc.initWithData(data);
      if (image.isNil()) continue;
      const tiff = image.TIFFRepresentation;
      if (tiff.isNil()) continue;
      const bitmap = $.NSBitmapImageRep.imageRepWithData(tiff);
      if (!bitmap.isNil()) png = bitmap.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $.NSDictionary.dictionary);
      if (!png.isNil() && png.length > 0) break;
    }
  }
  if (!png.isNil() && png.length > 0) {
    if (png.length > Number(argv[0])) return JSON.stringify({imageTooLarge: true});
    return JSON.stringify({image: ObjC.unwrap(png.base64EncodedStringWithOptions(0))});
  }
  const text = board.stringForType($.NSPasteboardTypeString);
  return JSON.stringify({text: text.isNil() ? '' : ObjC.unwrap(text)});
}
"#;
    let mut command = Command::new("/usr/bin/osascript");
    command
        .args(["-l", "JavaScript", "-e", script])
        .arg(MAX_ATTACHMENT_BYTES.to_string());
    if let Some(name) = name {
        command.arg(name);
    }
    let output = command.output()?;
    if !output.status.success() {
        return Err(io::Error::other("Clipboard read failed"));
    }
    parse_macos(&output.stdout)
}

#[cfg(target_os = "macos")]
pub(crate) fn parse_macos(output: &[u8]) -> io::Result<Content> {
    let value: serde_json::Value = serde_json::from_slice(output).map_err(io::Error::other)?;
    if value["imageTooLarge"] == true {
        return Err(io::Error::other("Clipboard image too large"));
    }
    if let Some(encoded) = value["image"].as_str() {
        let bytes = decode_base64(encoded)?;
        return Ok(Content::Files(vec![File {
            name: "clipboard.png".into(),
            mime: "image/png",
            bytes,
        }]));
    }
    Ok(from_text(
        value["text"].as_str().unwrap_or_default().to_owned(),
    ))
}

#[cfg(target_os = "macos")]
fn decode_base64(input: &str) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut bits = 0u32;
    let mut count = 0;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ => return Err(io::Error::other("Invalid clipboard image")),
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            output.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
            if output.len() > MAX_ATTACHMENT_BYTES {
                return Err(io::Error::other("Clipboard image too large"));
            }
        }
    }
    Ok(output)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};
    use ycoding_client::Domain;

    #[test]
    fn rgba_image_becomes_png_attachment_and_invalid_dimensions_fail() {
        let image = arboard::ImageData {
            width: 2,
            height: 1,
            bytes: std::borrow::Cow::Borrowed(&[255, 0, 0, 255, 0, 128, 255, 128]),
        };
        let Content::Files(files) = image_file(image).unwrap() else {
            panic!("image attachment")
        };
        assert_eq!(files[0].mime, "image/png");
        let decoder = png::Decoder::new(files[0].bytes.as_slice());
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (2, 1));
        assert_eq!(
            &pixels[..info.buffer_size()],
            &[255, 0, 0, 255, 0, 128, 255, 128]
        );
        let invalid = arboard::ImageData {
            width: 2,
            height: 2,
            bytes: std::borrow::Cow::Borrowed(&[1, 2, 3, 4]),
        };
        assert!(image_file(invalid).is_err());
    }

    #[test]
    fn multiple_file_urls_become_ordered_attachments_and_text_is_preserved() {
        let directory = std::env::temp_dir().join(format!(
            "clipboard-files-{}",
            crate::launch::random_hex().unwrap()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let first = directory.join("one file.pdf");
        let second = directory.join("two file.png");
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"second").unwrap();
        let input = [
            url::Url::from_file_path(&first).unwrap().to_string(),
            url::Url::from_file_path(&second).unwrap().to_string(),
        ]
        .join("\r\n");
        let content = from_text(input);
        let mut crlf_path = second.as_os_str().to_owned();
        crlf_path.push("\r");
        let native = files_from_paths(&[first.clone(), crlf_path.into()]).unwrap();
        std::fs::remove_file(first).unwrap();
        std::fs::remove_file(second).unwrap();
        std::fs::remove_dir(directory).unwrap();
        let Content::Files(files) = content else {
            panic!("file attachments")
        };
        assert_eq!(
            files
                .iter()
                .map(|file| file.bytes.as_slice())
                .collect::<Vec<_>>(),
            [b"first".as_slice(), b"second".as_slice()]
        );
        assert_eq!(native, Content::Files(files));
        assert_eq!(
            from_text("héllo\r\n世界".into()),
            Content::Text("héllo\n世界".into())
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_named_pasteboard_prefers_files_exact_png_converted_image_and_text() {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";
        let name = crate::session::new_id("ycoding-clipboard-test").unwrap();
        let directory = std::env::temp_dir().join(&name);
        std::fs::create_dir_all(&directory).unwrap();
        let first = directory.join("one file.pdf");
        let second = directory.join("two file.pdf");
        std::fs::write(&first, b"one").unwrap();
        std::fs::write(&second, b"two").unwrap();
        let script = r#"
ObjC.import('AppKit');
function run(argv) {
  const board = $.NSPasteboard.pasteboardWithName(argv[0]);
  const kind = argv[1];
  const png = $.NSData.alloc.initWithBase64EncodedStringOptions(argv[4], 0);
  board.clearContents;
  if (kind === 'files') {
    const urls = $.NSMutableArray.array;
    urls.addObject($.NSURL.fileURLWithPath(argv[2]));
    urls.addObject($.NSURL.fileURLWithPath(argv[3]));
    if (!board.writeObjects(urls)) throw Error('Could not write fixture URLs');
  }
  if (kind === 'files' || kind === 'png') {
    if (!board.setDataForType(png, $.NSPasteboardTypePNG)) throw Error('Could not write fixture PNG');
  }
  if (kind === 'oversized') {
    const large = $.NSMutableData.dataWithLength(Number(argv[5]) + 1);
    if (!board.setDataForType(large, $.NSPasteboardTypePNG)) throw Error('Could not write oversized PNG fixture');
  }
  if (kind === 'png' || kind === 'text') {
    const malformed = $('not a TIFF').dataUsingEncoding($.NSUTF8StringEncoding);
    if (!board.setDataForType(malformed, $.NSPasteboardTypeTIFF)) throw Error('Could not write malformed TIFF fixture');
  }
  if (kind === 'tiff') {
    const bitmap = $.NSBitmapImageRep.imageRepWithData(png);
    if (!board.setDataForType($.NSData.data, $.NSPasteboardTypePNG) ||
        !board.setDataForType(bitmap.representationUsingTypeProperties($.NSBitmapImageFileTypeTIFF, $.NSDictionary.dictionary), $.NSPasteboardTypeTIFF)) {
      throw Error('Could not write TIFF fixture with empty PNG flavor');
    }
  }
  if (!board.setStringForType('héllo 世界', $.NSPasteboardTypeString)) throw Error('Could not write fixture text');
}
"#;
        let set = |kind: &str| -> io::Result<Content> {
            let output = Command::new("/usr/bin/osascript")
                .args(["-l", "JavaScript", "-e", script, &name, kind])
                .arg(&first)
                .arg(&second)
                .arg(PNG)
                .arg(MAX_ATTACHMENT_BYTES.to_string())
                .output()?;
            if !output.status.success() {
                return Err(io::Error::other(
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                ));
            }
            read_macos(Some(&name))
        };
        let [files, image, tiff, text, oversized] =
            ["files", "png", "tiff", "text", "oversized"].map(set);
        let cleanup = r#"ObjC.import('AppKit'); function run(argv) { $.NSPasteboard.pasteboardWithName(argv[0]).releaseGlobally; }"#;
        assert!(
            Command::new("/usr/bin/osascript")
                .args(["-l", "JavaScript", "-e", cleanup, &name])
                .status()
                .unwrap()
                .success()
        );
        std::fs::remove_file(first).unwrap();
        std::fs::remove_file(second).unwrap();
        std::fs::remove_dir(directory).unwrap();
        let Content::Files(files) = files.unwrap() else {
            panic!("files")
        };
        assert_eq!(
            files
                .iter()
                .map(|file| file.bytes.as_slice())
                .collect::<Vec<_>>(),
            vec![b"one".as_slice(), b"two".as_slice()]
        );
        let Content::Files(image) = image.unwrap() else {
            panic!("image")
        };
        assert_eq!(image[0].bytes, decode_base64(PNG).unwrap());
        let Content::Files(tiff) = tiff.unwrap() else {
            panic!("expected a converted image despite the empty PNG flavor")
        };
        assert!(tiff[0].bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(text.unwrap(), Content::Text("héllo 世界".into()));
        assert_eq!(
            oversized.unwrap_err().to_string(),
            "Clipboard image too large"
        );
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
        assert_eq!(
            *calls.borrow(),
            vec![
                ("terminal", "selected".to_owned()),
                ("platform", "selected".to_owned())
            ]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_text_copy_round_trips_plain_text_on_named_pasteboard() {
        let name = crate::session::new_id("ycoding-clipboard-write-test").unwrap();
        let texts = ["{\\rtf héllo 世界 😀}\nsecond line\n", ""];
        let read = r#"
ObjC.import('AppKit');
function run(argv) {
  const board = $.NSPasteboard.pasteboardWithName(argv[0]);
  const text = board.stringForType($.NSPasteboardTypeString);
  return JSON.stringify(text.isNil() ? null : ObjC.unwrap(text));
}
"#;
        let copied = texts.map(|text| {
            write_macos(text, Some(&name))?;
            let output = Command::new("/usr/bin/osascript")
                .args(["-l", "JavaScript", "-e", read, &name])
                .output()?;
            if !output.status.success() {
                return Err(io::Error::other(
                    String::from_utf8_lossy(&output.stderr).into_owned(),
                ));
            }
            serde_json::from_slice::<String>(&output.stdout).map_err(io::Error::other)
        });
        let cleanup = r#"ObjC.import('AppKit'); function run(argv) { $.NSPasteboard.pasteboardWithName(argv[0]).releaseGlobally; }"#;
        assert!(
            Command::new("/usr/bin/osascript")
                .args(["-l", "JavaScript", "-e", cleanup, &name])
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(copied.map(Result::unwrap), texts);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_text_copy_reports_child_failure_without_terminal_output() {
        const FLAG: &str = "YCODING_CLIPBOARD_CHILD_TEST";
        if std::env::var_os(FLAG).is_some() {
            let mut failure = Command::new("/bin/sh");
            failure.args([
                "-c",
                "cat >/dev/null; printf clipboard_stdout_marker; printf clipboard_stderr_marker >&2; exit 7",
            ]);
            assert_eq!(
                write_macos_process(failure, "synthetic")
                    .unwrap_err()
                    .to_string(),
                "Clipboard write failed"
            );
            let mut success = Command::new("/bin/sh");
            success.args(["-c", "cat >/dev/null; exit 0"]);
            assert!(write_macos_process(success, "héllo 世界\n😀").is_ok());
            return;
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "clipboard::tests::macos_text_copy_reports_child_failure_without_terminal_output",
                "--nocapture",
            ])
            .env(FLAG, "1")
            .output()
            .unwrap();
        assert!(output.status.success());
        for bytes in [&output.stdout, &output.stderr] {
            let output = String::from_utf8_lossy(bytes);
            assert!(!output.contains("clipboard_stdout_marker"));
            assert!(!output.contains("clipboard_stderr_marker"));
        }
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
            assert_eq!(error.kind(), io::ErrorKind::Other);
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
