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
    let input = input.trim_matches(['\'', '"']);
    let path = if input.starts_with("file:") {
        url::Url::parse(input).ok()?.to_file_path().ok()?
    } else {
        input.into()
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
    use std::io::Write;
    use std::process::Stdio;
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
        run("pbcopy", &[], text)
    }
    #[cfg(not(target_os = "macos"))]
    {
        run("wl-copy", &[], text).or_else(|_| run("xclip", &["-selection", "clipboard"], text))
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
async fn upload_with<F, Fut>(files: &[File], mut call: F) -> io::Result<Vec<serde_json::Value>>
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
    let output = Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", r#"
ObjC.import('AppKit');
function run() {
const board = $.NSPasteboard.generalPasteboard;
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
"#]).output()?;
    if !output.status.success() {
        return Err(io::Error::other("Clipboard read failed"));
    }
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(io::Error::other)?;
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
