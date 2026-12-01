use std::{io, path::Path, process::Command};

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
    let info = std::fs::metadata(&path).ok()?;
    if !info.is_file() || info.len() > 20 * 1024 * 1024 {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    Some(File {
        name: Path::new(&path).file_name()?.to_string_lossy().into_owned(),
        mime,
        bytes,
    })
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

#[cfg(unix)]
pub(crate) fn write_platform(text: &str) -> io::Result<()> {
    #[cfg(not(target_os = "macos"))]
    use std::io::Write;
    #[cfg(not(target_os = "macos"))]
    use std::process::Stdio;
    #[cfg(not(target_os = "macos"))]
    fn run(program: &str, args: &[&str], text: &str) -> io::Result<()> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Clipboard input unavailable"))?
            .write_all(text.as_bytes())?;
        if child.wait()?.success() {
            Ok(())
        } else {
            Err(io::Error::other("Clipboard helper failed"))
        }
    }
    #[cfg(target_os = "macos")]
    {
        write_macos(text, None)
    }
    #[cfg(not(target_os = "macos"))]
    {
        run("wl-copy", &[], text).or_else(|_| run("xclip", &["-selection", "clipboard"], text))
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn write_macos(text: &str, name: Option<&str>) -> io::Result<()> {
    use std::{io::Write, process::Stdio};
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
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("Clipboard input unavailable"))?
        .write_all(text.as_bytes())?;
    if child.wait()?.success() {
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

#[cfg(target_os = "linux")]
pub(crate) fn read() -> io::Result<Content> {
    fn get(kind: &str) -> Option<Vec<u8>> {
        let output = Command::new("wl-paste")
            .args(["-t", kind])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .or_else(|| {
                Command::new("xclip")
                    .args(["-selection", "clipboard", "-t", kind, "-o"])
                    .output()
                    .ok()
                    .filter(|output| output.status.success())
            })?;
        (!output.stdout.is_empty()).then_some(output.stdout)
    }
    if let Some(bytes) = get("text/uri-list") {
        let content = from_text(String::from_utf8_lossy(&bytes).into_owned());
        if matches!(content, Content::Files(_)) {
            return Ok(content);
        }
    }
    if let Some(bytes) = get("image/png") {
        return Ok(Content::Files(vec![File {
            name: "clipboard.png".into(),
            mime: "image/png",
            bytes,
        }]));
    }
    Ok(get("text/plain").map_or(Content::Empty, |bytes| {
        from_text(String::from_utf8_lossy(&bytes).into_owned())
    }))
}

#[cfg(target_os = "macos")]
pub(crate) fn read() -> io::Result<Content> {
    read_macos(None)
}

#[cfg(target_os = "macos")]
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

#[cfg(any(target_os = "macos", test))]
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

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub(crate) fn read() -> io::Result<Content> {
    Err(io::Error::other(
        "Clipboard is unavailable on this platform",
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
