#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SlashCommand {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub description: &'static str,
}

const fn command(
    name: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
) -> SlashCommand {
    SlashCommand {
        name,
        aliases,
        description,
    }
}

pub const BUILT_IN_SLASH_COMMANDS: [SlashCommand; 70] = [
    command("new", &["clear"], "Start a new chat"),
    command("docs", &[], "Open documentation"),
    command("exit", &["quit", "q"], "Quit YCoding Desktop"),
    command("editor", &[], "Edit the full prompt draft"),
    command("btw", &[], "Open a BTW side chat"),
    command("btw-send", &[], "Send reviewed text to the main chat"),
    command("suggest", &[], "Suggest the next message"),
    command("prompt", &[], "Generate a prompt draft"),
    command("cd", &[], "Change the Session working directory"),
    command(
        "defer",
        &[],
        "Toggle persistent deferral of unresolved decisions",
    ),
    command("compact", &["summarize"], "Compact the conversation"),
    command("connect", &[], "Connect a provider"),
    command("mcp", &["mcps"], "Manage MCP servers"),
    command("status", &[], "Show session and server status"),
    command("restart", &[], "Restart the connected local backend"),
    command("debug", &[], "Show debug information"),
    command("models", &["mo"], "Choose a model"),
    command("variants", &["variant"], "Choose a reasoning variant"),
    command("agents", &["agent"], "Choose an agent"),
    command("skills", &["skill"], "Browse skills"),
    command("themes", &["theme"], "Choose a theme"),
    command("always-ask", &[], "Set approval mode to Always Ask"),
    command("approve-for-me", &[], "Set approval mode to Approve for me"),
    command("auto", &[], "Set approval mode to Auto"),
    command(
        "sandbox",
        &[],
        "Toggle execution mode between Sandboxed and Full Access",
    ),
    command(
        "goal",
        &[],
        "Inspect the Session goal or add an objective to set it",
    ),
    command("daybreak", &[], "Schedule or inspect a daybreak run"),
    command("rename", &[], "Rename the session"),
    command("fork", &[], "Fork the session"),
    command("archive", &[], "Archive the Session"),
    command("unarchive", &[], "Restore the archived Session"),
    command("delete", &[], "Delete the Session and its descendants"),
    command("share", &[], "Inspect Session sharing availability"),
    command("unshare", &[], "Inspect Session unsharing availability"),
    command("parent", &[], "Open the parent Session"),
    command("next-child", &[], "Open the next subagent"),
    command("previous-child", &[], "Open the previous subagent"),
    command("sidebar", &[], "Toggle Session switcher"),
    command("companion", &[], "Toggle Session companion"),
    command("live-control", &[], "Open live control for this Session"),
    command("move", &[], "Move the session to another workspace"),
    command("undo", &[], "Undo the last turn"),
    command("redo", &[], "Redo the undone turn"),
    command("diff", &[], "Show file changes"),
    command("terminals", &["terminal"], "Open terminals"),
    command(
        "session-actions",
        &[],
        "Open shell, editor context, side-chat and prompt tools",
    ),
    command("processes", &[], "Manage Session shells and subagents"),
    command(
        "background",
        &[],
        "Run the current Session in the background",
    ),
    command("browser", &["chrome"], "Open the browser panel"),
    command("plugins", &[], "Manage plugins"),
    command("pair", &[], "Pair another device"),
    command("remote", &[], "Manage remote access"),
    command("dots", &[], "Show activity dots"),
    command("keep-awake", &[], "Keep the computer awake"),
    command("stash", &[], "Stash or restore the prompt"),
    command("canvas", &[], "Show the Board view"),
    command("focus-sheet", &[], "Show the Focus view"),
    command("timeline", &[], "Show the Timeline view"),
    command("previous-view", &[], "Show the previous Session view"),
    command("next-view", &[], "Show the next Session view"),
    command("find", &[], "Search the transcript"),
    command("copy", &[], "Copy the full transcript"),
    command("export", &[], "Export the transcript"),
    command(
        "help",
        &["shortcuts", "keys", "keybinds"],
        "Show commands and shortcuts",
    ),
    command("workspaces", &[], "Switch workspace"),
    command("projects", &["project-settings"], "Manage projects"),
    command("sessions", &["resume", "continue"], "Switch session"),
    command("usage", &[], "Show usage"),
    command("settings", &[], "Open settings"),
    command("toggle-thinking", &["thinking"], "Show or hide reasoning"),
];

pub fn advertised_slash_commands() -> impl Iterator<Item = &'static SlashCommand> + Clone {
    BUILT_IN_SLASH_COMMANDS.iter()
}

const ARGUMENT_COMMANDS: [&str; 10] = [
    "goal", "daybreak", "rename", "find", "themes", "btw", "btw-send", "suggest", "prompt", "cd",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DesktopSlash {
    BuiltIn {
        name: &'static str,
        argument: Option<String>,
    },
    Backend {
        command: String,
        arguments: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SlashAction {
    Local { name: String, args: String },
    Backend { name: String, args: String },
    Skill(String),
    Prompt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TriggerKind {
    Command,
    Skill,
    Mention,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Trigger {
    pub kind: TriggerKind,
    pub start: usize,
    pub query: String,
}

fn name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | ':' | '-' | '/')
}

fn split(text: &str) -> Option<(&str, &str)> {
    let body = text.strip_prefix('/')?;
    if !body.starts_with(|ch: char| ch.is_ascii_alphanumeric()) {
        return None;
    }
    let end = body.find(|ch| !name_char(ch)).unwrap_or(body.len());
    let (name, rest) = body.split_at(end);
    if rest.is_empty() {
        return Some((name, ""));
    }
    if !rest.starts_with([' ', '\t'])
        && !(name.eq_ignore_ascii_case("goal") && rest.starts_with(char::is_whitespace))
    {
        return None;
    }
    Some((name, rest.trim_start_matches([' ', '\t'])))
}

#[allow(dead_code)]
pub(crate) fn command_candidate(text: &str) -> bool {
    split(text).is_some()
}

pub fn slash_action(text: &str, local: &[&str], backend: &[&str]) -> SlashAction {
    let Some((name, rest)) = split(text) else {
        return SlashAction::Prompt;
    };
    let args = rest.trim().to_owned();
    if local.contains(&name) {
        SlashAction::Local {
            name: name.into(),
            args,
        }
    } else if backend.contains(&name) {
        SlashAction::Backend {
            name: name.into(),
            args,
        }
    } else {
        SlashAction::Prompt
    }
}

pub fn desktop_slash_command(text: &str, backend: &[&str]) -> Option<DesktopSlash> {
    let (typed, rest) = split(text)?;
    let lower = typed.to_ascii_lowercase();
    let rest = rest.trim();
    if let Some(command) = BUILT_IN_SLASH_COMMANDS
        .iter()
        .find(|command| command.name == lower || command.aliases.contains(&lower.as_str()))
    {
        let argument = (ARGUMENT_COMMANDS.contains(&command.name) && !rest.is_empty())
            .then(|| rest.to_owned());
        return Some(DesktopSlash::BuiltIn {
            name: command.name,
            argument,
        });
    }
    backend
        .iter()
        .find(|name| **name == typed)
        .map(|command| DesktopSlash::Backend {
            command: (*command).to_owned(),
            arguments: rest.to_owned(),
        })
}

pub fn composer_slash(text: &str, backend: &[&str]) -> SlashAction {
    let trimmed = text.trim_start_matches([' ', '\t', '\r', '\n', '\u{feff}']);
    if let Some((name, args)) = split(trimmed)
        && name.eq_ignore_ascii_case("goal")
    {
        return SlashAction::Local {
            name: "goal".into(),
            args: args.trim().into(),
        };
    }
    match desktop_slash_command(text, backend) {
        None => slash_action(text, &[], backend),
        Some(DesktopSlash::Backend { command, arguments }) => SlashAction::Backend {
            name: command,
            args: arguments,
        },
        Some(DesktopSlash::BuiltIn { name, argument }) => {
            let args = argument.unwrap_or_else(|| {
                text[1..]
                    .trim_start_matches(|ch: char| !ch.is_whitespace())
                    .trim_start()
                    .to_owned()
            });
            SlashAction::Local {
                name: if name == "themes" { "theme" } else { name }.into(),
                args,
            }
        }
    }
}

pub fn skill_match<'a>(text: &str, skills: &'a [CatalogSkill]) -> Option<&'a CatalogSkill> {
    let (name, _) = split(text)?;
    skills.iter().find(|skill| skill.slash && skill.id == name)
}

pub fn skill_action(text: &str, skills: &[CatalogSkill]) -> Option<SlashAction> {
    skill_match(text, skills).map(|skill| SlashAction::Skill(skill.id.clone()))
}

pub fn composer_trigger(text: &str, caret: usize) -> Option<Trigger> {
    let mut at = caret.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let start = text[..at]
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    let token = &text[start..at];
    let query = token.get(1..).unwrap_or_default();
    let (kind, valid) = match token.chars().next()? {
        '/' => {
            if start != 0 && !text[..start].ends_with('\n') {
                return None;
            }
            (TriggerKind::Command, query.chars().all(name_char))
        }
        '$' => (
            TriggerKind::Skill,
            query
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-')),
        ),
        '@' => (TriggerKind::Mention, true),
        _ => return None,
    };
    valid.then(|| Trigger {
        kind,
        start,
        query: query.to_owned(),
    })
}

pub fn insert_completion(text: &str, start: usize, caret: usize, insert: &str) -> (String, usize) {
    (
        format!("{}{insert}{}", &text[..start], &text[caret..]),
        start + insert.len(),
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogCommand {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogSkill {
    pub slash: bool,
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogAgent {
    pub id: String,
    pub name: String,
    pub mode: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEntry {
    pub path: String,
    pub directory: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SuggestionKind {
    Local,
    Backend,
    Skill,
    File,
    Directory,
    Agent,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub enum MentionPick {
    File {
        display: String,
        uri: String,
    },
    Agent {
        display: String,
        name: String,
    },
    Image {
        display: String,
        session: String,
        message: String,
        digest: String,
        extension: String,
    },
}

impl MentionPick {
    pub fn display(&self) -> &str {
        match self {
            Self::File { display, .. }
            | Self::Agent { display, .. }
            | Self::Image { display, .. } => display,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Suggestion {
    pub kind: SuggestionKind,
    pub label: String,
    pub description: Option<String>,
    pub insert: String,
    pub keep_open: bool,
    pub pick: Option<MentionPick>,
}

fn suggestion(
    kind: SuggestionKind,
    label: String,
    description: Option<String>,
    insert: String,
) -> Suggestion {
    Suggestion {
        kind,
        label,
        description,
        insert,
        keep_open: false,
        pick: None,
    }
}

fn matches_query(query: &str, name: &str, description: Option<&str>) -> bool {
    let query = query.to_lowercase();
    query.is_empty()
        || name.to_lowercase().contains(&query)
        || description.is_some_and(|text| text.to_lowercase().contains(&query))
}

pub fn composer_suggestions(
    trigger: &Trigger,
    commands: &[CatalogCommand],
    skills: &[CatalogSkill],
) -> Vec<Suggestion> {
    let query = trigger.query.as_str();
    match trigger.kind {
        TriggerKind::Command => {
            let local = advertised_slash_commands().flat_map(|command| {
                std::iter::once(command.name)
                    .chain(command.aliases.iter().copied())
                    .map(|name| (name, command.description))
            });
            let taken = |name: &str| {
                BUILT_IN_SLASH_COMMANDS.iter().any(|command| {
                    command.name.eq_ignore_ascii_case(name)
                        || command
                            .aliases
                            .iter()
                            .any(|alias| alias.eq_ignore_ascii_case(name))
                })
            };
            local
                .clone()
                .filter(|(name, description)| matches_query(query, name, Some(description)))
                .map(|(name, description)| {
                    suggestion(
                        SuggestionKind::Local,
                        format!("/{name}"),
                        Some(description.into()),
                        format!("/{name} "),
                    )
                })
                .chain(
                    commands
                        .iter()
                        .filter(|command| {
                            !taken(&command.name)
                                && matches_query(
                                    query,
                                    &command.name,
                                    command.description.as_deref(),
                                )
                        })
                        .map(|command| {
                            suggestion(
                                SuggestionKind::Backend,
                                format!("/{}", command.name),
                                command.description.clone(),
                                format!("/{} ", command.name),
                            )
                        }),
                )
                .chain(
                    skills
                        .iter()
                        .filter(|skill| {
                            skill.slash
                                && !taken(&skill.id)
                                && !commands.iter().any(|command| command.name == skill.id)
                                && matches_query(query, &skill.id, skill.description.as_deref())
                        })
                        .map(|skill| {
                            suggestion(
                                SuggestionKind::Skill,
                                format!("/{}", skill.id),
                                skill.description.clone(),
                                format!("/{} ", skill.id),
                            )
                        }),
                )
                .take(12)
                .collect()
        }
        TriggerKind::Skill => skills
            .iter()
            .filter(|skill| {
                matches_query(query, &skill.name, skill.description.as_deref())
                    || matches_query(query, &skill.id, None)
            })
            .take(12)
            .map(|skill| {
                suggestion(
                    SuggestionKind::Skill,
                    format!("${}", skill.name),
                    skill.description.clone(),
                    format!("${} ", skill.name),
                )
            })
            .collect(),
        TriggerKind::Mention => Vec::new(),
    }
}

pub fn mention_suggestions(
    query: &str,
    directory: &str,
    entries: &[FileEntry],
    agents: &[CatalogAgent],
) -> Vec<Suggestion> {
    let root = directory.trim_end_matches('/');
    let files = entries
        .iter()
        .filter(|_| !directory.is_empty())
        .map(|entry| {
            let label = format!("@{}", entry.path);
            if entry.directory {
                return Suggestion {
                    keep_open: true,
                    ..suggestion(
                        SuggestionKind::Directory,
                        label,
                        None,
                        format!("@{}/", entry.path),
                    )
                };
            }
            Suggestion {
                pick: Some(MentionPick::File {
                    display: label.clone(),
                    uri: format!("file://{root}/{}", entry.path),
                }),
                ..suggestion(
                    SuggestionKind::File,
                    label,
                    None,
                    format!("@{} ", entry.path),
                )
            }
        });
    let agents = agents
        .iter()
        .filter(|agent| matches_query(query, &agent.name, agent.description.as_deref()))
        .map(|agent| Suggestion {
            pick: Some(MentionPick::Agent {
                display: format!("@{}", agent.name),
                name: agent.name.clone(),
            }),
            ..suggestion(
                SuggestionKind::Agent,
                format!("@{}", agent.name),
                agent.description.clone(),
                format!("@{} ", agent.name),
            )
        });
    files.chain(agents).take(14).collect()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mention {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MentionedFile {
    pub uri: String,
    pub name: String,
    pub mention: Mention,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MentionedAgent {
    pub name: String,
    pub mention: Mention,
}

pub fn mention_payload(
    text: &str,
    picks: &[MentionPick],
) -> (Vec<MentionedFile>, Vec<MentionedAgent>) {
    let mut files = Vec::new();
    let mut agents = Vec::new();
    let mut searched: Vec<(&str, usize)> = Vec::new();
    for pick in picks {
        let display = pick.display();
        if display.is_empty() {
            continue;
        }
        let from = searched
            .iter()
            .find(|(seen, _)| *seen == display)
            .map_or(0, |(_, from)| *from);
        let Some(found) = text.get(from..).and_then(|rest| rest.find(display)) else {
            continue;
        };
        let start = from + found;
        let next = start + display.chars().next().map_or(1, char::len_utf8);
        match searched.iter_mut().find(|(seen, _)| *seen == display) {
            Some(entry) => entry.1 = next,
            None => searched.push((display, next)),
        }
        let begin = utf16_offset(text, start);
        let mention = Mention {
            start: begin,
            end: begin + display.encode_utf16().count(),
            text: display.to_owned(),
        };
        match pick {
            MentionPick::Image { .. } => continue,
            MentionPick::File { uri, .. } => {
                let name = url::Url::parse(uri)
                    .ok()
                    .and_then(|url| url.to_file_path().ok())
                    .and_then(|path| path.file_name()?.to_str().map(str::to_owned))
                    .unwrap_or_default();
                files.push(MentionedFile {
                    uri: uri.clone(),
                    name,
                    mention,
                });
            }
            MentionPick::Agent { name, .. } => agents.push(MentionedAgent {
                name: name.clone(),
                mention,
            }),
        }
    }
    (files, agents)
}

pub type PromptMentions = (Vec<serde_json::Value>, Vec<serde_json::Value>);

pub fn prompt_mentions(text: &str, picks: &[MentionPick]) -> Result<PromptMentions, &'static str> {
    let (files, agents) = mention_payload(text, picks);
    if files.len() > 20 || agents.len() > 20 {
        return Err(INVALID_MESSAGE);
    }
    let files = files
        .into_iter()
        .map(|file| {
            (local_file_uri(&file.uri)
                && attachment_name(&file.name, 255, |ch| ch == '/')
                && prompt_mention(text, &file.mention))
            .then(|| {
                serde_json::json!({"uri":file.uri,"name":file.name,"mention":mention_value(&file.mention)})
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(INVALID_MESSAGE)?;
    let agents = agents
        .into_iter()
        .map(|agent| {
            (attachment_name(&agent.name, 128, char::is_whitespace)
                && prompt_mention(text, &agent.mention))
            .then(|| serde_json::json!({"name":agent.name,"mention":mention_value(&agent.mention)}))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(INVALID_MESSAGE)?;
    Ok((files, agents))
}

const INVALID_MESSAGE: &str = "Invalid message.";

fn local_file_uri(uri: &str) -> bool {
    uri.encode_utf16().count() <= 2048
        && url::Url::parse(uri).is_ok_and(|url| {
            url.scheme() == "file"
                && url.username().is_empty()
                && url.password().is_none()
                && matches!(url.host_str(), None | Some("" | "localhost"))
        })
}

fn attachment_name(name: &str, limit: usize, forbidden: impl Fn(char) -> bool) -> bool {
    let size = name.encode_utf16().count();
    size > 0 && size <= limit && !name.chars().any(|ch| ch.is_control() || forbidden(ch))
}

fn prompt_mention(text: &str, mention: &Mention) -> bool {
    let start = byte_offset(text, mention.start);
    let end = byte_offset(text, mention.end);
    mention.start < mention.end
        && mention.end <= text.encode_utf16().count()
        && utf16_offset(text, start) == mention.start
        && utf16_offset(text, end) == mention.end
        && text[start..end] == mention.text
        && mention.text.starts_with('@')
        && mention.text.encode_utf16().count() <= 300
}

fn mention_value(mention: &Mention) -> serde_json::Value {
    serde_json::json!({"start":mention.start,"end":mention.end,"text":mention.text})
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ComposerCatalog {
    pub directory: String,
    pub workspace: Option<String>,
    pub commands_loading: bool,
    pub skills_loading: bool,
    pub agents_loading: bool,
    pub commands: Vec<CatalogCommand>,
    pub skills: Vec<CatalogSkill>,
    pub agents: Vec<CatalogAgent>,
    pub command_error: Option<String>,
    pub skill_error: Option<String>,
    pub agent_error: Option<String>,
}

impl ComposerCatalog {
    pub fn with_agents(
        mut self,
        agents: Result<serde_json::Value, ()>,
        directory: &str,
        workspace: Option<&str>,
    ) -> Self {
        let agents = catalog_rows(
            agents,
            directory,
            workspace,
            ("agents", "agent", "Agents"),
            usize::MAX,
            |row| {
                let hidden = row.get("hidden")?.as_bool()?;
                let mode = row.get("mode")?.as_str()?;
                let agent = CatalogAgent {
                    id: catalog_text(row.get("id"), 128)?,
                    name: catalog_text(row.get("name"), 128)?,
                    mode: ["subagent", "primary", "all"]
                        .contains(&mode)
                        .then(|| mode.to_owned())?,
                    description: catalog_description(row.get("description")).ok()?,
                };
                Some((!hidden).then_some(agent))
            },
        );
        match agents {
            Ok(rows) => {
                self.agents = rows.into_iter().flatten().take(100).collect();
                self.agent_error = None;
            }
            Err(error) => {
                self.agents = Vec::new();
                self.agent_error = Some(error);
            }
        }
        self
    }
}

pub fn file_entries(
    value: Result<serde_json::Value, ()>,
    directory: &str,
    workspace: Option<&str>,
) -> Result<Vec<FileEntry>, &'static str> {
    let value = value.map_err(|()| "Files could not be read. Plain text still sends.")?;
    let rows = value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or("The backend returned an invalid file list. Refresh to retry.")?;
    if !same_location(&value, directory, workspace) {
        return Err("The backend returned file for a different location. Refresh to retry.");
    }
    let entry = |row: &serde_json::Value| {
        let path = row.get("path")?.as_str()?;
        let directory = match row.get("type")?.as_str()? {
            "file" => false,
            "directory" => true,
            _ => return None,
        };
        let size = path.encode_utf16().count();
        (size > 0
            && size <= 1024
            && !path.starts_with('/')
            && !path.split('/').any(|part| part == ".."))
        .then(|| FileEntry {
            path: path.to_owned(),
            directory,
        })
    };
    rows.iter()
        .map(entry)
        .collect::<Option<Vec<_>>>()
        .map(|mut entries| {
            entries.truncate(50);
            entries
        })
        .ok_or("The backend returned an invalid file entry. Refresh to retry.")
}

pub fn file_query_problem(query: &str) -> Option<&'static str> {
    (query.encode_utf16().count() > 256 || query.len() > 1024 || query.contains('\0'))
        .then_some("Invalid file search.")
}

fn same_location(value: &serde_json::Value, directory: &str, workspace: Option<&str>) -> bool {
    let location = value.get("location");
    location
        .and_then(|location| location.get("directory"))
        .and_then(serde_json::Value::as_str)
        == Some(directory)
        && location
            .and_then(|location| location.get("workspaceID"))
            .and_then(serde_json::Value::as_str)
            == workspace
}

fn catalog_text(value: Option<&serde_json::Value>, limit: usize) -> Option<String> {
    let text = value?.as_str()?;
    (!text.is_empty() && text.encode_utf16().count() <= limit && text.len() <= limit * 4)
        .then(|| text.to_owned())
}

fn catalog_description(value: Option<&serde_json::Value>) -> Result<Option<String>, ()> {
    match value {
        None => Ok(None),
        Some(value) => catalog_text(Some(value), 512).map(Some).ok_or(()),
    }
}

fn catalog_rows<T>(
    value: Result<serde_json::Value, ()>,
    directory: &str,
    workspace: Option<&str>,
    (plural, singular, title): (&str, &str, &str),
    limit: usize,
    row: impl Fn(&serde_json::Map<String, serde_json::Value>) -> Option<T>,
) -> Result<Vec<T>, String> {
    let value = value.map_err(|()| format!("{title} could not be read."))?;
    let rows = value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            format!("The backend returned an invalid {singular} list. Refresh to retry.")
        })?;
    if !same_location(&value, directory, workspace) {
        return Err(format!(
            "The backend returned {plural} for a different location. Refresh to retry."
        ));
    }
    rows.iter()
        .map(|item| item.as_object().and_then(&row))
        .collect::<Option<Vec<T>>>()
        .map(|mut rows| {
            rows.truncate(limit);
            rows
        })
        .ok_or_else(|| format!("The backend returned an invalid {singular}. Refresh to retry."))
}

pub fn command_rows(
    commands: Result<serde_json::Value, ()>,
    directory: &str,
    workspace: Option<&str>,
    limit: usize,
) -> Result<Vec<CatalogCommand>, String> {
    catalog_rows(
        commands,
        directory,
        workspace,
        ("commands", "command", "Commands"),
        limit,
        |row| {
            Some(CatalogCommand {
                name: catalog_text(row.get("name"), 128)?,
                description: catalog_description(row.get("description")).ok()?,
            })
        },
    )
}

pub fn project_catalog(
    commands: Result<serde_json::Value, ()>,
    skills: Result<serde_json::Value, ()>,
    directory: &str,
    workspace: Option<&str>,
) -> ComposerCatalog {
    let commands = command_rows(commands, directory, workspace, 200);
    let skills = catalog_rows(
        skills,
        directory,
        workspace,
        ("skills", "skill", "Skills"),
        200,
        |row| {
            Some(CatalogSkill {
                slash: row.get("slash").and_then(serde_json::Value::as_bool) == Some(true),
                id: catalog_text(row.get("id"), 128)?,
                name: catalog_text(row.get("name"), 128)?,
                description: catalog_description(row.get("description")).ok()?,
            })
        },
    );
    let (commands, command_error) = match commands {
        Ok(rows) => (rows, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    let (skills, skill_error) = match skills {
        Ok(rows) => (rows, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    ComposerCatalog {
        directory: directory.into(),
        workspace: workspace.map(str::to_owned),
        commands,
        skills,
        command_error,
        skill_error,
        ..ComposerCatalog::default()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CatalogRead<'a> {
    Loading,
    Failed,
    Ready(&'a ComposerCatalog),
}

pub fn completion_status(
    trigger: &Trigger,
    items: usize,
    catalog: CatalogRead<'_>,
    files_failed: bool,
) -> Option<&'static str> {
    if items > 0 {
        return None;
    }
    if trigger.kind == TriggerKind::Command {
        return Some(match catalog {
            CatalogRead::Loading => "Gathering commands…",
            CatalogRead::Ready(c) if c.commands_loading => "Gathering commands…",
            CatalogRead::Ready(c) if c.command_error.is_none() => "Nothing matches",
            _ => "Commands unavailable — retry before sending.",
        });
    }
    let unavailable = "Suggestions unavailable — plain text still sends.";
    let mention_failed = trigger.kind == TriggerKind::Mention && files_failed;
    match catalog {
        CatalogRead::Failed => Some(unavailable),
        CatalogRead::Ready(c)
            if (trigger.kind == TriggerKind::Skill && c.skills_loading)
                || (trigger.kind == TriggerKind::Mention && c.agents_loading) =>
        {
            Some("Finding suggestions…")
        }
        CatalogRead::Ready(catalog)
            if trigger.kind == TriggerKind::Skill && catalog.skill_error.is_some() =>
        {
            Some(unavailable)
        }
        CatalogRead::Ready(catalog) if mention_failed && catalog.agents.is_empty() => {
            Some(unavailable)
        }
        CatalogRead::Loading if mention_failed => Some(unavailable),
        CatalogRead::Loading if trigger.kind != TriggerKind::Command => {
            Some("Finding suggestions…")
        }
        _ => Some("Nothing matches"),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Keyed {
    Handled,
    Choose(usize),
    Pass,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Completion {
    pub active: usize,
    token: Option<(TriggerKind, usize, String)>,
    dismissed: Option<(TriggerKind, usize)>,
}

impl Completion {
    pub fn update(&mut self, trigger: Option<&Trigger>) {
        if trigger.is_none() {
            self.dismissed = None;
        }
        let token = trigger.map(|trigger| (trigger.kind, trigger.start, trigger.query.clone()));
        if token != self.token {
            self.token = token;
            self.active = 0;
        }
    }

    pub fn is_open(&self, trigger: Option<&Trigger>) -> bool {
        trigger.is_some_and(|trigger| self.dismissed != Some((trigger.kind, trigger.start)))
    }

    pub fn chosen(&mut self, trigger: Option<&Trigger>) {
        self.dismissed = trigger.map(|trigger| (trigger.kind, trigger.start));
    }

    pub fn key(
        &mut self,
        key: &str,
        trigger: Option<&Trigger>,
        count: usize,
        composing: bool,
    ) -> Keyed {
        if !self.is_open(trigger) {
            return Keyed::Pass;
        }
        match key {
            "ArrowDown" | "ArrowUp" if count > 0 => {
                self.active = if key == "ArrowDown" {
                    (self.active + 1) % count
                } else {
                    (self.active + count - 1) % count
                };
                Keyed::Handled
            }
            "Enter" | "Tab" if self.active < count && !composing => Keyed::Choose(self.active),
            "Enter" if !composing => {
                self.chosen(trigger);
                Keyed::Handled
            }
            "Escape" => {
                self.chosen(trigger);
                Keyed::Handled
            }
            _ => Keyed::Pass,
        }
    }
}

pub fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        if units + ch.len_utf16() > utf16 {
            return index;
        }
        units += ch.len_utf16();
    }
    text.len()
}

pub fn utf16_offset(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())].encode_utf16().count()
}
