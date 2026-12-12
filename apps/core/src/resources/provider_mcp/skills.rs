use crate::resources::mcp::skills as mcp_skills;
use rmcp::model::Resource;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const SKILL_NAME: &str = "ycoding-tools";
pub(super) const SKILL_ROOT_URI: &str = "skill://ycoding-tools";
pub(super) const SKILL_URI: &str = "skill://ycoding-tools/SKILL.md";
pub(super) const REFERENCES_DIR_URI: &str = "skill://ycoding-tools/references";
pub(super) const TOOLS_REF_URI: &str = "skill://ycoding-tools/references/TOOLS.md";
const SKILL_DESCRIPTION: &str = "Discover, select, and call the tools exposed by YCoding on the ycoding MCP server for this Session.";
const MARKDOWN_MIME: &str = "text/markdown";
const DIRECTORY_MIME: &str = "inode/directory";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ProviderStyle {
    Acp,
    AntigravityHeadless,
    Claude,
}

pub(super) struct ToolEntry {
    pub logical_name: String,
    pub mcp_name: String,
    pub description: String,
    pub input_schema: Value,
    pub has_output_schema: bool,
}

pub(super) struct SkillFile {
    pub uri: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub mime_type: &'static str,
    pub content: String,
    pub digest: String,
    pub size: usize,
}

struct DirectoryEntry {
    uri: String,
    name: String,
    mime_type: &'static str,
    size: Option<usize>,
}

pub(super) struct SkillCatalog {
    skill: Option<Value>,
    files: BTreeMap<String, SkillFile>,
    directories: BTreeMap<String, Vec<DirectoryEntry>>,
    instructions: Option<String>,
}

impl SkillCatalog {
    pub(super) fn build(tools: &[ToolEntry], style: ProviderStyle) -> Self {
        if tools.is_empty() {
            return Self {
                skill: None,
                files: BTreeMap::new(),
                directories: BTreeMap::new(),
                instructions: None,
            };
        }

        let mut ordered: Vec<&ToolEntry> = tools.iter().collect();
        ordered.sort_by(|left, right| {
            left.logical_name
                .cmp(&right.logical_name)
                .then_with(|| left.mcp_name.cmp(&right.mcp_name))
        });

        let skill_md = render_skill_md(&ordered, style);
        let tools_ref = render_tools_reference(&ordered, style);

        let skill_file = SkillFile::markdown(
            SKILL_URI,
            "SKILL.md",
            "YCoding Exposed Tools",
            SKILL_DESCRIPTION,
            skill_md,
        );
        let ref_file = SkillFile::markdown(
            TOOLS_REF_URI,
            "TOOLS.md",
            "YCoding Tool Reference",
            "Detailed input schemas, descriptions, and output contracts for all tools exposed by YCoding in this Session.",
            tools_ref,
        );

        let manifest = vec![
            json!({
                "uri": skill_file.uri,
                "digest": skill_file.digest,
                "size": skill_file.size,
            }),
            json!({
                "uri": ref_file.uri,
                "digest": ref_file.digest,
                "size": ref_file.size,
            }),
        ];
        let skill = json!({
            "uri": SKILL_URI,
            "frontmatter": {
                "name": SKILL_NAME,
                "description": SKILL_DESCRIPTION,
            },
            "resources": manifest,
        });

        let mut directories = BTreeMap::new();
        directories.insert(
            SKILL_ROOT_URI.to_owned(),
            vec![
                DirectoryEntry {
                    uri: skill_file.uri.clone(),
                    name: skill_file.name.clone(),
                    mime_type: skill_file.mime_type,
                    size: Some(skill_file.size),
                },
                DirectoryEntry {
                    uri: REFERENCES_DIR_URI.to_owned(),
                    name: "references".to_owned(),
                    mime_type: DIRECTORY_MIME,
                    size: None,
                },
            ],
        );
        directories.insert(
            REFERENCES_DIR_URI.to_owned(),
            vec![DirectoryEntry {
                uri: ref_file.uri.clone(),
                name: ref_file.name.clone(),
                mime_type: ref_file.mime_type,
                size: Some(ref_file.size),
            }],
        );

        let mut files = BTreeMap::new();
        files.insert(skill_file.uri.clone(), skill_file);
        files.insert(ref_file.uri.clone(), ref_file);

        let instructions = render_instructions(ordered.len(), style);

        Self {
            skill: Some(skill),
            files,
            directories,
            instructions: Some(instructions),
        }
    }

    pub(super) fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    pub(super) fn list_skills(&self) -> Vec<Value> {
        self.skill.iter().cloned().collect()
    }

    pub(super) fn get_skill(&self, uri: &str) -> Option<Value> {
        (uri == SKILL_URI).then(|| self.skill.clone()).flatten()
    }

    pub(super) fn list_resources(&self) -> Vec<Resource> {
        self.files
            .values()
            .map(|file| {
                Resource::new(file.uri.clone(), file.name.clone())
                    .with_title(file.title.clone())
                    .with_description(file.description.clone())
                    .with_mime_type(file.mime_type)
                    .with_size(file.size as u64)
            })
            .collect()
    }

    pub(super) fn read_resource(&self, uri: &str) -> Option<&SkillFile> {
        self.files.get(uri)
    }

    pub(super) fn resource_digests(&self) -> Vec<(&str, &str)> {
        self.files
            .values()
            .map(|file| (file.uri.as_str(), file.digest.as_str()))
            .collect()
    }

    pub(super) fn read_directory(&self, uri: &str) -> Option<Vec<Value>> {
        let normalized = uri.strip_suffix('/').unwrap_or(uri);
        self.directories.get(normalized).map(|entries| {
            entries
                .iter()
                .map(|entry| {
                    let mut object = serde_json::Map::new();
                    object.insert("uri".into(), Value::String(entry.uri.clone()));
                    object.insert("name".into(), Value::String(entry.name.clone()));
                    object.insert("mimeType".into(), Value::String(entry.mime_type.to_owned()));
                    if let Some(size) = entry.size {
                        object.insert("size".into(), json!(size));
                    }
                    Value::Object(object)
                })
                .collect()
        })
    }
}

impl SkillFile {
    fn markdown(uri: &str, name: &str, title: &str, description: &str, content: String) -> Self {
        let size = content.len();
        let digest = mcp_skills::digest(content.as_bytes());
        Self {
            uri: uri.to_owned(),
            name: name.to_owned(),
            title: title.to_owned(),
            description: description.to_owned(),
            mime_type: MARKDOWN_MIME,
            content,
            digest,
            size,
        }
    }
}

fn call_name(tool: &ToolEntry, style: ProviderStyle) -> String {
    match style {
        ProviderStyle::Acp | ProviderStyle::AntigravityHeadless => {
            format!("mcp_ycoding_{}", tool.mcp_name)
        }
        ProviderStyle::Claude => format!("mcp__ycoding__{}", tool.mcp_name),
    }
}

fn render_instructions(count: usize, style: ProviderStyle) -> String {
    let invocation = match style {
        ProviderStyle::Acp | ProviderStyle::AntigravityHeadless => {
            "Invoke them as `mcp_ycoding_<name>` or via `call_mcp_tool` with `ServerName: \"ycoding\"` using the exact MCP tool names listed by `tools/list`."
        }
        ProviderStyle::Claude => {
            "Invoke them as `mcp__ycoding__<name>` using the exact MCP tool names listed by `tools/list` (semantic names for standard tools and deterministic hashed names for long or non-identifier names)."
        }
    };
    format!(
        "YCoding exposes {count} Session tool(s) on the `ycoding` MCP server. Use these tools instead of host-native equivalents so actions run under the Session's Location, permissions, and guardrails. {invocation} Read the `ycoding-tools` skill (`{SKILL_URI}`) via `skills/list`, `skills/get`, and `resources/read` for the tool map, workflows, and parameter reference."
    )
}

fn render_skill_md(tools: &[&ToolEntry], style: ProviderStyle) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("name: {SKILL_NAME}\n"));
    out.push_str(&format!("description: \"{SKILL_DESCRIPTION}\"\n"));
    out.push_str("---\n\n");
    out.push_str("# YCoding Exposed Tools\n\n");
    out.push_str("## Authority and Invocation\n\n");
    match style {
        ProviderStyle::Acp => {
            out.push_str(crate::resources::downstream::ANTIGRAVITY_DOWNSTREAM_CONTRACT);
            out.push_str("\n\n");
            out.push_str(
                "Both the tools exposed on the `ycoding` MCP server and Antigravity CLI's built-in tools and configured MCP servers are available. Every `ycoding` MCP call executes inside YCoding's active Session, Location, permissions, guardrails, and durable transcript.\n\n",
            );
            out.push_str(
                "- Call a YCoding tool directly as `mcp_ycoding_<name>` (or `mcp_ycoding_<hash>_<name>`), or through `call_mcp_tool` with `ServerName: \"ycoding\"` (or `ycoding_<hash>`), `ToolName: \"<name>\"`, and `Arguments: { ... }`.\n",
            );
        }
        ProviderStyle::AntigravityHeadless => {
            out.push_str(crate::resources::downstream::ANTIGRAVITY_HEADLESS_DOWNSTREAM_CONTRACT);
            out.push_str("\n\n");
            out.push_str(
                "Use the tools exposed on the `ycoding` MCP server rather than host-native tools. Every call executes inside YCoding's active Session, Location, permissions, guardrails, and durable transcript.\n\n",
            );
            out.push_str(
                "- Call a YCoding tool directly as `mcp_ycoding_<name>`, or through `call_mcp_tool` with `ServerName: \"ycoding\"`, `ToolName: \"<name>\"`, and `Arguments: { ... }`.\n",
            );
        }
        ProviderStyle::Claude => {
            out.push_str(crate::resources::downstream::DOWNSTREAM_CONTRACT);
            out.push_str("\n\n");
            out.push_str(
                "Use the tools exposed on the `ycoding` MCP server rather than host-native tools. Every call executes inside YCoding's active Session, Location, permissions, guardrails, and durable transcript.\n\n",
            );
            out.push_str(
                "- Call each tool as `mcp__ycoding__<name>` using the exact MCP tool name (semantic or hashed) mapped to the YCoding tool name in the table below.\n",
            );
        }
    }
    out.push_str(
        "- Always pass a JSON object matching the tool's `inputSchema`. When a tool declares an `outputSchema`, inspect `structuredContent` in the response.\n\n",
    );

    out.push_str("## Exposed Tools\n\n");
    match style {
        ProviderStyle::Acp | ProviderStyle::AntigravityHeadless => {
            out.push_str("| YCoding Tool | Call As | Required Args | Summary |\n");
            out.push_str("|---|---|---|---|\n");
        }
        ProviderStyle::Claude => {
            out.push_str("| YCoding Tool | MCP Tool | Call As | Required Args | Summary |\n");
            out.push_str("|---|---|---|---|---|\n");
        }
    }
    for tool in tools {
        let required = required_args(&tool.input_schema);
        let required_cell = if required.is_empty() {
            "none".to_owned()
        } else {
            required
                .iter()
                .map(|name| format!("`{}`", escape_cell(name)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let summary = summarize_description(&tool.description, &tool.logical_name);
        let invoked = call_name(tool, style);
        match style {
            ProviderStyle::Acp | ProviderStyle::AntigravityHeadless => {
                out.push_str(&format!(
                    "| `{}` | `{}` | {} | {} |\n",
                    escape_cell(&tool.logical_name),
                    escape_cell(&invoked),
                    required_cell,
                    escape_cell(&summary),
                ));
            }
            ProviderStyle::Claude => {
                out.push_str(&format!(
                    "| `{}` | `{}` | `{}` | {} | {} |\n",
                    escape_cell(&tool.logical_name),
                    escape_cell(&tool.mcp_name),
                    escape_cell(&invoked),
                    required_cell,
                    escape_cell(&summary),
                ));
            }
        }
    }

    let workflows = render_workflows(tools, style);
    if !workflows.is_empty() {
        out.push_str("\n## Key Workflows\n\n");
        out.push_str(&workflows);
    }

    out.push_str("\n## References\n\n");
    out.push_str(
        "- [Tool reference](references/TOOLS.md): full tool descriptions, input parameter types, constraints, and structured output notes.\n",
    );
    out
}

fn render_workflows(tools: &[&ToolEntry], style: ProviderStyle) -> String {
    let by_logical: BTreeMap<&str, &ToolEntry> = tools
        .iter()
        .map(|tool| (tool.logical_name.as_str(), *tool))
        .collect();
    let mut lines = Vec::new();

    if let Some(execute) = by_logical.get("execute") {
        let name = call_name(execute, style);
        lines.push(format!(
            "- **Batching and discovery (`{name}`)**: Prefer `{name}` for multi-call fanout, filtering, or aggregation. Discover callable paths with `return search({{ query: \"...\" }})`, call built-ins as `tools.<name>` and MCP tools as `tools.<server>.<tool>`, parallelize independent calls with `Promise.all`, and return only needed fields."
        ));
    }

    let subagent_parts: Vec<String> = ["subagent", "subagent_control", "subagent_report"]
        .into_iter()
        .filter_map(|logical| {
            let tool = by_logical.get(logical)?;
            let name = call_name(tool, style);
            Some(match logical {
                "subagent" => format!(
                    "launch YCoding children with `{name}` using an exact case-sensitive agent ID from its description instead of any host-native subagent tool"
                ),
                "subagent_control" => format!("list, steer, cancel, or resume children with `{name}`"),
                "subagent_report" => format!("report results to the parent Session with `{name}`"),
                _ => unreachable!(),
            })
        })
        .collect();
    if !subagent_parts.is_empty() {
        lines.push(format!("- **Subagents**: {}.", subagent_parts.join("; ")));
    }

    if let Some(skill) = by_logical.get("skill") {
        let name = call_name(skill, style);
        lines.push(format!(
            "- **YCoding skills (`{name}`)**: Load a Session or MCP skill by exact `id` first, then pass `resource` to read supporting files from that active skill."
        ));
    }

    match (by_logical.get("browser"), by_logical.get("computer")) {
        (Some(browser), Some(computer)) => {
            lines.push(format!(
                "- **Browser vs desktop**: Use `{}` for web page content, DOM inspection, forms, and iframes; use `{}` for macOS desktop UI, native apps, and browser chrome outside page content.",
                call_name(browser, style),
                call_name(computer, style),
            ));
        }
        (Some(browser), None) => {
            lines.push(format!(
                "- **Browser automation (`{}`)**: Observe before acting and pass returned tab and document fences unchanged.",
                call_name(browser, style),
            ));
        }
        (None, Some(computer)) => {
            lines.push(format!(
                "- **Desktop control (`{}`)**: Inspect targets before input and confirm destructive or sensitive actions.",
                call_name(computer, style),
            ));
        }
        (None, None) => {}
    }

    let state_tools: Vec<String> = ["question", "decision", "todowrite", "task_complete"]
        .into_iter()
        .filter_map(|logical| {
            let tool = by_logical.get(logical)?;
            Some(format!("`{}` (`{}`)", call_name(tool, style), logical))
        })
        .collect();
    if !state_tools.is_empty() {
        lines.push(format!(
            "- **Session interaction and tracking**: Use {} for durable user questions, decisions, todos, and completion receipts.",
            state_tools.join(", "),
        ));
    }

    if lines.is_empty() {
        return String::new();
    }
    let mut section = lines.join("\n");
    section.push('\n');
    section
}

fn render_tools_reference(tools: &[&ToolEntry], style: ProviderStyle) -> String {
    let mut out = String::new();
    out.push_str("# YCoding Tool Reference\n\n");
    out.push_str(
        "Complete parameter and output specifications for every tool exposed on the `ycoding` MCP server in this Session.\n",
    );

    for tool in tools {
        let invoked = call_name(tool, style);
        out.push_str(&format!("\n## `{}`\n\n", tool.logical_name));
        out.push_str(&format!("- **MCP tool**: `{}`\n", tool.mcp_name));
        out.push_str(&format!("- **Call as**: `{invoked}`\n"));
        out.push_str(if tool.has_output_schema {
            "- **Output**: Structured JSON in `structuredContent` matching `outputSchema`.\n"
        } else {
            "- **Output**: Text content.\n"
        });
        let description = strip_logical_prefix(&tool.description, &tool.logical_name).trim();
        if !description.is_empty() {
            out.push('\n');
            out.push_str(description);
            out.push('\n');
        }

        out.push_str("\n### Parameters\n\n");
        let required: BTreeSet<String> = required_args(&tool.input_schema).into_iter().collect();
        let properties = tool
            .input_schema
            .get("properties")
            .and_then(Value::as_object);
        match properties {
            Some(properties) if !properties.is_empty() => {
                let mut keys: Vec<&String> = properties.keys().collect();
                keys.sort();
                for key in keys {
                    let schema = &properties[key];
                    let kind = schema_type(schema);
                    let requirement = if required.contains(key) {
                        "required"
                    } else {
                        "optional"
                    };
                    let mut detail = format!("- `{key}` (`{kind}`, {requirement})");
                    if let Some(description) = schema
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                    {
                        detail.push_str(": ");
                        detail.push_str(&flatten_whitespace(description));
                    }
                    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
                        let rendered = values
                            .iter()
                            .map(Value::to_string)
                            .collect::<Vec<_>>()
                            .join(", ");
                        if !rendered.is_empty() {
                            detail.push_str(&format!(" Allowed values: {rendered}."));
                        }
                    }
                    out.push_str(&detail);
                    out.push('\n');
                }
            }
            _ => {
                out.push_str("No named parameters (pass `{}`).\n");
            }
        }
    }

    out
}

fn required_args(schema: &Value) -> Vec<String> {
    let mut required = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    required.sort();
    required.dedup();
    required
}

fn schema_type(schema: &Value) -> String {
    if let Some(kind) = schema.get("type").and_then(Value::as_str) {
        return kind.to_owned();
    }
    if let Some(kinds) = schema.get("type").and_then(Value::as_array) {
        let joined = kinds
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" | ");
        if !joined.is_empty() {
            return joined;
        }
    }
    if schema.get("anyOf").is_some() || schema.get("oneOf").is_some() {
        return "union".to_owned();
    }
    "any".to_owned()
}

fn strip_logical_prefix<'a>(description: &'a str, logical_name: &str) -> &'a str {
    let prefix = format!("{logical_name}: ");
    description.strip_prefix(&prefix).unwrap_or(description)
}

fn summarize_description(description: &str, logical_name: &str) -> String {
    let first_line = strip_logical_prefix(description, logical_name)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let flattened = flatten_whitespace(first_line);
    let mut summary = String::new();
    for ch in flattened.chars().take(120) {
        summary.push(ch);
    }
    if flattened.chars().count() > 120 {
        summary.push_str("...");
    }
    summary
}

fn flatten_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn escape_cell(text: &str) -> String {
    flatten_whitespace(text).replace('|', "\\|")
}
