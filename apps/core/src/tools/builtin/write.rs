use super::filesystem::{Paths, object, path_text, string, utf8};
use crate::{
    platform::{
        diff::{format_patch, structured_patch},
        filesystem::mutation,
    },
    tools::{
        context::{Context, policy::LeafPolicy},
        registry::{Failure, Tool, ToolFuture},
    },
};
use std::sync::Arc;
use ycoding_ai::llm::{ToolDefinition, ToolOutput};
use ycoding_schema::{
    JsonValue, ObjectEncoder,
    llm::{ToolContent, ToolTextContent},
    parse_json,
};

const MAX_PATCHED_BYTES: usize = 2 * 1024 * 1024;

fn file_change(resource: &str, before: Option<&[u8]>, after: &str) -> Vec<JsonValue> {
    let previous = before.map(String::from_utf8_lossy).unwrap_or_default();
    let previous = previous.trim_start_matches('\u{feff}');
    let after = after.trim_start_matches('\u{feff}');
    if before.is_some() && previous == after {
        return Vec::new();
    }
    let patch = structured_patch(resource, resource, previous, after, None, None, 4);
    let count = |marker: char| {
        patch
            .hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .filter(|line| line.starts_with(marker))
            .count()
    };
    let additions = count('+');
    let deletions = count('-');
    let text = if previous.len().max(after.len()) > MAX_PATCHED_BYTES {
        String::new()
    } else {
        format_patch(&patch)
    };
    vec![
        ObjectEncoder::new()
            .field("file", resource)
            .field("patch", text.as_str())
            .field("additions", &(additions as f64))
            .field("deletions", &(deletions as f64))
            .field(
                "status",
                if before.is_some() {
                    "modified"
                } else {
                    "added"
                },
            )
            .finish(),
    ]
}

pub struct Write {
    pub paths: Arc<Paths>,
    pub files: Arc<mutation::Service>,
    pub policy: Arc<LeafPolicy>,
    pub lsp: Option<Arc<super::lsp::Hub>>,
}
impl Tool for Write {
    fn external_support(&self) -> crate::tools::registry::ExternalSupport {
        crate::tools::registry::ExternalSupport::Session
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        ToolDefinition { name: name.into(), description: "Write content to one file. Relative paths resolve within the active Location. Absolute paths inside the Location are accepted. Explicit external absolute paths require external_directory approval before edit approval.".into(), input_schema: parse_json(r#"{"type":"object","properties":{"path":{"type":"string","description":"File path to write. Relative paths resolve within the active Location. Absolute paths inside that Location are accepted; external absolute paths require external_directory approval."},"content":{"type":"string","description":"Content to write to the file"}},"required":["path","content"],"additionalProperties":false}"#).unwrap(), output_schema: Some(parse_json(r#"{"type":"object","properties":{"operation":{"type":"string","enum":["write"]},"target":{"type":"string"},"resource":{"type":"string"},"existed":{"type":"boolean"},"files":{"type":"array","items":{"type":"object","properties":{"file":{"type":"string"},"patch":{"type":"string"},"additions":{"type":"integer","minimum":0},"deletions":{"type":"integer","minimum":0},"status":{"type":"string","enum":["added","modified"]}},"required":["file","patch","additions","deletions","status"],"additionalProperties":false}}},"required":["operation","target","resource","existed","files"],"additionalProperties":false}"#).unwrap()), cache: None, metadata: None, native: None }
    }
    fn permission(&self) -> Option<&str> {
        Some("edit")
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let input = object(&input)?;
            let path = utf8(input, "path")?;
            let content = string(input, "content")?;
            let result = async {
                let paths = self.paths.clone();
                let path_for_resolve = path.clone();
                let target =
                    crate::exec::spawn_blocking(move || paths.resolve(&path_for_resolve, false))
                        .await
                        .map_err(|error| Failure::message(error.to_string()))?
                        .map_err(|error| Failure::message(error.to_string()))?;
                target.authorize_external(&self.policy, &context).await?;
                self.policy
                    .assert(
                        &context,
                        "edit",
                        vec![target.mutation.resource.clone().into()],
                        vec!["*".into()],
                        None,
                    )
                    .await?;
                let metadata = match ObjectEncoder::new().field("operation", "write").finish() {
                    JsonValue::Object(value) => value,
                    _ => unreachable!(),
                };
                let _reservation = self
                    .policy
                    .reserve(
                        &context,
                        "file_mutation",
                        vec![path_text(&target.mutation.canonical).into()],
                        Some(metadata),
                    )
                    .await?;
                let files = self.files.clone();
                let mutation_target = target.mutation.clone();
                let text = String::from_utf16_lossy(&content.code_units().collect::<Vec<_>>());
                crate::exec::spawn_blocking(move || {
                    let before = std::fs::read(&mutation_target.canonical).ok();
                    files
                        .write_text_preserving_bom(&mutation_target, &text)
                        .map(|written| {
                            let changed =
                                file_change(&mutation_target.resource, before.as_deref(), &text);
                            (written, changed)
                        })
                })
                .await
                .map_err(|error| Failure::message(error.to_string()))?
                .map_err(|error| Failure::message(error.to_string()))
            }
            .await
            .map_err(|error| match error {
                Failure::Cancelled | Failure::Defect(_) => error,
                _ => Failure::message(format!("Unable to write {path}")),
            })?;
            let (result, changed) = result;
            let text = format!(
                "{} file successfully: {}",
                if result.existed { "Wrote" } else { "Created" },
                result.resource
            );
            let mut output = ToolOutput {
                structured: ObjectEncoder::new()
                    .field("operation", "write")
                    .field("target", path_text(&result.target).as_str())
                    .field("resource", result.resource.as_str())
                    .field("existed", &result.existed)
                    .field("files", &changed)
                    .finish(),
                content: vec![ToolContent::Text(ToolTextContent { text: text.into() })],
            };
            super::lsp::append_feedback(
                &self.lsp,
                &context,
                vec![result.target.clone()],
                &mut output,
            )
            .await;
            Ok(output)
        })
    }
}
