use super::filesystem::{Paths, object, path_text, string, utf8};
use crate::{
    platform::{filesystem, worktree},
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

pub struct Worktree {
    pub paths: Arc<Paths>,
    pub policy: Arc<LeafPolicy>,
}

impl Worktree {
    pub fn tool_definition(name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: "List worktrees for the current Git repository or create a managed worktree on a named branch. Creation does not switch the current Session's Location. A later Session can use the returned path.".into(),
            input_schema: parse_json(r#"{"oneOf":[{"type":"object","properties":{"action":{"type":"string","const":"list"}},"required":["action"],"additionalProperties":false},{"type":"object","properties":{"action":{"type":"string","const":"create"},"name":{"type":"string","pattern":"^[a-z0-9][a-z0-9-]{0,62}$"}},"required":["action","name"],"additionalProperties":false}],"discriminator":{"propertyName":"action"}}"#).unwrap(),
            output_schema: Some(parse_json(r#"{"oneOf":[{"type":"object","properties":{"action":{"type":"string","const":"list"},"worktrees":{"type":"array","items":{"type":"object","properties":{"path":{"type":"string"},"branch":{"type":"string"},"current":{"type":"boolean"}},"required":["path","current"],"additionalProperties":false}}},"required":["action","worktrees"],"additionalProperties":false},{"type":"object","properties":{"action":{"type":"string","const":"create"},"path":{"type":"string"},"branch":{"type":"string"}},"required":["action","path","branch"],"additionalProperties":false}],"discriminator":{"propertyName":"action"}}"#).unwrap()),
            cache: None,
            metadata: None,
            native: None,
        }
    }
}

impl Tool for Worktree {
    fn external_support(&self) -> crate::tools::registry::ExternalSupport {
        crate::tools::registry::ExternalSupport::Session
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        Self::tool_definition(name)
    }

    fn permission(&self) -> Option<&str> {
        Some("worktree")
    }

    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let input = object(&input)?;
            let action = utf8(input, "action")?;
            let paths_for_discover = self.paths.clone();
            let repository = crate::exec::spawn_blocking(move || {
                paths_for_discover
                    .git
                    .discover(&paths_for_discover.directory)
            })
            .await
            .map_err(|_| Failure::message("Unable to inspect the current Git repository"))?
            .map_err(|_| Failure::message("Unable to inspect the current Git repository"))?
            .ok_or_else(|| {
                Failure::message("The current Location is not inside a Git repository")
            })?;
            if action == "list" {
                self.policy
                    .assert(
                        &context,
                        "worktree",
                        vec![path_text(&repository.worktree).into()],
                        vec!["*".into()],
                        None,
                    )
                    .await
                    .map_err(|_| Failure::message("Unable to list worktrees: permission denied"))?;
                let paths = self.paths.clone();
                let (items, display) = crate::exec::spawn_blocking(move || {
                    let entries = worktree::list(&paths.git, &repository)
                        .map_err(|_| Failure::message("Unable to list repository worktrees"))?;
                    let current = std::fs::canonicalize(&paths.directory)
                        .map_err(|_| Failure::message("Unable to inspect the current Location"))?;
                    let mut items = Vec::new();
                    let mut display = Vec::new();
                    for entry in entries {
                        let branch = paths
                            .git
                            .checked(
                                "branch",
                                &entry.directory,
                                &["branch", "--show-current"],
                                None,
                                None,
                            )
                            .map_err(|_| Failure::message("Unable to list repository worktrees"))?
                            .text()
                            .trim()
                            .to_owned();
                        let branch = (!branch.is_empty()).then_some(branch);
                        let target = path_text(&entry.directory).replace('\\', "/");
                        let is_current = filesystem::contains(&entry.directory, &current);
                        display.push(format!(
                            "{}: {} ({})",
                            if is_current { "Current" } else { "Worktree" },
                            target,
                            branch.as_deref().unwrap_or("detached HEAD")
                        ));
                        let mut item = ObjectEncoder::new().field("path", target.as_str());
                        if let Some(branch) = &branch {
                            item = item.field("branch", branch.as_str());
                        }
                        items.push(item.field("current", &is_current).finish());
                    }
                    Ok::<_, Failure>((items, display))
                })
                .await
                .map_err(|_| Failure::message("Unable to list repository worktrees"))??;
                let summary = if display.is_empty() {
                    "No worktrees found".to_owned()
                } else {
                    display.join("\n")
                };
                return Ok(ToolOutput {
                    structured: ObjectEncoder::new()
                        .field("action", "list")
                        .field("worktrees", &items)
                        .finish(),
                    content: vec![ToolContent::Text(ToolTextContent {
                        text: summary.into(),
                    })],
                });
            }
            if action != "create" {
                return Err(Failure::message("Invalid tool input: Invalid action"));
            }
            let name = string(input, "name")?
                .to_utf8()
                .map_err(|_| Failure::message("Invalid tool input: name is not valid Unicode"))?;
            let directory =
                create_managed_worktree(&self.paths, &self.policy, &context, &repository, &name)
                    .await?;
            Ok(ToolOutput {
                structured: ObjectEncoder::new()
                    .field("action", "create")
                    .field("path", directory.as_str())
                    .field("branch", name.as_str())
                    .finish(),
                content: vec![ToolContent::Text(ToolTextContent {
                    text: format!("Created worktree on branch {name} at {directory}").into(),
                })],
            })
        })
    }
}

pub async fn create_managed_worktree(
    paths: &Paths,
    policy: &LeafPolicy,
    context: &Context,
    repository: &crate::platform::git::Repository,
    name: &str,
) -> Result<String, Failure> {
    if !worktree::valid_name(name) {
        return Err(Failure::message("Invalid tool input: Invalid name"));
    }
    let target = worktree::managed_destination(&paths.data, repository, name)
        .map_err(|_| Failure::message("Unable to create Git worktree"))?;
    let target_text = path_text(&target).replace('\\', "/");
    policy
        .assert(
            context,
            "worktree",
            vec![target_text.clone().into()],
            vec!["*".into()],
            None,
        )
        .await
        .map_err(|_| Failure::message("Unable to create worktree: permission denied"))?;
    if crate::exec::fs::try_exists(&target).await.unwrap_or(false) {
        return Err(Failure::message(format!(
            "A worktree named {name} already exists"
        )));
    }
    let metadata = match ObjectEncoder::new()
        .field("operation", "create_git_worktree")
        .finish()
    {
        JsonValue::Object(value) => value,
        _ => unreachable!(),
    };
    let rejected = || Failure::message("Session guardrail rejected worktree creation");
    let reservation = policy
        .admit(
            context,
            "file_mutation",
            vec![target_text.clone().into()],
            Some(metadata),
            false,
        )
        .await
        .map_err(|_| rejected())?
        .map_err(|error| {
            error
                .review_message()
                .map_or_else(rejected, Failure::message)
        })?;
    let git = paths.git.clone();
    let repo = repository.clone();
    let data = paths.data.clone();
    let name_owned = name.to_owned();
    let created = crate::exec::spawn_blocking(move || {
        worktree::create_managed(&git, &repo, &data, &name_owned)
    })
    .await;
    reservation.release();
    let created = created
        .map_err(|error| Failure::message(format!("Unable to create Git worktree: {error}")))?
        .map_err(|error| {
            let message = error.message.to_ascii_lowercase();
            if message.contains("branch") && message.contains("already exists") {
                return Failure::message(format!("A branch named {name} already exists"));
            }
            if message.contains("already exists") {
                return Failure::message(format!(
                    "A worktree named {name} already exists at {target_text}"
                ));
            }
            Failure::message(format!("Unable to create Git worktree: {error}"))
        })?;
    Ok(path_text(&created.worktree).replace('\\', "/"))
}
