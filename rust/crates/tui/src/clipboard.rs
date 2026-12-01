#[cfg(target_os = "macos")]
use std::process::Command;
use std::{io, path::Path};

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
    if !info.is_file() || info.len() > 20 * 1024 * 1024 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    Some(File {
        name: path.file_name()?.to_string_lossy().into_owned(),
        mime,
        bytes,
    })
}

#[cfg(unix)]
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

pub(crate) fn write_with(
    text: &str,
    terminal: impl FnOnce(&str) -> io::Result<()>,
    platform: impl FnOnce(&str) -> io::Result<()>,
) -> io::Result<()> {
    terminal(text)?;
    platform(text)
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
        tokio::time::timeout(
            crate::wire::READ_TIMEOUT,
            client.call(
                "session.attachment.upload",
                Scope::Session(session.to_owned()),
                request,
            ),
        )
        .await
        .map_err(|_| io::Error::other("Attachment upload timed out"))?
        .map_err(|error| io::Error::other(error.to_string()))
    })
    .await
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
        for (index, data) in file.bytes.chunks(21_000).enumerate() {
            let last = (index + 1) * 21_000 >= file.bytes.len();
            let payload = Domain::Object(vec![
                ("uploadID".encode_utf16().collect(), wire_string(&id)),
                (
                    "index".encode_utf16().collect(),
                    Domain::Number(index as f64),
                ),
                (
                    "offset".encode_utf16().collect(),
                    Domain::Number((index * 21_000) as f64),
                ),
                ("last".encode_utf16().collect(), Domain::Bool(last)),
                (
                    "data".encode_utf16().collect(),
                    Domain::Bytes(data.to_vec()),
                ),
            ]);
            let request = Domain::Object(vec![("payload".encode_utf16().collect(), payload)]);
            let response = call(request).await?;
            if last {
                let value = crate::wire::decode(response)?;
                uri = value["uri"].as_str().map(str::to_owned);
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

#[cfg(unix)]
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
        Err(arboard::Error::ContentNotAvailable) =>
        {
            #[cfg(target_os = "macos")]
            if let Some(image) = png_clipboard()? {
                return Ok(image);
            }
        }
        Err(error) => return Err(io::Error::other(error)),
    }
    match clipboard.get_text() {
        Ok(text) => Ok(from_text(text)),
        Err(arboard::Error::ContentNotAvailable) => Ok(Content::Empty),
        Err(error) => Err(io::Error::other(error)),
    }
}

#[cfg(target_os = "macos")]
fn png_clipboard() -> io::Result<Option<Content>> {
    let script = r#"ObjC.import('AppKit'); function run() { const data = $.NSPasteboard.generalPasteboard.dataForType($.NSPasteboardTypePNG); return data.isNil() ? '' : ObjC.unwrap(data.base64EncodedStringWithOptions(0)); }"#;
    let output = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", script])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other("Clipboard image read failed"));
    }
    let encoded = std::str::from_utf8(&output.stdout)
        .map_err(io::Error::other)?
        .trim();
    if encoded.is_empty() {
        return Ok(None);
    }
    let bytes = decode_base64(encoded)?;
    Ok(Some(Content::Files(vec![File {
        name: "clipboard.png".into(),
        mime: "image/png",
        bytes,
    }])))
}

#[cfg(unix)]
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
    if bytes.len() > 20 * 1024 * 1024 {
        return Err(io::Error::other("Clipboard image too large"));
    }
    Ok(Content::Files(vec![File {
        name: "clipboard.png".into(),
        mime: "image/png",
        bytes,
    }]))
}

#[cfg(all(target_os = "macos", test))]
pub(crate) fn read_macos(name: Option<&str>) -> io::Result<Content> {
    let script = r#"
ObjC.import('AppKit');
function run(argv) {
const board = argv.length ? $.NSPasteboard.pasteboardWithName(argv[0]) : $.NSPasteboard.generalPasteboard;
const only = $.NSDictionary.dictionaryWithObjectForKey($.NSNumber.numberWithBool(true), $.NSPasteboardURLReadingFileURLsOnlyKey);
const files = board.readObjectsForClassesOptions($.NSArray.arrayWithObject($.NSURL), only);
if (!files.isNil() && files.count > 0) {
  const urls = [];
  for (let i = 0; i < files.count; i++) urls.push(ObjC.unwrap(files.objectAtIndex(i).absoluteString));
  return JSON.stringify({text: urls.join('\n')});
} else {
  let png = board.dataForType($.NSPasteboardTypePNG);
  if (png.isNil()) {
    const images = board.readObjectsForClassesOptions($.NSArray.arrayWithObject($.NSImage), $.NSDictionary.dictionary);
    if (!images.isNil() && images.count > 0) {
      const bitmap = $.NSBitmapImageRep.imageRepWithData(images.objectAtIndex(0).TIFFRepresentation);
      if (!bitmap.isNil()) png = bitmap.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $.NSDictionary.dictionary);
    }
  }
  if (!png.isNil() && png.length > 0) return JSON.stringify({image: ObjC.unwrap(png.base64EncodedStringWithOptions(0))});
  else {
    const text = board.stringForType($.NSPasteboardTypeString);
    return JSON.stringify({text: text.isNil() ? '' : ObjC.unwrap(text)});
  }
}
}
"#;
    let mut command = Command::new("/usr/bin/osascript");
    command.args(["-l", "JavaScript", "-e", script]);
    if let Some(name) = name {
        command.arg(name);
    }
    let output = command.output()?;
    if !output.status.success() {
        return Err(io::Error::other("Clipboard read failed"));
    }
    parse_macos(&output.stdout)
}

#[cfg(test)]
pub(crate) fn parse_macos(output: &[u8]) -> io::Result<Content> {
    let value: serde_json::Value = serde_json::from_slice(output).map_err(io::Error::other)?;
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

#[cfg(any(target_os = "macos", test))]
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
            if output.len() > 20 * 1024 * 1024 {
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
        let directory = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
            .join(".local/share/ycoding/tasks")
            .join(format!(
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
    fn macos_named_pasteboard_reads_files_image_and_utf8_text() {
        let name = crate::session::new_id("ycoding-clipboard-test").unwrap();
        let directory = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
            .join(".local/share/ycoding/tasks")
            .join(&name);
        std::fs::create_dir_all(&directory).unwrap();
        let first = directory.join("one file.pdf");
        let second = directory.join("two file.pdf");
        std::fs::write(&first, b"one").unwrap();
        std::fs::write(&second, b"two").unwrap();
        let script = r#"
ObjC.import('AppKit');
function run(argv) {
  const board = $.NSPasteboard.pasteboardWithName(argv[0]);
  board.clearContents;
  if (argv[1] === 'files') {
    const urls = $.NSMutableArray.array;
    urls.addObject($.NSURL.fileURLWithPath(argv[2]));
    urls.addObject($.NSURL.fileURLWithPath(argv[3]));
    board.writeObjects(urls);
  } else if (argv[1] === 'image' || argv[1] === 'tiff') {
    const data = $.NSData.alloc.initWithBase64EncodedStringOptions('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==', 0);
    if (argv[1] === 'tiff') {
      const bitmap = $.NSBitmapImageRep.imageRepWithData(data);
      board.setDataForType(bitmap.representationUsingTypeProperties($.NSBitmapImageFileTypeTIFF, $.NSDictionary.dictionary), $.NSPasteboardTypeTIFF);
    } else board.setDataForType(data, $.NSPasteboardTypePNG);
  } else {
    board.setStringForType('héllo 世界', $.NSPasteboardTypeString);
  }
}
"#;
        let set = |kind: &str| {
            assert!(
                Command::new("/usr/bin/osascript")
                    .args(["-l", "JavaScript", "-e", script, &name, kind])
                    .arg(&first)
                    .arg(&second)
                    .status()
                    .unwrap()
                    .success()
            );
            read_macos(Some(&name)).unwrap()
        };
        let files = set("files");
        let image = set("image");
        let tiff = set("tiff");
        let text = set("text");
        write_macos("{\\rtf héllo 世界}", Some(&name)).unwrap();
        let copied = read_macos(Some(&name)).unwrap();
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
        let Content::Files(files) = files else {
            panic!("files")
        };
        assert_eq!(
            files
                .iter()
                .map(|file| file.bytes.as_slice())
                .collect::<Vec<_>>(),
            vec![b"one".as_slice(), b"two".as_slice()]
        );
        let Content::Files(image) = image else {
            panic!("image")
        };
        assert!(image[0].bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let Content::Files(tiff) = tiff else {
            panic!("tiff")
        };
        assert!(tiff[0].bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(text, Content::Text("héllo 世界".into()));
        assert_eq!(copied, Content::Text("{\\rtf héllo 世界}".into()));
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
    fn macos_text_copy_round_trips_unicode_on_named_pasteboard() {
        let name = crate::session::new_id("ycoding-clipboard-write-test").unwrap();
        let text = "Synthetic héllo 世界 😀\nsecond line";
        write_macos(text, Some(&name)).unwrap();
        let copied = read_macos(Some(&name)).unwrap();
        let cleanup = r#"ObjC.import('AppKit'); function run(argv) { $.NSPasteboard.pasteboardWithName(argv[0]).releaseGlobally; }"#;
        assert!(
            Command::new("/usr/bin/osascript")
                .args(["-l", "JavaScript", "-e", cleanup, &name])
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(copied, Content::Text(text.into()));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_text_copy_reports_child_failure_without_terminal_output() {
        const FLAG: &str = "YCODING_CLIPBOARD_CHILD_TEST";
        if std::env::var_os(FLAG).is_some() {
            let mut failure = Command::new("/bin/sh");
            failure.args([
                "-c",
                "printf clipboard_stdout_marker; printf clipboard_stderr_marker >&2; exit 7",
            ]);
            assert!(write_macos_process(failure, "synthetic").is_err());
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
        let result = write_with(
            "synthetic",
            |_| Err(io::Error::other("terminal failed")),
            |_| {
                called.set(true);
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "terminal failed");
        assert!(!called.get());
        let result = write_with(
            "synthetic",
            |_| Ok(()),
            |_| Err(io::Error::other("platform failed")),
        );
        assert_eq!(result.unwrap_err().to_string(), "platform failed");
    }

    #[tokio::test]
    async fn upload_sends_ordered_chunks_and_returns_confirmed_file() {
        let file = File {
            name: "image.png".into(),
            mime: "image/png",
            bytes: vec![7; 21_001],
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
                    crate::wire::encode(serde_json::json!({"received":bytes.len()}))
                })
            }
        })
        .await
        .unwrap();
        assert_eq!(
            *calls.borrow(),
            vec![(0, 0, false, 21_000), (1, 21_000, true, 1)]
        );
        assert_eq!(result[0]["name"], "image.png");
        assert!(
            result[0]["uri"]
                .as_str()
                .unwrap()
                .starts_with("ycoding-upload://")
        );
    }
}
