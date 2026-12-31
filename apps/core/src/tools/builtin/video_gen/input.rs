use crate::{
    resources::attachment_store,
    tools::{builtin::filesystem, registry::Failure},
};
use serde_json::{Value, json};
use std::path::Path;
use ycoding_schema::{JsonObject, JsonValue};

#[derive(Clone)]
pub(super) struct Request {
    pub(super) operation: String,
    pub(super) job_id: Option<String>,
    pub(super) prompt: String,
    pub(super) route: String,
    pub(super) inputs: Vec<Input>,
    pub(super) settings: Value,
    pub(super) save_path: Option<String>,
}

#[derive(Clone)]
pub(super) struct Input {
    pub(super) role: String,
    pub(super) path: Option<String>,
    pub(super) attachment_uri: Option<String>,
    pub(super) job_id: Option<String>,
}

fn allow_only(fields: &JsonObject, allowed: &[&str]) -> Result<(), Failure> {
    if fields
        .iter()
        .any(|(key, _)| !key.as_str().is_some_and(|name| allowed.contains(&name)))
    {
        return Err(Failure::message(
            "Unsupported field for this video operation",
        ));
    }
    Ok(())
}

fn text<'a>(fields: &'a JsonObject, key: &str) -> Result<Option<&'a str>, Failure> {
    match fields.get(&key.into()) {
        None => Ok(None),
        Some(JsonValue::String(value)) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| Failure::message(format!("Expected valid UTF-8 for {key}"))),
        _ => Err(Failure::message(format!("Expected a string for {key}"))),
    }
}

fn local_path(value: &str) -> Result<String, Failure> {
    let path = Path::new(value);
    if value.trim().is_empty()
        || value.chars().any(char::is_control)
        || value.contains("://")
        || matches!(value.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..])
        || value.split(['/', '\\']).any(|part| part == "..")
        || matches!(value.rsplit(['/', '\\']).next(), Some("" | "."))
        || path.file_name().is_none()
        || (!path.is_absolute() && url::Url::parse(value).is_ok())
    {
        return Err(Failure::message(
            "Expected a local file path without traversal or a URL",
        ));
    }
    Ok(value.to_owned())
}

pub(super) fn job_id(value: &str) -> Result<String, Failure> {
    if !value.strip_prefix("vid_").is_some_and(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }) {
        return Err(Failure::message("Expected a video jobID from this Session"));
    }
    Ok(value.to_owned())
}

fn input(value: &JsonValue) -> Result<Input, Failure> {
    let fields = filesystem::object(value)?;
    allow_only(fields, &["role", "path", "attachmentURI", "jobID"])?;
    let role = text(fields, "role")?.ok_or_else(|| Failure::message("Missing video input role"))?;
    let path = text(fields, "path")?;
    let uri = text(fields, "attachmentURI")?;
    let job = text(fields, "jobID")?;
    match (path, uri, job) {
        (Some(_), None, None) => {}
        (None, Some(uri), None) if attachment_store::managed_digest(uri).is_some() => {}
        (None, None, Some(_)) if role == "source" => {}
        _ => {
            return Err(Failure::message(
                "Choose one local path or managed attachmentURI per input, or one jobID for a source video",
            ));
        }
    }
    Ok(Input {
        role: role.to_owned(),
        path: path.map(local_path).transpose()?,
        attachment_uri: uri.map(str::to_owned),
        job_id: job.map(job_id).transpose()?,
    })
}

fn inputs(operation: &str, fields: &JsonObject) -> Result<Vec<Input>, Failure> {
    let items = match fields.get(&"inputs".into()) {
        None => Vec::new(),
        Some(JsonValue::Array(values)) if values.len() <= 4 => {
            values.iter().map(input).collect::<Result<Vec<_>, _>>()?
        }
        _ => {
            return Err(Failure::message(
                "Expected an array of at most four video inputs",
            ));
        }
    };
    let references =
        |items: &[Input]| items.len() <= 3 && items.iter().all(|item| item.role == "reference");
    match (operation, items.as_slice()) {
        ("generate", []) => {}
        ("animate", [first]) if first.role == "first" => {}
        ("animate", [first, last]) if first.role == "first" && last.role == "last" => {}
        ("reference", [_, ..]) if references(&items) => {}
        ("edit" | "extend", [source, rest @ ..]) if source.role == "source" && references(rest) => {
        }
        _ => {
            return Err(Failure::message(match operation {
                "generate" => "Text generation accepts no media inputs",
                "animate" => "Animate needs a first frame, then optionally a last frame",
                "reference" => "Select one to three reference images",
                _ => "Select a source video first, then up to three reference images",
            }));
        }
    }
    Ok(items)
}

fn settings(operation: &str, fields: &JsonObject) -> Result<Value, Failure> {
    let model = text(fields, "model")?.unwrap_or("omni_flash_1_2");
    if !matches!(model, "omni_flash_1_2" | "veo_3_1_lite") {
        return Err(Failure::message("Unsupported video model"));
    }
    let aspect = text(fields, "aspectRatio")?.unwrap_or("16:9");
    if !matches!(aspect, "16:9" | "9:16") {
        return Err(Failure::message("Video aspectRatio must be 16:9 or 9:16"));
    }
    let resolution = text(fields, "resolution")?.unwrap_or("720p");
    if !matches!(resolution, "360p" | "720p") {
        return Err(Failure::message("Video resolution must be 360p or 720p"));
    }
    filesystem::optional_number(fields, "outputs", 1.0, 1.0)?;
    let veo = model == "veo_3_1_lite";
    if veo && matches!(operation, "edit" | "extend") {
        return Err(Failure::message(
            "Veo 3.1 Lite cannot edit or extend a video",
        ));
    }
    let duration = if operation == "extend" {
        if fields.get(&"duration".into()).is_some() {
            return Err(Failure::message(
                "Use extendBy instead of duration for extension",
            ));
        }
        filesystem::optional_number(fields, "extendBy", 3.0, 10.0)?
            .ok_or_else(|| Failure::message("Extension requires extendBy in seconds"))?
            as u8
    } else {
        if fields.get(&"extendBy".into()).is_some() {
            return Err(Failure::message("Only extend accepts extendBy"));
        }
        let default = if veo && operation == "reference" {
            8.0
        } else {
            6.0
        };
        filesystem::optional_number(fields, "duration", 3.0, 15.0)?.unwrap_or(default) as u8
    };
    if veo
        && (resolution != "720p"
            || !matches!(duration, 4 | 6 | 8)
            || operation == "reference" && duration != 8)
    {
        return Err(Failure::message(
            "Veo 3.1 Lite requires 720p and 4, 6 or 8 seconds; references require 8 seconds",
        ));
    }
    let mut settings = json!({
        "operation": operation, "model": model, "aspectRatio": aspect,
        "resolution": resolution, "duration": duration, "outputs": 1
    });
    if let Some(audio) = fields.get(&"audio".into()) {
        let JsonValue::Bool(enabled) = audio else {
            return Err(Failure::message("Video audio must be true or false"));
        };
        settings["audio"] = Value::Bool(*enabled);
    }
    Ok(settings)
}

pub(super) fn decode(value: &JsonValue) -> Result<Request, Failure> {
    let fields = filesystem::object(value)?;
    let operation =
        text(fields, "operation")?.ok_or_else(|| Failure::message("Missing video operation"))?;
    let save_path = text(fields, "savePath")?.map(local_path).transpose()?;
    match operation {
        "status" | "cancel" | "resume" | "save" => {
            allow_only(fields, &["operation", "jobID", "savePath"])?;
            if save_path.is_some() != (operation == "save") {
                return Err(Failure::message(
                    "Only save requires a savePath for an existing job",
                ));
            }
            let job =
                text(fields, "jobID")?.ok_or_else(|| Failure::message("Missing video jobID"))?;
            return Ok(Request {
                operation: operation.to_owned(),
                job_id: Some(job_id(job)?),
                prompt: String::new(),
                route: "auto".into(),
                inputs: Vec::new(),
                settings: Value::Null,
                save_path,
            });
        }
        "generate" | "animate" | "reference" | "edit" | "extend" => {}
        _ => return Err(Failure::message("Unsupported video operation")),
    }
    allow_only(
        fields,
        &[
            "operation",
            "prompt",
            "route",
            "inputs",
            "model",
            "duration",
            "extendBy",
            "aspectRatio",
            "resolution",
            "audio",
            "outputs",
            "savePath",
        ],
    )?;
    let route = match text(fields, "route")?.unwrap_or("auto") {
        value @ ("auto" | "flow") => value,
        "acp" => {
            return Err(Failure::message(
                "ACP video generation is unavailable: no verified native Antigravity operation. Nothing was submitted.",
            ));
        }
        _ => return Err(Failure::message("Unsupported video route")),
    };
    let raw = text(fields, "prompt")?.unwrap_or_default();
    let prompt = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if prompt.is_empty()
        || prompt.len() > 16 * 1024
        || raw
            .bytes()
            .any(|b| matches!(b, 0..=8 | 11..=12 | 14..=31 | 127))
    {
        return Err(Failure::message(
            "Expected a nonempty video prompt of at most 16 KiB without control characters",
        ));
    }
    Ok(Request {
        operation: operation.to_owned(),
        job_id: None,
        prompt: prompt.to_owned(),
        route: route.to_owned(),
        inputs: inputs(operation, fields)?,
        settings: settings(operation, fields)?,
        save_path,
    })
}
