use crate::{
    graphics::{
        decode::{self, Format, Limits},
        store::Image,
    },
    session::{App, new_id},
    wire::{self, field},
};
use serde_json::{Value, json};
use std::{io, io::Write, path::PathBuf};
use ycoding_client::{Client, Domain, Scope};

pub(crate) fn inline(
    text: &str,
    references: &[Value],
    files: &[crate::clipboard::File],
    mentions: &[Value],
) -> Option<Vec<Value>> {
    let units = text.encode_utf16().count()
        + references
            .iter()
            .map(|file| {
                file["uri"]
                    .as_str()
                    .unwrap_or_default()
                    .encode_utf16()
                    .count()
            })
            .sum::<usize>()
        + files
            .iter()
            .map(|file| 13 + file.mime.len() + 4 * file.bytes.len().div_ceil(3))
            .sum::<usize>();
    (units <= 24_000).then(|| {
        files.iter().zip(mentions).map(|(file, mention)| {
            json!({"uri":format!("data:{};base64,{}",file.mime,crate::terminal::base64(&file.bytes)),"name":file.name,"mention":mention})
        }).collect()
    })
}

pub(crate) fn list(messages: &[Value]) -> Vec<(String, String)> {
    messages
        .iter()
        .filter(|message| message["type"] == "user")
        .flat_map(|message| message["files"].as_array().into_iter().flatten())
        .filter_map(|file| {
            let digest = wire::field(&file["content"], "digest")?;
            Some((
                wire::field(file, "name").unwrap_or(digest).to_owned(),
                digest.to_owned(),
            ))
        })
        .collect()
}

pub(crate) const MANAGED: &str = "ycoding-attachment://sha256/";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Generated {
    pub session: String,
    pub message: String,
    pub name: String,
    pub digest: String,
    format: Format,
    bytes: u64,
    width: u32,
    height: u32,
}

impl Generated {
    pub(crate) fn mime(&self) -> &'static str {
        match self.format {
            Format::Jpeg => "image/jpeg",
            Format::Png => "image/png",
            Format::WebP => "image/webp",
            Format::Gif => "image/gif",
        }
    }

    pub(crate) fn current(&self, app: &App) -> bool {
        app.image_session() == Some(self.session.as_str())
            && app.transcript.find(&self.message).is_some_and(|message| {
                generated(&self.session, message).any(|image| image == *self)
            })
    }

    pub(crate) fn matches(&self, app: &App, image: &Image) -> bool {
        image.bytes().len() as u64 == self.bytes
            && app.pictures.info(image) == Some((self.format, self.width, self.height))
            && matches_digest(&image.key(), &self.digest)
    }
}

pub(crate) fn matches_digest(actual: &[u8], expected: &str) -> bool {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    expected.len() == 2 * actual.len()
        && actual
            .iter()
            .zip(expected.as_bytes().as_chunks::<2>().0)
            .all(|(&n, &pair)| pair == [HEX[usize::from(n >> 4)], HEX[usize::from(n & 15)]])
}

fn provider(value: &Value) -> Option<&'static str> {
    match field(value, "provider")? {
        "gpt_image" => Some("GPT Image"),
        "nano_banana" => Some("Nano Banana"),
        _ => None,
    }
}

fn receipt(state: &Value, session: &str, message: &str) -> Option<Generated> {
    let result = &state["structured"];
    let image = &result["image"];
    provider(image)?;
    let transparent = image["transparent"].as_bool()?;
    if result["error"] == true
        || field(&state["input"], "provider").is_some_and(|value| image["provider"] != value)
        || field(&state["input"], "operation").is_some_and(|value| image["operation"] != value)
        || result
            .get("export")
            .is_some_and(|state| !matches!(state.as_str(), Some("saved" | "failed")))
        || !matches!(field(image, "operation"), Some("generate" | "edit"))
    {
        return None;
    }
    let width = u32::try_from(image["width"].as_u64()?).ok()?;
    let height = u32::try_from(image["height"].as_u64()?).ok()?;
    decode::check(width, height, &Limits::DEFAULT).ok()?;
    let file = &image["file"];
    let name = field(file, "name")?;
    let (stem, extension) = name.rsplit_once('.')?;
    if !stem.starts_with(char::is_alphanumeric)
        || name.len() > 255
        || !stem
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.' | '(' | ')'))
    {
        return None;
    }
    let format = match (
        field(file, "mime")?,
        extension.to_ascii_lowercase().as_str(),
    ) {
        ("image/png", "png") => Format::Png,
        ("image/jpeg", "jpg" | "jpeg") if !transparent => Format::Jpeg,
        ("image/webp", "webp") => Format::WebP,
        _ => return None,
    };
    let content = &file["content"];
    let digest = field(content, "digest")?;
    let bytes = content["bytes"].as_u64()?;
    if content["type"] != "managed"
        || !(1..=Limits::DEFAULT.encoded).contains(&bytes)
        || digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        || field(image, "uri")?.strip_prefix(MANAGED)? != digest
        || field(content, "path")? != format!("attachments/sha256/{}/{digest}", &digest[..2])
    {
        return None;
    }
    Some(Generated {
        session: session.into(),
        message: message.into(),
        name: name.into(),
        digest: digest.into(),
        format,
        bytes,
        width,
        height,
    })
}

pub(crate) fn image_tool(part: &Value) -> bool {
    media_tool(part, "image_gen")
}

pub(crate) fn media_tool(part: &Value, tool: &str) -> bool {
    let state = &part["state"];
    part["name"] == tool
        || part["name"] == "execute"
            && (state["structured"]["toolCalls"]
                .as_array()
                .is_some_and(|calls| {
                    calls
                        .iter()
                        .any(|call| call["name"] == tool || call["tool"] == tool)
                })
                || [
                    field(&state["input"], "code"),
                    field(state, "input"),
                    field(state, "rawInput"),
                ]
                .into_iter()
                .flatten()
                .any(|code| {
                    code.contains(&format!("tools.{tool}"))
                        || code.contains(&format!("tools[\"{tool}\"]"))
                        || code.contains(&format!("tools['{tool}']"))
                        || tool == "image_gen" && code.contains(MANAGED)
                }))
}

pub(crate) fn image_route(state: &Value) -> Option<&'static str> {
    if state["status"] != "running" {
        return None;
    }
    match field(state["content"].as_array()?.first()?, "text")? {
        "Generating with GPT Image · ChatGPT subscription" => Some("GPT Image · ChatGPT"),
        "Generating with Nano Banana · Antigravity CLI subscription" => {
            Some("Nano Banana · Antigravity CLI")
        }
        _ => None,
    }
}

pub(crate) struct ImageCall<'a> {
    pub state: &'a Value,
    pub original: Option<Generated>,
    saved: bool,
}

impl ImageCall<'_> {
    pub(crate) fn failed(&self) -> bool {
        self.state["status"] == "completed" && self.original.is_none() && !self.saved
    }

    pub(crate) fn label(&self) -> String {
        if self.saved {
            return "Saved original".into();
        }
        let source = if self.original.is_some() {
            &self.state["structured"]["image"]
        } else {
            &self.state["input"]
        };
        if source["operation"] == "save" {
            return "Save original".into();
        }
        let provider = image_route(self.state)
            .or_else(|| provider(source))
            .unwrap_or("Image");
        let operation = match field(source, "operation") {
            Some("generate") => " · Generate",
            Some("edit") => " · Edit",
            _ => "",
        };
        format!("{provider}{operation}")
    }

    pub(crate) fn detail(&self) -> Option<String> {
        let result = &self.state["structured"];
        if let Some(image) = &self.original {
            let export = match field(result, "export") {
                Some("failed") => " · export failed",
                Some("saved") => " · exported",
                _ => "",
            };
            let alpha = if result["image"]["transparent"] == true {
                " · transparent"
            } else {
                ""
            };
            return Some(format!(
                "{} · {}×{}{}{}",
                image.name, image.width, image.height, export, alpha
            ));
        }
        match field(self.state, "status") {
            Some("completed") if self.failed() => Some("Original unavailable".into()),
            Some("error") if self.state["error"]["type"] != "aborted" => {
                let error = field(&self.state["error"], "message")
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .replace('_', " ");
                [
                    "quota",
                    "rate limit",
                    "authentication",
                    "subscription",
                    "native permission",
                    "native execution",
                    "permission",
                    "refusal",
                    "refused",
                    "denied",
                    "cancelled",
                    "interrupted",
                    "timed out",
                    "timeout",
                    "unavailable",
                    "invalid",
                    "unsupported",
                    "malformed",
                    "capability",
                    "protocol",
                    "artifact",
                    "cleanup",
                    "limit",
                ]
                .into_iter()
                .find(|category| error.contains(category))
                .map(|reason| match reason {
                    "timeout" | "timed out" | "interrupted" => {
                        format!("{reason} · check the Session before retrying")
                    }
                    _ => reason.to_owned(),
                })
            }
            _ => None,
        }
    }
}

pub(crate) fn media_calls<'a>(
    part: &'a Value,
    tool: &'static str,
) -> impl Iterator<Item = (&'a Value, bool)> {
    let state = &part["state"];
    let local = part["type"] == "tool" && field(part, "id").is_some() && part["executed"] == false;
    let direct = (part["name"] == tool).then_some((state, local));
    let nested = (part["name"] == "execute")
        .then(|| state["structured"]["toolCalls"].as_array())
        .flatten()
        .into_iter()
        .flatten()
        .filter(move |call| call["name"] == tool || call["tool"] == tool)
        .map(move |call| {
            let settled = local
                && matches!(
                    field(state, "status"),
                    Some("running" | "completed" | "error")
                )
                && call["name"] == tool
                && call["tool"] == tool
                && field(call, "id").is_some()
                && call["index"].as_u64().is_some()
                && call.get("executed").is_none_or(|value| value == false);
            (call, settled)
        });
    direct.into_iter().chain(nested)
}

pub(crate) fn image_calls<'a>(
    part: &'a Value,
    session: &'a str,
    message: &'a str,
) -> impl Iterator<Item = ImageCall<'a>> {
    media_calls(part, "image_gen").map(move |(state, local)| {
        let success = local
            && state["status"] == "completed"
            && state["error"].is_null()
            && state["structured"]["error"] != true;
        let saving = state["input"]["operation"] == "save";
        ImageCall {
            state,
            original: (success && !saving)
                .then(|| receipt(state, session, message))
                .flatten(),
            saved: success
                && saving
                && state["structured"]["export"] == "saved"
                && state["structured"]["image"].is_null(),
        }
    })
}

pub(crate) fn media_summary(part: &Value) -> Option<String> {
    let image = image_summary(part);
    let video = crate::video::summary(part);
    match (image, video) {
        (Some(image), Some(video)) => Some(format!("{image}\n{video}")),
        (image, video) => image.or(video),
    }
}

fn image_summary(part: &Value) -> Option<String> {
    if !image_tool(part) {
        return None;
    }
    let mut rows = Vec::new();
    if part["name"] == "execute" {
        rows.push(image_route(&part["state"]).map_or_else(
            || "Code Mode".into(),
            |route| format!("Code Mode · {route}"),
        ));
    }
    for call in image_calls(part, "", "") {
        let status = match field(call.state, "status") {
            Some("completed") if !call.failed() => "done",
            Some("error") if call.state["error"]["type"] == "aborted" => "cancelled",
            Some("error" | "completed") => "failed",
            Some("running") => "running",
            _ => "pending",
        };
        let mut row = format!("{} · {status}", call.label());
        if let Some(detail) = call.detail() {
            row.push_str(" · ");
            row.push_str(&detail);
        }
        rows.push(row);
    }
    Some(rows.join("\n"))
}

pub(crate) fn generated<'a>(
    session: &'a str,
    message: &'a Value,
) -> impl Iterator<Item = Generated> {
    let owned =
        message["type"] == "assistant" && message.get("sessionID").is_none_or(|id| id == session);
    message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |part| owned && image_tool(part))
        .flat_map(move |part| image_calls(part, session, field(message, "id").unwrap_or_default()))
        .filter_map(|call| call.original.filter(|image| !image.message.is_empty()))
}

fn asset(value: Domain, expected_digest: &str) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::other("Invalid attachment response");
    let Domain::Object(fields) = value else {
        return Err(invalid());
    };
    let mut metadata = None;
    let mut bytes = None;
    for (key, value) in fields {
        match String::from_utf16(&key).ok().as_deref() {
            Some("metadata") => metadata = Some(wire::decode(value)?),
            Some("bytes") => {
                if let Domain::Bytes(value) = value {
                    bytes = Some(value);
                }
            }
            _ => {}
        }
    }
    let bytes = bytes.ok_or_else(invalid)?;
    if metadata.and_then(|value| value["data"]["bytes"].as_u64()) != Some(bytes.len() as u64) {
        return Err(invalid());
    }
    let digest: String = ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if digest != expected_digest {
        return Err(io::Error::other(
            "Attachment content does not match its identifier",
        ));
    }
    Ok(bytes)
}

pub(crate) async fn read(client: &Client, session: &str, digest: &str) -> io::Result<Vec<u8>> {
    let request = wire::encode(json!({"params":{"sessionID":session,"digest":digest}}));
    let value = compio::time::timeout(
        wire::READ_TIMEOUT,
        client.call(
            "session.attachment.read",
            Scope::Session(session.into()),
            request,
        ),
    )
    .await
    .map_err(|_| io::Error::other("Attachment read timed out"))?
    .map_err(|error| io::Error::other(error.to_string()))?;
    asset(value, digest)
}

pub(crate) fn save(bytes: &[u8]) -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!("ycoding-{}", new_id("attachment")?));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    if let Err(error) = file.write_all(bytes) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_asset_checks_length_and_requested_digest() {
        let response = |size, bytes| {
            Domain::Object(vec![
                (
                    "metadata".encode_utf16().collect(),
                    wire::encode(json!({"data":{"mime":"image/png","bytes":size}})),
                ),
                ("bytes".encode_utf16().collect(), Domain::Bytes(bytes)),
            ])
        };
        let digest = "039058c6f2c0cb492c533b0a4d14ef77cc0f78abccced5287d84a1a2011cfb81";
        assert_eq!(
            asset(response(3, vec![1, 2, 3]), digest).unwrap(),
            vec![1, 2, 3]
        );
        assert!(asset(response(4, vec![1, 2, 3]), digest).is_err());
        assert!(asset(response(3, vec![1, 2, 4]), digest).is_err());
    }

    #[test]
    fn exported_attachment_is_private_and_contains_exact_bytes() {
        let path = save(&[0, 1, 2, 255]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), vec![0, 1, 2, 255]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        std::fs::remove_file(path).unwrap();
    }
}
