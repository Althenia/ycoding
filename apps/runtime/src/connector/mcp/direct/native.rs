use ycoding_core::{
    tools::external::{self, Principal, Request},
    ycoding_ai::llm::{ToolDefinition, ToolOutput},
    ycoding_schema::{DomainDecode, JsonObject, JsonValue, LosslessString, ObjectEncoder, session},
};

const CONTROLS: [(&str, &str); 4] = [
    ("session_rename", "Rename a root Session."),
    ("session_archive", "Archive a root Session."),
    ("session_unarchive", "Unarchive a root Session."),
    (
        "session_remove",
        "Remove a root Session and its managed children.",
    ),
];

pub(super) fn definitions() -> Vec<ToolDefinition> {
    CONTROLS
        .into_iter()
        .map(|(name, description)| ToolDefinition {
            name: name.into(),
            description: description.into(),
            input_schema: schema(name),
            output_schema: None,
            cache: None,
            metadata: None,
            native: None,
        })
        .collect()
}

pub(super) fn matches(name: &str) -> bool {
    CONTROLS.iter().any(|(candidate, _)| *candidate == name)
}

pub(super) fn validate(request: &Request) -> Result<(), ycoding_core::tools::registry::Failure> {
    let JsonValue::Object(fields) = &request.input else {
        return Err(failure("arguments must be an object"));
    };
    if fields
        .iter()
        .any(|(key, _)| !matches!(key.as_str(), Some("sessionID" | "requestID" | "input")))
    {
        return Err(failure("unknown argument"));
    }
    let id = session_id(&request.input)?;
    if request.target.as_ref() != Some(&id) {
        return Err(failure("sessionID does not match the admitted Session"));
    }
    request_id(&request.input)?;
    match request.name.as_str() {
        Some("session_rename") => {
            let Some(JsonValue::Object(input)) = field(&request.input, "input") else {
                return Err(failure("input must be an object"));
            };
            if input.len() != 1 {
                return Err(failure("input accepts only title"));
            }
            let Some(title) = input.get(&"title".into()).and_then(text) else {
                return Err(failure("input.title must be nonempty text"));
            };
            crate::session_create::session_title(title.into())
                .map_err(|_| failure("input.title is invalid"))?;
        }
        Some("session_archive" | "session_unarchive" | "session_remove") => {
            if field(&request.input, "input").is_some() {
                return Err(failure("input is not accepted"));
            }
        }
        _ => return Err(failure("Unknown direct control")),
    }
    Ok(())
}

pub(super) async fn invoke(principal: &Principal, request: &Request) -> external::Outcome {
    let id = match session_id(&request.input) {
        Ok(id) => id,
        Err(error) => return failed(error),
    };
    let lifecycle = match principal.lifecycle() {
        Ok(lifecycle) => lifecycle,
        Err(error) => return failed(error),
    };
    let outcome = match request.name.as_str() {
        Some("session_rename") => match field(&request.input, "input")
            .and_then(|input| field(input, "title"))
            .and_then(text)
        {
            Some(title) => lifecycle.rename(&id, title).await,
            None => return failed(failure("input.title must be nonempty text")),
        },
        Some("session_archive") => lifecycle.archive(&id).await,
        Some("session_unarchive") => lifecycle.unarchive(&id).await.map(|_| ()),
        Some("session_remove") => lifecycle.remove(&id).await,
        _ => return failed(failure("Unknown direct control")),
    };
    match outcome {
        Ok(()) => external::Outcome::Completed(ToolOutput {
            structured: ObjectEncoder::new().finish(),
            content: Vec::new(),
        }),
        Err(error) => lifecycle_failed(error),
    }
}

fn schema(name: &str) -> JsonValue {
    let mut properties = JsonObject::new();
    properties.insert("sessionID".into(), text_schema(128));
    properties.insert("requestID".into(), text_schema(256));
    let required = if name == "session_rename" {
        properties.insert("input".into(), rename_schema());
        vec!["sessionID", "requestID", "input"]
    } else {
        vec!["sessionID", "requestID"]
    };
    ObjectEncoder::new()
        .field("type", "object")
        .field("properties", &properties)
        .field(
            "required",
            &required
                .into_iter()
                .map(LosslessString::from)
                .collect::<Vec<_>>(),
        )
        .field("additionalProperties", &false)
        .finish()
}

fn rename_schema() -> JsonValue {
    let mut properties = JsonObject::new();
    properties.insert(
        "title".into(),
        text_schema(crate::session_create::TITLE_MAX_CHARS),
    );
    ObjectEncoder::new()
        .field("type", "object")
        .field("properties", &properties)
        .field("required", &vec![LosslessString::from("title")])
        .field("additionalProperties", &false)
        .finish()
}

fn text_schema(maximum: usize) -> JsonValue {
    ObjectEncoder::new()
        .field("type", "string")
        .field("minLength", &1.0)
        .field("maxLength", &(maximum as f64))
        .finish()
}

fn session_id(input: &JsonValue) -> Result<session::Id, ycoding_core::tools::registry::Failure> {
    let Some(value) = field(input, "sessionID") else {
        return Err(failure("missing sessionID"));
    };
    session::Id::decode(value).map_err(|_| failure("sessionID must name a Session"))
}

fn request_id(input: &JsonValue) -> Result<(), ycoding_core::tools::registry::Failure> {
    if field(input, "requestID")
        .and_then(text)
        .is_some_and(|id| !id.is_empty() && id.encode_utf16().count() <= 256)
    {
        return Ok(());
    }
    Err(failure("requestID must be nonempty text"))
}

fn field<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(&name.into()),
        _ => None,
    }
}

fn text(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::String(value) => value.as_str(),
        _ => None,
    }
}

fn failure(message: &str) -> ycoding_core::tools::registry::Failure {
    ycoding_core::tools::registry::Failure::message(message)
}

fn failed(error: ycoding_core::tools::registry::Failure) -> external::Outcome {
    external::Outcome::Failed(ycoding_core::ycoding_schema::session_error::Error {
        r#type: "tool.unavailable".into(),
        message: format!("{error:?}").into(),
    })
}

fn lifecycle_failed(error: ycoding_core::dots::access::Error) -> external::Outcome {
    let r#type = match error {
        ycoding_core::dots::access::Error::InvalidInput => "tool.invalid_arguments",
        ycoding_core::dots::access::Error::Conflict => "tool.conflict",
        ycoding_core::dots::access::Error::Unavailable => "tool.unavailable",
    };
    external::Outcome::Failed(ycoding_core::ycoding_schema::session_error::Error {
        r#type: r#type.into(),
        message: error.to_string().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rename(title: &str, request_id: &str) -> Request {
        let target = session::Id::new("ses_native_title").unwrap();
        Request {
            id: request_id.into(),
            target: Some(target.clone()),
            name: "session_rename".into(),
            input: ObjectEncoder::new()
                .field("sessionID", &target)
                .field("requestID", request_id)
                .field(
                    "input",
                    &ObjectEncoder::new().field("title", title).finish(),
                )
                .finish(),
        }
    }

    #[test]
    fn rename_validation_counts_unicode_characters_and_request_id_utf16_units() {
        assert!(validate(&rename(&"🦀".repeat(120), &"🦀".repeat(128))).is_ok());
        assert!(validate(&rename(&"🦀".repeat(121), "request")).is_err());
        assert!(validate(&rename("Title", &"🦀".repeat(129))).is_err());
    }
}
