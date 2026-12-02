use crate::resources::discovery::{self, Error};
use std::{io, path::Path};
use ycoding_schema::JsonValue;

pub(crate) fn load(
    configuration: &Path,
    repository: Option<&Path>,
    name: &str,
) -> Result<String, Error> {
    load_at(configuration, repository, "prompts", name)
}

pub(crate) fn role(
    configuration: &Path,
    repository: Option<&Path>,
    name: &str,
) -> Result<String, Error> {
    load_at(configuration, repository, "agents/builtin", name)
}

fn load_at(
    configuration: &Path,
    repository: Option<&Path>,
    resource_dir: &str,
    name: &str,
) -> Result<String, Error> {
    for directory in std::iter::once(configuration).chain(repository) {
        let path = directory.join(resource_dir).join(name);
        if let Some(prompt) = discovery::read_text(&path)? {
            let invalid = |reason: &str| Error::Invalid(format!("{}: {reason}", path.display()));
            let parsed =
                discovery::markdown::parse(&prompt).map_err(|error| invalid(&error.to_string()))?;
            let fields = parsed
                .data
                .fields(&["id", "description"])
                .map_err(|error| invalid(&error.to_string()))?;
            if let Some(id) = fields.get(&"id".into())
                && !matches!(id, JsonValue::String(id) if id.as_str() == name.strip_suffix(".md"))
            {
                return Err(invalid("resource id must match its Markdown filename"));
            }
            if let Some(description) = fields.get(&"description".into())
                && !matches!(description, JsonValue::String(text) if !text.is_empty())
            {
                return Err(invalid("resource description must be a nonempty string"));
            }
            return Ok(parsed.content);
        }
    }
    Err(discovery::io(
        &configuration.join(resource_dir).join(name),
        io::Error::new(io::ErrorKind::NotFound, "required prompt is missing"),
    ))
}

pub const PROJECT: &str = include_str!("prompts/project.md");
pub const NOTICE: &str = include_str!("prompts/notice.md");
pub const MAIN: &str = include_str!("prompts/main.md");
pub const CHILD: &str = include_str!("prompts/child.md");
pub const STANDALONE: &str = include_str!("prompts/standalone.md");
pub const COMPACTION: &str = include_str!("agents/compaction.md");
pub const TITLE: &str = include_str!("agents/title.md");
pub const PROMPT: &str = include_str!("agents/prompt.md");
pub const PREDICTION: &str = include_str!("agents/prediction.md");
pub const GOAL: &str = include_str!("agents/goal.md");
pub const DECISION: &str = include_str!("agents/decision.md");
pub const YOLO_PERMISSION: &str = include_str!("agents/yolo-permission.md");
pub const YOLO_GUARDRAIL: &str = include_str!("agents/yolo-guardrail.md");
pub const YOLO_ANSWER: &str = include_str!("agents/yolo-answer.md");
pub const BTW: &str = include_str!("agents/btw.md");
pub const SUMMARY: &str = include_str!("agents/summary.md");

pub(crate) const SEEDS: &[(&str, &str)] = &[
    ("project.md", PROJECT),
    ("notice.md", NOTICE),
    ("main.md", MAIN),
    ("child.md", CHILD),
    ("standalone.md", STANDALONE),
];

pub(crate) const ROLE_SEEDS: &[(&str, &str)] = &[
    ("compaction.md", COMPACTION),
    ("title.md", TITLE),
    ("prompt.md", PROMPT),
    ("prediction.md", PREDICTION),
    ("goal.md", GOAL),
    ("decision.md", DECISION),
    ("yolo-permission.md", YOLO_PERMISSION),
    ("yolo-guardrail.md", YOLO_GUARDRAIL),
    ("yolo-answer.md", YOLO_ANSWER),
    ("btw.md", BTW),
    ("summary.md", SUMMARY),
    ("GSD.md", include_str!("agents/GSD.md")),
    ("architech.md", include_str!("agents/architech.md")),
    ("god.md", include_str!("agents/god.md")),
    ("yangi.md", include_str!("agents/yangi.md")),
    ("occam.md", include_str!("agents/occam.md")),
    ("omoikane.md", include_str!("agents/omoikane.md")),
    ("wittgenstein.md", include_str!("agents/wittgenstein.md")),
    ("zeus.md", include_str!("agents/zeus.md")),
];
