use crate::resources::discovery::{self, Error};
use std::{io, path::Path};

pub(crate) fn load(
    configuration: &Path,
    repository: Option<&Path>,
    name: &str,
) -> Result<String, Error> {
    for directory in std::iter::once(configuration).chain(repository) {
        if let Some(prompt) = discovery::read_text(&directory.join("prompts").join(name))? {
            return Ok(prompt);
        }
    }
    Err(discovery::io(
        &configuration.join("prompts").join(name),
        io::Error::new(io::ErrorKind::NotFound, "required prompt is missing"),
    ))
}

pub const PROJECT: &str = include_str!("prompts/project.md");
pub const NOTICE: &str = include_str!("prompts/notice.md");
pub const MAIN: &str = include_str!("prompts/main.md");
pub const CHILD: &str = include_str!("prompts/child.md");
pub const STANDALONE: &str = include_str!("prompts/standalone.md");
pub const COMPACTION: &str = include_str!("prompts/compaction.md");
pub const TITLE: &str = include_str!("prompts/title.md");
pub const PROMPT: &str = include_str!("prompts/prompt.md");
pub const PREDICTION: &str = include_str!("prompts/prediction.md");
pub const GOAL: &str = include_str!("prompts/goal.md");
pub const DECISION: &str = include_str!("prompts/decision.md");
pub const YOLO_PERMISSION: &str = include_str!("prompts/yolo-permission.md");
pub const YOLO_GUARDRAIL: &str = include_str!("prompts/yolo-guardrail.md");
pub const YOLO_ANSWER: &str = include_str!("prompts/yolo-answer.md");
pub const BTW: &str = include_str!("prompts/btw.md");
pub const SUMMARY: &str = include_str!("prompts/summary.md");

pub(crate) const SEEDS: &[(&str, &str)] = &[
    ("project.md", PROJECT),
    ("notice.md", NOTICE),
    ("main.md", MAIN),
    ("child.md", CHILD),
    ("standalone.md", STANDALONE),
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
    ("GSD.md", include_str!("prompts/GSD.md")),
    ("architech.md", include_str!("prompts/architech.md")),
    ("god.md", include_str!("prompts/god.md")),
    ("yangi.md", include_str!("prompts/yangi.md")),
    ("occam.md", include_str!("prompts/occam.md")),
    ("omoikane.md", include_str!("prompts/omoikane.md")),
    ("wittgenstein.md", include_str!("prompts/wittgenstein.md")),
    ("zeus.md", include_str!("prompts/zeus.md")),
];
