use serde_json::{Value, json};
use ycoding_protocol::domain_json::Domain;

use crate::artifact;
use crate::reasoning_markdown::{self, LinkTarget};
use crate::ui::{Message, MessagePart, Read};
use crate::workspace::{
    Lease, Revision, Source, Workspace, WorkspaceError, check_location, field, location_request,
    optional_text, session_params, session_scope, text, validate_directory, validate_session,
};

pub const MAX_PREVIEW_BYTES: usize = 512 * 1024;
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PATH_UTF16: usize = 1024;
pub const MAX_FIND_LIMIT: u32 = 20;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Screen {
    WorkspaceFiles,
    CompareRevisions,
    RestoreChanges,
    ArtifactViewer,
    McpApp,
}

impl Screen {
    pub const ALL: [Self; 5] = [
        Self::WorkspaceFiles,
        Self::CompareRevisions,
        Self::RestoreChanges,
        Self::ArtifactViewer,
        Self::McpApp,
    ];

    pub const fn id(self) -> u16 {
        match self {
            Self::WorkspaceFiles => 96,
            Self::CompareRevisions => 97,
            Self::RestoreChanges => 98,
            Self::ArtifactViewer => 99,
            Self::McpApp => 100,
        }
    }

    pub const fn panel_title(self) -> &'static str {
        match self {
            Self::ArtifactViewer => "Artifacts",
            _ => self.label(),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::WorkspaceFiles => "Workspace files",
            Self::CompareRevisions => "Compare revisions",
            Self::RestoreChanges => "Restore changes",
            Self::ArtifactViewer => "Artifact viewer",
            Self::McpApp => "MCP app",
        }
    }

    pub const fn from_id(id: u16) -> Option<Self> {
        match id {
            96 => Some(Self::WorkspaceFiles),
            97 => Some(Self::CompareRevisions),
            98 => Some(Self::RestoreChanges),
            99 => Some(Self::ArtifactViewer),
            100 => Some(Self::McpApp),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DataOrigin {
    LiveFile,
    CapturedTurn,
    VcsWorking,
    VcsBranch,
    ArtifactEntry,
    McpToolResult,
    Missing,
}

impl DataOrigin {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LiveFile => "Live file",
            Self::CapturedTurn => "Captured turn",
            Self::VcsWorking => "Working tree",
            Self::VcsBranch => "Branch diff",
            Self::ArtifactEntry => "Task artifact",
            Self::McpToolResult => "Completed MCP tool result",
            Self::Missing => "Missing",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scope {
    pub revision: Revision,
    pub session_id: String,
    pub directory: String,
    pub workspace: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileItem {
    pub path: String,
    pub directory: bool,
    pub origin: DataOrigin,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilePreview {
    pub path: String,
    pub byte_count: usize,
    pub text: Option<String>,
    pub truncated: bool,
    pub binary: bool,
    pub picture: Option<(&'static str, Vec<u8>)>,
    pub origin: DataOrigin,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RevisionMode {
    #[default]
    Captured,
    Working,
    Branch,
}

impl RevisionMode {
    pub const ALL: [Self; 3] = [Self::Captured, Self::Working, Self::Branch];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Captured => "Captured",
            Self::Working => "Working",
            Self::Branch => "Branch",
        }
    }

    pub const fn wire_mode(self) -> Option<&'static str> {
        match self {
            Self::Captured => None,
            Self::Working => Some("working"),
            Self::Branch => Some("branch"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DiffLayout {
    #[default]
    Split,
    Unified,
}

impl DiffLayout {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Split => "Split",
            Self::Unified => "Unified",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffFile {
    pub path: String,
    pub status: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub patch: Option<String>,
    pub origin: DataOrigin,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffSnapshot {
    pub mode: RevisionMode,
    pub branch_current: Option<String>,
    pub branch_default: Option<String>,
    pub files: Vec<DiffFile>,
    pub origin: DataOrigin,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevertBoundary {
    pub session_id: String,
    pub message_id: String,
    pub label: String,
    pub expected_revert: Option<String>,
    pub affected_files: Vec<String>,
    pub origin: DataOrigin,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpAppTarget {
    pub session_id: String,
    pub message_id: String,
    pub call_id: String,
    pub tool_name: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct McpAppCsp {
    pub connect_domains: Vec<String>,
    pub resource_domains: Vec<String>,
    pub frame_domains: Vec<String>,
    pub base_uri_domains: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct McpAppPermissions {
    pub camera: bool,
    pub microphone: bool,
    pub geolocation: bool,
    pub clipboard_write: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpAppData {
    pub resource_uri: String,
    pub html: String,
    pub tool: String,
    pub input_text: String,
    pub output_text: String,
    pub csp: McpAppCsp,
    pub permissions: McpAppPermissions,
    pub prefers_border: Option<bool>,
    pub origin: DataOrigin,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum McpAppMode {
    #[default]
    Interactive,
    Text,
}

impl McpAppMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Interactive => "Interactive",
            Self::Text => "Text",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub revision: Option<Revision>,
    pub session_id: Option<String>,
    pub token: u64,
    pending: Vec<(u64, Command)>,
    pub folder: String,
    pub query: String,
    pub entries: Read<Vec<FileItem>>,
    pub selected_path: Option<String>,
    pub preview: Read<FilePreview>,
    pub open_status: Option<String>,
    pub working_diff: Read<DiffSnapshot>,
    pub branch_diff: Read<DiffSnapshot>,
    pub restore_busy: bool,
    pub staged: Option<(String, Read<StagedRestore>)>,
    pub restore_status: Option<String>,
    pub restore_error: Option<String>,
    pub mcp_target: Option<McpAppTarget>,
    pub mcp_view: Read<Option<McpAppData>>,
}

impl State {
    pub fn begin(&mut self, command: &Command) -> Option<u64> {
        if self
            .pending
            .iter()
            .any(|(_, prior)| prior.conflicts(command))
        {
            return None;
        }
        self.reset_for_scope(command.revision(), command.session_id());
        self.pending
            .retain(|(_, prior)| !prior.replaced_by(command));
        let token = self.next_token();
        self.pending.push((token, command.clone()));
        match command {
            Command::ListDir { .. } | Command::FindFiles { .. } => {
                self.entries = Read::Loading;
            }
            Command::ReadFile { path, .. } => {
                self.selected_path = Some(path.clone());
                self.open_status = None;
                self.preview = Read::Loading;
            }
            Command::LoadVcsDiff {
                mode: RevisionMode::Working,
                ..
            } => self.working_diff = Read::Loading,
            Command::LoadVcsDiff {
                mode: RevisionMode::Branch,
                ..
            } => self.branch_diff = Read::Loading,
            Command::StageRevert { .. }
            | Command::CommitRevert { .. }
            | Command::ClearRevert { .. } => {
                self.restore_busy = true;
                self.restore_status = None;
                self.restore_error = None;
            }
            Command::ReadStaged { message_id, .. } => {
                self.staged = Some((message_id.clone(), Read::Loading));
            }
            Command::LoadMcpApp { target, .. } => {
                self.mcp_target = Some(target.clone());
                self.mcp_view = Read::Loading;
            }
            Command::OpenHtml { .. } | Command::LoadVcsDiff { .. } => {}
        }
        Some(token)
    }

    pub fn reset_for_scope(&mut self, revision: Revision, session_id: &str) {
        if self.revision == Some(revision) && self.session_id.as_deref() == Some(session_id) {
            return;
        }
        self.pending.retain(|(_, prior)| prior.is_mutation());
        let restore_busy = self.pending.iter().any(|(_, prior)| {
            prior.revision() == revision
                && prior.session_id() == session_id
                && !matches!(prior, Command::OpenHtml { .. })
        });
        *self = Self {
            pending: std::mem::take(&mut self.pending),
            restore_busy,
            revision: Some(revision),
            session_id: Some(session_id.to_owned()),
            token: self.token.wrapping_add(1),
            ..Self::default()
        };
    }

    pub fn next_token(&mut self) -> u64 {
        self.token = self.token.wrapping_add(1);
        self.token
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    ListDir {
        revision: Revision,
        session_id: String,
        subpath: String,
    },
    FindFiles {
        revision: Revision,
        session_id: String,
        query: String,
    },
    ReadFile {
        revision: Revision,
        session_id: String,
        path: String,
    },
    OpenHtml {
        revision: Revision,
        session_id: String,
        path: String,
    },
    LoadVcsDiff {
        revision: Revision,
        session_id: String,
        mode: RevisionMode,
    },
    StageRevert {
        revision: Revision,
        session_id: String,
        message_id: String,
        expected_revert: Option<String>,
    },
    CommitRevert {
        revision: Revision,
        session_id: String,
        expected_revert: String,
    },
    ClearRevert {
        revision: Revision,
        session_id: String,
        expected_revert: String,
    },
    ReadStaged {
        revision: Revision,
        session_id: String,
        message_id: String,
    },
    LoadMcpApp {
        revision: Revision,
        target: McpAppTarget,
    },
}

impl Command {
    fn conflicts(&self, next: &Self) -> bool {
        if self.revision() != next.revision() || self.session_id() != next.session_id() {
            return false;
        }
        match (self, next) {
            (Self::OpenHtml { .. }, _) | (_, Self::OpenHtml { .. }) => self == next,
            _ => self.is_mutation() && next.is_mutation(),
        }
    }

    fn replaced_by(&self, next: &Self) -> bool {
        match (self, next) {
            (
                Self::ListDir { .. } | Self::FindFiles { .. },
                Self::ListDir { .. } | Self::FindFiles { .. },
            )
            | (Self::ReadFile { .. }, Self::ReadFile { .. })
            | (Self::LoadMcpApp { .. }, Self::LoadMcpApp { .. })
            | (Self::ReadStaged { .. }, Self::ReadStaged { .. }) => true,
            (Self::LoadVcsDiff { mode, .. }, Self::LoadVcsDiff { mode: other, .. }) => {
                mode == other
            }
            _ => false,
        }
    }

    pub const fn is_mutation(&self) -> bool {
        matches!(
            self,
            Self::OpenHtml { .. }
                | Self::StageRevert { .. }
                | Self::CommitRevert { .. }
                | Self::ClearRevert { .. }
        )
    }

    pub fn revision(&self) -> Revision {
        match self {
            Self::ListDir { revision, .. }
            | Self::FindFiles { revision, .. }
            | Self::ReadFile { revision, .. }
            | Self::OpenHtml { revision, .. }
            | Self::LoadVcsDiff { revision, .. }
            | Self::StageRevert { revision, .. }
            | Self::CommitRevert { revision, .. }
            | Self::ClearRevert { revision, .. }
            | Self::ReadStaged { revision, .. }
            | Self::LoadMcpApp { revision, .. } => *revision,
        }
    }

    pub fn session_id(&self) -> &str {
        match self {
            Self::ListDir { session_id, .. }
            | Self::FindFiles { session_id, .. }
            | Self::ReadFile { session_id, .. }
            | Self::OpenHtml { session_id, .. }
            | Self::LoadVcsDiff { session_id, .. }
            | Self::StageRevert { session_id, .. }
            | Self::CommitRevert { session_id, .. }
            | Self::ClearRevert { session_id, .. }
            | Self::ReadStaged { session_id, .. } => session_id,
            Self::LoadMcpApp { target, .. } => &target.session_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Entries {
        folder: String,
        query: String,
        result: Result<Vec<FileItem>, String>,
    },
    FilePreview {
        path: String,
        result: Result<FilePreview, String>,
    },
    HtmlOpened {
        path: String,
        result: Result<(), String>,
    },
    VcsDiff {
        mode: RevisionMode,
        result: Result<DiffSnapshot, String>,
    },
    RevertStaged {
        message_id: String,
        result: Result<String, String>,
    },
    RevertCommitted {
        result: Result<(), String>,
    },
    RevertCleared {
        result: Result<String, String>,
    },
    McpAppLoaded {
        target: McpAppTarget,
        result: Result<Option<Box<McpAppData>>, String>,
    },
    StagedRead {
        message_id: String,
        result: Result<StagedRestore, String>,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StagedRestore {
    pub restored: Vec<String>,
    pub skipped: Vec<(String, String)>,
}

fn staged_restore(session: &Value, message_id: &str) -> Result<StagedRestore, String> {
    let revert = &session["revert"];
    if revert["messageID"].as_str() != Some(message_id) {
        return Err("The staged restore changed. Refresh before committing.".to_owned());
    }
    let rows = |name: &str| revert[name].as_array().into_iter().flatten();
    let value = |row: &Value, name: &str| {
        row[name]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "The staged restore did not name its files.".to_owned())
    };
    Ok(StagedRestore {
        restored: rows("files")
            .map(|row| value(row, "file"))
            .collect::<Result<_, _>>()?,
        skipped: rows("skipped")
            .map(|row| -> Result<(String, String), String> {
                Ok((value(row, "file")?, value(row, "reason")?))
            })
            .collect::<Result<_, String>>()?,
    })
}

pub fn validate_relative_path(path: &str) -> Result<&str, &'static str> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("Enter a file path.");
    }
    if trimmed.encode_utf16().count() > MAX_PATH_UTF16 {
        return Err("File path is too long.");
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\0')
        || trimmed.chars().any(char::is_control)
        || trimmed
            .split(['/', '\\'])
            .any(|part| part == ".." || part == ".")
    {
        return Err("Path must stay inside the Session directory.");
    }
    Ok(trimmed)
}

pub fn validate_folder_path(path: &str) -> Result<Option<&str>, &'static str> {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Ok(None);
    }
    validate_relative_path(trimmed).map(Some)
}

pub fn parent_folder(path: &str) -> Option<String> {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rsplit_once('/') {
        Some((parent, _)) => Some(parent.to_owned()),
        None => Some(String::new()),
    }
}

pub fn folder_breadcrumbs(folder: &str) -> Vec<(String, String)> {
    let mut crumbs = vec![("Root".to_owned(), String::new())];
    let trimmed = folder.trim().trim_matches('/');
    if trimmed.is_empty() {
        return crumbs;
    }
    let mut current = String::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            continue;
        }
        if !current.is_empty() {
            current.push('/');
        }
        current.push_str(segment);
        crumbs.push((segment.to_owned(), current.clone()));
    }
    crumbs
}

pub fn file_kind_label(path: &str, directory: bool) -> &'static str {
    if directory {
        return "Folder";
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((_, ext)) = name.rsplit_once('.') else {
        return "File";
    };
    match ext.to_ascii_lowercase().as_str() {
        "ts" | "tsx" | "mts" | "cts" => "TypeScript",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "css" | "scss" | "sass" | "less" => "CSS",
        "md" | "markdown" | "mdx" => "Markdown",
        "rs" => "Rust",
        "json" | "jsonc" => "JSON",
        "toml" => "TOML",
        "yaml" | "yml" => "YAML",
        "html" | "htm" | "xhtml" => "HTML",
        "svg" => "SVG",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" => "Image",
        "wav" | "mp3" | "ogg" | "m4a" | "flac" => "Audio",
        "mp4" | "webm" | "mov" | "mkv" => "Video",
        "sh" | "bash" | "zsh" | "fish" => "Shell",
        "py" | "pyi" => "Python",
        "go" => "Go",
        "proto" => "Protobuf",
        "txt" | "log" | "csv" | "tsv" => "Text",
        _ => "File",
    }
}

pub fn diff_totals(files: &[DiffFile]) -> (Option<u64>, Option<u64>) {
    let mut add = 0u64;
    let mut del = 0u64;
    let mut saw_add = false;
    let mut saw_del = false;
    for file in files {
        if let Some(count) = file.additions {
            add = add.saturating_add(count);
            saw_add = true;
        }
        if let Some(count) = file.deletions {
            del = del.saturating_add(count);
            saw_del = true;
        }
    }
    (saw_add.then_some(add), saw_del.then_some(del))
}

pub fn combined_diff_patch(files: &[DiffFile]) -> Option<String> {
    let mut chunks = Vec::new();
    for file in files {
        let Some(patch) = file.patch.as_deref() else {
            continue;
        };
        let trimmed = patch.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("--- ") || trimmed.starts_with("diff --git ") {
            chunks.push(trimmed.to_owned());
        } else {
            chunks.push(format!("--- a/{0}\n+++ b/{0}\n{trimmed}", file.path));
        }
    }
    (!chunks.is_empty()).then(|| chunks.join("\n\n"))
}

pub fn managed_artifact_links(
    messages: &[Message],
    session_directory: Option<&str>,
) -> Vec<String> {
    let mut found = Vec::new();
    let mut push_from_text = |text: &str| {
        let (_, links) = reasoning_markdown::plain_text_links(text);
        for link in links {
            if let LinkTarget::File { path, line, .. } = link.target
                && artifact::is_managed_artifact_link(&path, line, session_directory)
                && !found.iter().any(|existing| existing == &path)
            {
                found.push(path);
            }
        }
    };
    for message in messages {
        push_from_text(&message.text);
        for part in &message.parts {
            match part {
                MessagePart::Text(text) | MessagePart::Reply { text, .. } => {
                    push_from_text(text);
                }
                MessagePart::Tool {
                    status,
                    content,
                    result,
                    ..
                } if status == "completed" => {
                    for text in content {
                        push_from_text(text);
                    }
                    if let Some(text) = result {
                        push_from_text(text);
                    }
                }
                _ => {}
            }
        }
    }
    found
}

pub fn mcp_reference_text(target: &McpAppTarget) -> String {
    format!(
        "{} · {} · {}",
        target.tool_name, target.call_id, target.message_id
    )
}

pub fn can_open_html_path(path: &str) -> bool {
    let trimmed = path.trim();
    if validate_relative_path(trimmed).is_err() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm")
}

fn picture_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

pub fn decode_file_preview(path: &str, bytes: &[u8]) -> FilePreview {
    let total = bytes.len();
    let slice = if total > MAX_PREVIEW_BYTES {
        &bytes[..MAX_PREVIEW_BYTES]
    } else {
        bytes
    };
    let truncated = total > MAX_PREVIEW_BYTES;
    if !truncated && let Some(mime) = picture_mime(bytes) {
        return FilePreview {
            path: path.to_owned(),
            byte_count: total,
            text: None,
            truncated,
            binary: true,
            picture: Some((mime, bytes.to_vec())),
            origin: DataOrigin::LiveFile,
        };
    }
    if slice.contains(&0) {
        return FilePreview {
            path: path.to_owned(),
            byte_count: total,
            text: None,
            truncated,
            binary: true,
            picture: None,
            origin: DataOrigin::LiveFile,
        };
    }
    match std::str::from_utf8(slice) {
        Ok(content) => FilePreview {
            path: path.to_owned(),
            byte_count: total,
            text: Some(content.to_owned()),
            truncated,
            binary: false,
            picture: None,
            origin: DataOrigin::LiveFile,
        },
        Err(err) if truncated && err.error_len().is_none() && err.valid_up_to() > 0 => {
            let valid = std::str::from_utf8(&slice[..err.valid_up_to()]).unwrap_or_default();
            FilePreview {
                path: path.to_owned(),
                byte_count: total,
                text: Some(valid.to_owned()),
                truncated: true,
                binary: false,
                picture: None,
                origin: DataOrigin::LiveFile,
            }
        }
        Err(_) => FilePreview {
            path: path.to_owned(),
            byte_count: total,
            text: None,
            truncated,
            binary: true,
            picture: None,
            origin: DataOrigin::LiveFile,
        },
    }
}

pub fn parse_file_items(
    value: &Value,
    directory: &str,
    workspace: Option<&str>,
) -> Result<Vec<FileItem>, &'static str> {
    check_location(value, directory, workspace)
        .map_err(|_| "The backend returned files for a different location. Refresh to retry.")?;
    let rows = field(value, "data")
        .and_then(|v| {
            v.as_array()
                .ok_or(WorkspaceError::Read("Invalid file list."))
        })
        .map_err(|_| "The backend returned an invalid file list.")?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let raw_path = text(row, "path").map_err(|_| "File entry is missing its path.")?;
        let path = validate_relative_path(raw_path)?;
        let kind = text(row, "type").map_err(|_| "File entry is missing its type.")?;
        let directory = match kind {
            "file" => false,
            "directory" => true,
            _ => return Err("File entry has an unsupported type."),
        };
        items.push(FileItem {
            path: path.to_owned(),
            directory,
            origin: DataOrigin::LiveFile,
        });
    }
    Ok(items)
}

pub fn parse_vcs_diff(
    mode: RevisionMode,
    branches: &Value,
    status: &[Value],
    diffs: &[Value],
) -> DiffSnapshot {
    let origin = match mode {
        RevisionMode::Captured => DataOrigin::CapturedTurn,
        RevisionMode::Working => DataOrigin::VcsWorking,
        RevisionMode::Branch => DataOrigin::VcsBranch,
    };
    let branch_current = branches
        .get("current")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let branch_default = branches
        .get("default")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let mut by_path: std::collections::BTreeMap<String, DiffFile> =
        std::collections::BTreeMap::new();
    for item in status.iter().filter(|_| mode == RevisionMode::Working) {
        let Some(path) = item.get("file").and_then(Value::as_str) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        by_path.insert(
            path.to_owned(),
            DiffFile {
                path: path.to_owned(),
                status: item
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                additions: item.get("additions").and_then(Value::as_u64),
                deletions: item.get("deletions").and_then(Value::as_u64),
                patch: None,
                origin,
            },
        );
    }
    for item in diffs {
        let Some(path) = item.get("file").and_then(Value::as_str) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let patch = item
            .get("patch")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let status = item
            .get("status")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let additions = item.get("additions").and_then(Value::as_u64);
        let deletions = item.get("deletions").and_then(Value::as_u64);
        let entry = by_path.entry(path.to_owned()).or_insert(DiffFile {
            path: path.to_owned(),
            status: None,
            additions: None,
            deletions: None,
            patch: None,
            origin,
        });
        if status.is_some() {
            entry.status = status;
        }
        if additions.is_some() {
            entry.additions = additions;
        }
        if deletions.is_some() {
            entry.deletions = deletions;
        }
        if patch.is_some() {
            entry.patch = patch;
        }
    }
    DiffSnapshot {
        mode,
        branch_current,
        branch_default,
        files: by_path.into_values().collect(),
        origin,
    }
}

pub fn validate_stage(
    running: bool,
    current_revert: Option<&str>,
    expected_revert: Option<&str>,
    message_id: &str,
) -> Result<(), &'static str> {
    if running {
        return Err("Stop the running Session before staging a restore.");
    }
    if message_id.trim().is_empty() {
        return Err("Select a real turn boundary before staging a restore.");
    }
    if current_revert != expected_revert {
        return Err("The staged revert changed. Refresh before staging.");
    }
    Ok(())
}

pub fn validate_commit(
    running: bool,
    current_revert: Option<&str>,
    expected_revert: &str,
) -> Result<(), &'static str> {
    if running {
        return Err("Stop the running Session before committing a restore.");
    }
    if expected_revert.trim().is_empty() {
        return Err("No staged restore boundary is selected.");
    }
    if current_revert != Some(expected_revert) {
        return Err("The staged revert changed. Refresh before committing.");
    }
    Ok(())
}

pub fn validate_clear(
    running: bool,
    current_revert: Option<&str>,
    expected_revert: &str,
) -> Result<(), &'static str> {
    if running {
        return Err("Stop the running Session before clearing a staged restore.");
    }
    if expected_revert.trim().is_empty() {
        return Err("No staged restore boundary is selected.");
    }
    if current_revert != Some(expected_revert) {
        return Err("The staged revert changed. Refresh before clearing.");
    }
    Ok(())
}

pub fn completed_mcp_targets(session_id: &str, messages: &[Message]) -> Vec<McpAppTarget> {
    if session_id.trim().is_empty() {
        return Vec::new();
    }
    let mut targets = Vec::new();
    for message in messages {
        if message.id.trim().is_empty() {
            continue;
        }
        for part in &message.parts {
            if let MessagePart::Tool {
                id, name, status, ..
            } = part
                && status == "completed"
                && !id.trim().is_empty()
                && !name.trim().is_empty()
            {
                targets.push(McpAppTarget {
                    session_id: session_id.to_owned(),
                    message_id: message.id.clone(),
                    call_id: id.clone(),
                    tool_name: name.clone(),
                });
            }
        }
    }
    targets
}

fn domain_field<'a>(value: &'a Domain, name: &str) -> Option<&'a Domain> {
    let Domain::Object(entries) = value else {
        return None;
    };
    entries
        .iter()
        .find(|(key, _)| key.iter().copied().eq(name.encode_utf16()))
        .map(|(_, value)| value)
}

fn domain_text(value: &Domain) -> Result<String, &'static str> {
    let Domain::Text(units) = value else {
        return Err("Expected text field in MCP app payload.");
    };
    String::from_utf16(units).map_err(|_| "Invalid UTF-16 text in MCP app payload.")
}

fn domain_text_list(value: Option<&Domain>) -> Vec<String> {
    match value {
        Some(Domain::List(items)) => items
            .iter()
            .filter_map(|item| domain_text(item).ok())
            .collect(),
        _ => Vec::new(),
    }
}

fn domain_bool(value: Option<&Domain>) -> bool {
    matches!(value, Some(Domain::Bool(true)))
}

fn domain_preview_text(value: Option<&Domain>) -> String {
    match value {
        None | Some(Domain::Null) => String::new(),
        Some(Domain::Text(units)) => String::from_utf16_lossy(units),
        Some(Domain::Bool(flag)) => flag.to_string(),
        Some(Domain::Number(number)) => number.to_string(),
        Some(Domain::Bytes(bytes)) => format!("<{} bytes>", bytes.len()),
        Some(Domain::List(items)) => {
            let rendered: Vec<String> = items
                .iter()
                .map(|item| domain_preview_text(Some(item)))
                .collect();
            format!("[{}]", rendered.join(", "))
        }
        Some(Domain::Object(entries)) => {
            let rendered: Vec<String> = entries
                .iter()
                .map(|(k, v)| {
                    format!(
                        "{}: {}",
                        String::from_utf16_lossy(k),
                        domain_preview_text(Some(v))
                    )
                })
                .collect();
            format!("{{{}}}", rendered.join(", "))
        }
    }
}

pub fn parse_mcp_app_view(value: &Domain) -> Result<Option<McpAppData>, &'static str> {
    let Some(data) = domain_field(value, "data") else {
        return Ok(None);
    };
    if matches!(data, Domain::Null) {
        return Ok(None);
    }
    let resource_uri = domain_text(
        domain_field(data, "resourceUri").ok_or("MCP app payload is missing resourceUri.")?,
    )?;
    let html = domain_text(domain_field(data, "html").ok_or("MCP app payload is missing html.")?)?;
    let tool = domain_text(domain_field(data, "tool").ok_or("MCP app payload is missing tool.")?)?;
    let input_text = domain_preview_text(domain_field(data, "input"));
    let output_text = domain_preview_text(domain_field(data, "output"));
    let csp = match domain_field(data, "csp") {
        Some(csp) => McpAppCsp {
            connect_domains: domain_text_list(domain_field(csp, "connectDomains")),
            resource_domains: domain_text_list(domain_field(csp, "resourceDomains")),
            frame_domains: domain_text_list(domain_field(csp, "frameDomains")),
            base_uri_domains: domain_text_list(domain_field(csp, "baseUriDomains")),
        },
        None => McpAppCsp::default(),
    };
    let permissions = match domain_field(data, "permissions") {
        Some(perms) => McpAppPermissions {
            camera: domain_bool(domain_field(perms, "camera")),
            microphone: domain_bool(domain_field(perms, "microphone")),
            geolocation: domain_bool(domain_field(perms, "geolocation")),
            clipboard_write: domain_bool(domain_field(perms, "clipboardWrite")),
        },
        None => McpAppPermissions::default(),
    };
    let prefers_border = match domain_field(data, "prefersBorder") {
        Some(Domain::Bool(flag)) => Some(*flag),
        _ => None,
    };
    Ok(Some(McpAppData {
        resource_uri,
        html,
        tool,
        input_text,
        output_text,
        csp,
        permissions,
        prefers_border,
        origin: DataOrigin::McpToolResult,
    }))
}

pub fn apply_outcome(
    state: &mut State,
    active_revision: Option<Revision>,
    active_session: Option<&str>,
    command_revision: Revision,
    command_session: &str,
    token: u64,
    outcome: Outcome,
) -> bool {
    let Some(index) = state.pending.iter().position(|(id, command)| {
        *id == token
            && command.revision() == command_revision
            && command.session_id() == command_session
    }) else {
        return false;
    };
    if active_revision != Some(command_revision) || active_session != Some(command_session) {
        state.pending.swap_remove(index);
        if state.revision == Some(command_revision)
            && state.session_id.as_deref() == Some(command_session)
        {
            state.revision = None;
        }
        return false;
    }
    state.pending.swap_remove(index);
    if state.revision != Some(command_revision)
        || state.session_id.as_deref() != Some(command_session)
    {
        return false;
    }
    match outcome {
        Outcome::Entries {
            folder,
            query,
            result,
        } => {
            state.folder = folder;
            state.query = query;
            state.entries = match result {
                Ok(items) => Read::Ready(items),
                Err(error) => Read::Failed(error),
            };
        }
        Outcome::FilePreview { path, result } => {
            state.selected_path = Some(path);
            state.preview = match result {
                Ok(preview) => Read::Ready(preview),
                Err(error) => Read::Failed(error),
            };
        }
        Outcome::HtmlOpened { path, result } => {
            if state.selected_path.as_deref() != Some(path.as_str()) {
                return false;
            }
            state.open_status = Some(match result {
                Ok(()) => format!("Opened {path} on this machine."),
                Err(error) => error,
            });
        }
        Outcome::VcsDiff { mode, result } => {
            let slot = match mode {
                RevisionMode::Working => &mut state.working_diff,
                RevisionMode::Branch => &mut state.branch_diff,
                RevisionMode::Captured => return false,
            };
            *slot = match result {
                Ok(snapshot) => Read::Ready(snapshot),
                Err(error) => Read::Failed(error),
            };
        }
        Outcome::RevertStaged { message_id, result } => {
            state.restore_busy = false;
            match result {
                Ok(report) => {
                    state.restore_error = None;
                    state.restore_status =
                        Some(format!("Staged restore at {message_id}. {report}"));
                }
                Err(error) => {
                    state.restore_status = None;
                    state.restore_error = Some(error);
                }
            }
        }
        Outcome::RevertCommitted { result } => {
            state.restore_busy = false;
            match result {
                Ok(()) => {
                    state.restore_error = None;
                    state.restore_status = Some("Restore committed.".to_owned());
                }
                Err(error) => {
                    state.restore_status = None;
                    state.restore_error = Some(error);
                }
            }
        }
        Outcome::RevertCleared { result } => {
            state.restore_busy = false;
            match result {
                Ok(report) => {
                    state.restore_error = None;
                    state.restore_status = Some(report);
                }
                Err(error) => {
                    state.restore_status = None;
                    state.restore_error = Some(error);
                }
            }
        }
        Outcome::StagedRead { message_id, result } => {
            let Some((current, staged)) = &mut state.staged else {
                return false;
            };
            if *current != message_id {
                return false;
            }
            *staged = match result {
                Ok(restore) => Read::Ready(restore),
                Err(error) => Read::Failed(error),
            };
        }
        Outcome::McpAppLoaded { target, result } => {
            state.mcp_target = Some(target);
            state.mcp_view = match result {
                Ok(view) => Read::Ready(view.map(|data| *data)),
                Err(error) => Read::Failed(error),
            };
        }
    }
    true
}

fn d_text(value: &str) -> Domain {
    Domain::Text(value.encode_utf16().collect())
}

fn d_obj(entries: Vec<(&str, Domain)>) -> Domain {
    Domain::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.encode_utf16().collect(), v))
            .collect(),
    )
}

fn pick_fields(value: &Value, keys: &[&str]) -> Value {
    let mut map = serde_json::Map::new();
    for key in keys {
        if let Some(entry) = value.get(*key) {
            map.insert((*key).to_owned(), entry.clone());
        }
    }
    Value::Object(map)
}

async fn scoped_location(
    workspace: &Workspace,
    lease: &Lease,
    session_id: &str,
) -> Result<(String, Option<String>), WorkspaceError> {
    validate_session(session_id)?;
    let (directory, workspace_id) = workspace
        .source_at(lease, &Source::Session(session_id.to_owned()))
        .await?;
    validate_directory(&directory)?;
    Ok((directory, workspace_id))
}

pub async fn session_branch(
    workspace: &Workspace,
    revision: u64,
    session_id: &str,
) -> Option<String> {
    let lease = workspace.lease(Some(revision), false).ok()?;
    let (directory, ws) = scoped_location(workspace, &lease, session_id).await.ok()?;
    let (scope, query) = location_request(&directory, ws.as_deref());
    let response = workspace
        .read(&lease, "vcs.branch", scope, json!({"query": query}))
        .await
        .ok()?;
    check_location(&response, &directory, ws.as_deref()).ok()?;
    response
        .get("data")?
        .get("current")?
        .as_str()
        .filter(|branch| !branch.is_empty())
        .map(str::to_owned)
}

pub async fn execute(workspace: &Workspace, command: Command) -> Outcome {
    match command {
        Command::ListDir {
            revision,
            session_id,
            subpath,
        } => {
            let folder = subpath.trim().trim_matches('/').to_owned();
            let result = async {
                let valid = validate_folder_path(&folder).map_err(str::to_owned)?;
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                let (directory, ws) = scoped_location(workspace, &lease, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                let (scope, mut input) = location_request(&directory, ws.as_deref());
                if let Some(path) = valid {
                    input["path"] = json!(path);
                }
                let response = workspace
                    .read(&lease, "fs.list", scope, json!({"query": input}))
                    .await
                    .map_err(|e| e.to_string())?;
                parse_file_items(&response, &directory, ws.as_deref()).map_err(str::to_owned)
            }
            .await;
            Outcome::Entries {
                folder,
                query: String::new(),
                result,
            }
        }
        Command::FindFiles {
            revision,
            session_id,
            query,
        } => {
            let result = async {
                if let Some(problem) = crate::slash::file_query_problem(&query) {
                    return Err(problem.to_owned());
                }
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                let (directory, ws) = scoped_location(workspace, &lease, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                let (scope, mut input) = location_request(&directory, ws.as_deref());
                input["query"] = json!(query);
                input["limit"] = json!(MAX_FIND_LIMIT);
                let response = workspace
                    .read(&lease, "fs.find", scope, json!({"query": input}))
                    .await
                    .map_err(|e| e.to_string())?;
                parse_file_items(&response, &directory, ws.as_deref()).map_err(str::to_owned)
            }
            .await;
            Outcome::Entries {
                folder: String::new(),
                query,
                result,
            }
        }
        Command::ReadFile {
            revision,
            session_id,
            path,
        } => {
            let result = async {
                let valid = validate_relative_path(&path).map_err(str::to_owned)?;
                validate_session(&session_id).map_err(|e| e.to_string())?;
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                let payload = d_obj(vec![(
                    "params",
                    d_obj(vec![
                        ("sessionID", d_text(&session_id)),
                        ("path", d_text(valid)),
                    ]),
                )]);
                let response = workspace
                    .call_domain(
                        &lease,
                        "session.file.read",
                        session_scope(&session_id),
                        payload,
                        false,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let Some(Domain::Bytes(bytes)) = domain_field(&response, "data") else {
                    return Err("The backend returned unreadable file bytes.".to_owned());
                };
                if bytes.len() > MAX_FILE_BYTES {
                    return Err("File exceeds 4 MiB limit.".to_owned());
                }
                Ok(decode_file_preview(valid, bytes))
            }
            .await;
            Outcome::FilePreview { path, result }
        }
        Command::OpenHtml {
            revision,
            session_id,
            path,
        } => {
            let result = async {
                if !can_open_html_path(&path) {
                    return Err("Only regular .html and .htm files can be opened.".to_owned());
                }
                validate_session(&session_id).map_err(|e| e.to_string())?;
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                workspace
                    .mutate(
                        &lease,
                        "session.file.open",
                        session_scope(&session_id),
                        json!({"params":{"sessionID":session_id,"path":path}}),
                    )
                    .await
                    .map(drop)
                    .map_err(|e| e.to_string())
            }
            .await;
            Outcome::HtmlOpened { path, result }
        }
        Command::LoadVcsDiff {
            revision,
            session_id,
            mode,
        } => {
            let result = async {
                let wire_mode = mode
                    .wire_mode()
                    .ok_or_else(|| "Captured diffs come from the Session transcript.".to_owned())?;
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                let (directory, ws) = scoped_location(workspace, &lease, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                let (scope, query) = location_request(&directory, ws.as_deref());
                let mut diff_query = query.clone();
                diff_query["mode"] = json!(wire_mode);
                let (branch, status, diff) = futures_util::try_join!(
                    workspace.read(&lease, "vcs.branch", scope.clone(), json!({"query":query})),
                    workspace.read(&lease, "vcs.status", scope.clone(), json!({"query":query})),
                    workspace.read(&lease, "vcs.diff", scope, json!({"query":diff_query})),
                )
                .map_err(|e| e.to_string())?;
                for response in [&branch, &status, &diff] {
                    check_location(response, &directory, ws.as_deref())
                        .map_err(|e| e.to_string())?;
                }
                let branches = pick_fields(
                    field(&branch, "data").map_err(|e| e.to_string())?,
                    &["current", "default"],
                );
                let status_items: Vec<Value> = field(&status, "data")
                    .and_then(|v| {
                        v.as_array()
                            .ok_or(WorkspaceError::Read("Invalid VCS status."))
                    })
                    .map_err(|e| e.to_string())?
                    .iter()
                    .map(|item| pick_fields(item, &["file", "additions", "deletions", "status"]))
                    .collect();
                let diff_items: Vec<Value> = field(&diff, "data")
                    .and_then(|v| {
                        v.as_array()
                            .ok_or(WorkspaceError::Read("Invalid VCS diff."))
                    })
                    .map_err(|e| e.to_string())?
                    .iter()
                    .map(|item| {
                        pick_fields(item, &["file", "additions", "deletions", "status", "patch"])
                    })
                    .collect();
                Ok(parse_vcs_diff(mode, &branches, &status_items, &diff_items))
            }
            .await;
            Outcome::VcsDiff { mode, result }
        }
        Command::StageRevert {
            revision,
            session_id,
            message_id,
            expected_revert,
        } => {
            let result = async {
                validate_session(&session_id).map_err(|e| e.to_string())?;
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                let record = workspace
                    .session_at(&lease, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                let running = workspace
                    .running_at(&lease, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                validate_stage(
                    running,
                    record.item.revert.as_deref(),
                    expected_revert.as_deref(),
                    &message_id,
                )
                .map_err(str::to_owned)?;
                let response = workspace
                    .mutate(
                        &lease,
                        "session.revert.stage",
                        session_scope(&session_id),
                        json!({"params":{"sessionID":session_id},"payload":{"messageID":message_id,"files":true}}),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let data = field(&response, "data").map_err(|e| e.to_string())?;
                let confirmed = optional_text(data, "messageID")
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| "Backend did not confirm the staged messageID.".to_owned())?;
                if confirmed != message_id {
                    return Err("Backend confirmed a different restore boundary.".to_owned());
                }
                Ok(ycoding_client::wording::revert_report(true, data))
            }
            .await;
            Outcome::RevertStaged { message_id, result }
        }
        Command::CommitRevert {
            revision,
            session_id,
            expected_revert,
        } => {
            let result = async {
                validate_session(&session_id).map_err(|e| e.to_string())?;
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                let record = workspace
                    .session_at(&lease, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                let running = workspace
                    .running_at(&lease, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                validate_commit(running, record.item.revert.as_deref(), &expected_revert)
                    .map_err(str::to_owned)?;
                workspace
                    .mutate(
                        &lease,
                        "session.revert.commit",
                        session_scope(&session_id),
                        session_params(&session_id),
                    )
                    .await
                    .map(drop)
                    .map_err(|e| e.to_string())
            }
            .await;
            Outcome::RevertCommitted { result }
        }
        Command::ClearRevert {
            revision,
            session_id,
            expected_revert,
        } => {
            let result = async {
                validate_session(&session_id).map_err(|e| e.to_string())?;
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                let record = workspace
                    .session_at(&lease, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                let running = workspace
                    .running_at(&lease, &session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                validate_clear(running, record.item.revert.as_deref(), &expected_revert)
                    .map_err(str::to_owned)?;
                workspace
                    .mutate(
                        &lease,
                        "session.revert.clear",
                        session_scope(&session_id),
                        session_params(&session_id),
                    )
                    .await
                    .map(|response| {
                        ycoding_client::wording::revert_report(false, &response["report"])
                    })
                    .map_err(|e| e.to_string())
            }
            .await;
            Outcome::RevertCleared { result }
        }
        Command::ReadStaged {
            revision,
            session_id,
            message_id,
        } => {
            let result = async {
                validate_session(&session_id).map_err(|e| e.to_string())?;
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                let response = workspace
                    .read(
                        &lease,
                        "session.get",
                        session_scope(&session_id),
                        session_params(&session_id),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let data = field(&response, "data").map_err(|e| e.to_string())?;
                staged_restore(data, &message_id)
            }
            .await;
            Outcome::StagedRead { message_id, result }
        }
        Command::LoadMcpApp { revision, target } => {
            let result = async {
                validate_session(&target.session_id).map_err(|e| e.to_string())?;
                let lease = workspace
                    .lease(Some(revision), false)
                    .map_err(|e| e.to_string())?;
                let payload = d_obj(vec![
                    (
                        "params",
                        d_obj(vec![("sessionID", d_text(&target.session_id))]),
                    ),
                    (
                        "query",
                        d_obj(vec![
                            ("messageID", d_text(&target.message_id)),
                            ("callID", d_text(&target.call_id)),
                        ]),
                    ),
                ]);
                let response = workspace
                    .call_domain(
                        &lease,
                        "mcp.app.view",
                        session_scope(&target.session_id),
                        payload,
                        false,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                parse_mcp_app_view(&response)
                    .map(|view| view.map(Box::new))
                    .map_err(str::to_owned)
            }
            .await;
            Outcome::McpAppLoaded { target, result }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{DeliveryStatus, ToolTime};

    #[test]
    fn a_staged_restore_names_the_restored_and_skipped_files_of_that_boundary_only() {
        let session = json!({"revert":{
            "messageID":"msg_1",
            "files":[{"file":"a.rs"}],
            "skipped":[{"file":"b.rs","reason":"changed afterwards"}],
        }});
        assert_eq!(
            staged_restore(&session, "msg_1"),
            Ok(StagedRestore {
                restored: vec!["a.rs".into()],
                skipped: vec![("b.rs".into(), "changed afterwards".into())],
            })
        );
        assert!(staged_restore(&session, "msg_2").is_err());
    }

    #[test]
    fn screen_ids_map_strictly_to_96_through_100() {
        assert_eq!(Screen::from_id(96), Some(Screen::WorkspaceFiles));
        assert_eq!(Screen::from_id(97), Some(Screen::CompareRevisions));
        assert_eq!(Screen::from_id(98), Some(Screen::RestoreChanges));
        assert_eq!(Screen::from_id(99), Some(Screen::ArtifactViewer));
        assert_eq!(Screen::from_id(100), Some(Screen::McpApp));
        assert_eq!(Screen::from_id(95), None);
        assert_eq!(Screen::from_id(101), None);
    }

    #[test]
    fn relative_path_and_html_opener_reject_escape_and_non_html_paths() {
        assert_eq!(validate_relative_path("src/main.rs"), Ok("src/main.rs"));
        assert_eq!(validate_folder_path(""), Ok(None));
        assert_eq!(validate_folder_path("src/ui/"), Ok(Some("src/ui")));
        assert!(validate_relative_path("").is_err());
        assert!(validate_relative_path("/etc/passwd").is_err());
        assert!(validate_relative_path("../secret.txt").is_err());
        assert!(validate_relative_path("src/../secret.txt").is_err());
        assert!(validate_relative_path("src/./main.rs").is_err());
        assert!(validate_relative_path("src/bad\0name.rs").is_err());

        assert_eq!(parent_folder("src/ui/app.rs"), Some("src/ui".into()));
        assert_eq!(parent_folder("README.md"), Some(String::new()));
        assert_eq!(parent_folder(""), None);

        assert!(can_open_html_path("reports/index.html"));
        assert!(can_open_html_path("reports/PAGE.HTM"));
        assert!(!can_open_html_path("src/main.rs"));
        assert!(!can_open_html_path("reports/index.html.txt"));
        assert!(!can_open_html_path("../index.html"));
    }

    #[test]
    fn file_preview_marks_truncation_binary_and_live_origin() {
        let text = decode_file_preview("src/lib.rs", b"pub fn hi() {}\n");
        assert_eq!(text.origin, DataOrigin::LiveFile);
        assert!(!text.binary);
        assert!(!text.truncated);
        assert_eq!(text.text.as_deref(), Some("pub fn hi() {}\n"));

        for (bytes, mime) in [
            (&b"\x89PNG\r\n\x1a\n\0\0"[..], "image/png"),
            (&b"\xff\xd8\xff\xe0\0"[..], "image/jpeg"),
            (&b"GIF87a\x01\0"[..], "image/gif"),
            (&b"GIF89a\x01\0"[..], "image/gif"),
            (&b"RIFF\x04\0\0\0WEBPVP8 "[..], "image/webp"),
        ] {
            let picture = decode_file_preview("art/spin.gif", bytes);
            assert_eq!(picture.picture, Some((mime, bytes.to_vec())));
            assert_eq!((picture.text, picture.truncated), (None, false));
        }
        let mut large = b"GIF89a".to_vec();
        large.resize(MAX_PREVIEW_BYTES, 0);
        assert!(decode_file_preview("art/big.gif", &large).picture.is_some());
        large.push(0);
        let over = decode_file_preview("art/big.gif", &large);
        assert_eq!(
            (over.picture, over.binary, over.truncated),
            (None, true, true)
        );
        assert_eq!(text.picture, None);
        let bin = decode_file_preview("bin/app", &[0, 1, 2, 3]);
        assert_eq!(bin.picture, None);
        assert!(bin.binary);
        assert!(bin.text.is_none());

        let big = vec![b'a'; MAX_PREVIEW_BYTES + 16];
        let cut = decode_file_preview("big.txt", &big);
        assert!(cut.truncated);
        assert_eq!(cut.byte_count, MAX_PREVIEW_BYTES + 16);
        assert_eq!(cut.text.as_ref().map(String::len), Some(MAX_PREVIEW_BYTES));
    }

    #[test]
    fn file_preview_keeps_utf8_text_when_truncation_splits_multibyte_char() {
        let mut bytes = vec![b'a'; MAX_PREVIEW_BYTES - 1];
        bytes.extend_from_slice("é".as_bytes());
        let preview = decode_file_preview("notes.md", &bytes);
        assert!(preview.truncated);
        assert!(!preview.binary);
        assert_eq!(
            preview.text.as_ref().map(String::len),
            Some(MAX_PREVIEW_BYTES - 1)
        );
    }

    #[test]
    fn file_kind_label_and_breadcrumbs_match_v3_and_ignore_unsafe_segments() {
        assert_eq!(file_kind_label("src", true), "Folder");
        assert_eq!(file_kind_label("VoicePreview.tsx", false), "TypeScript");
        assert_eq!(file_kind_label("meeting.css", false), "CSS");
        assert_eq!(file_kind_label("Release notes.md", false), "Markdown");
        assert_eq!(file_kind_label("lib.rs", false), "Rust");
        assert_eq!(file_kind_label("Makefile", false), "File");

        assert_eq!(
            folder_breadcrumbs(""),
            vec![("Root".to_owned(), String::new())]
        );
        assert_eq!(
            folder_breadcrumbs("/src/../ui/./components/"),
            vec![
                ("Root".to_owned(), String::new()),
                ("src".to_owned(), "src".to_owned()),
                ("ui".to_owned(), "src/ui".to_owned()),
                ("components".to_owned(), "src/ui/components".to_owned()),
            ]
        );
    }

    #[test]
    fn diff_totals_and_combined_patch_keep_unreported_counts_absent() {
        let unreported = vec![DiffFile {
            path: "a.rs".into(),
            status: Some("added".into()),
            additions: None,
            deletions: None,
            patch: None,
            origin: DataOrigin::VcsWorking,
        }];
        assert_eq!(diff_totals(&unreported), (None, None));
        assert_eq!(combined_diff_patch(&unreported), None);

        let reported = vec![
            DiffFile {
                path: "VoicePreview.tsx".into(),
                status: None,
                additions: Some(2),
                deletions: Some(1),
                patch: Some("@@ -1 +1 @@\n-old\n+new".into()),
                origin: DataOrigin::CapturedTurn,
            },
            DiffFile {
                path: "meeting.css".into(),
                status: None,
                additions: Some(1),
                deletions: None,
                patch: Some("--- a/meeting.css\n+++ b/meeting.css\n@@ -1 +1 @@\n-a\n+b".into()),
                origin: DataOrigin::CapturedTurn,
            },
        ];
        assert_eq!(diff_totals(&reported), (Some(3), Some(1)));
        let combined = combined_diff_patch(&reported).unwrap();
        assert!(combined.contains("--- a/VoicePreview.tsx\n+++ b/VoicePreview.tsx\n@@ -1 +1 @@"));
        assert!(combined.contains("--- a/meeting.css\n+++ b/meeting.css\n@@ -1 +1 @@"));
        assert_eq!(combined.matches("--- a/meeting.css").count(), 1);
    }

    #[test]
    fn copy_diff_gives_exactly_the_patches_of_the_shown_revision() {
        let file = |path: &str, patch: &str| DiffFile {
            path: path.into(),
            status: Some("modified".into()),
            additions: Some(1),
            deletions: Some(1),
            patch: Some(patch.into()),
            origin: DataOrigin::VcsWorking,
        };
        assert_eq!(
            combined_diff_patch(&[
                file(
                    "README.md",
                    "@@ -1 +1 @@\n-# acceptance workspace\n+# board edit\n",
                ),
                file(
                    "CHANGELOG.md",
                    "@@ -1 +1,2 @@\n first entry\n+second entry\n",
                ),
            ])
            .as_deref(),
            Some(
                "--- a/README.md\n+++ b/README.md\n@@ -1 +1 @@\n-# acceptance workspace\n+# board edit\n\n--- a/CHANGELOG.md\n+++ b/CHANGELOG.md\n@@ -1 +1,2 @@\n first entry\n+second entry"
            )
        );
    }

    #[test]
    fn managed_artifact_links_dedupe_and_skip_source_line_links() {
        let messages = vec![Message {
            id: "msg_1".into(),
            created: 1,
            streaming: false,
            author: "assistant".into(),
            text: "See /work/src/main.rs:12 and /work/.ycoding/artifacts/run-1/report.html"
                .into(),
            from_user: false,
            delivery: DeliveryStatus::Sent,
            rating: None,
            parts: vec![MessagePart::Text(
                "Also /work/.ycoding/artifacts/run-1/report.html and /work/.ycoding/artifacts/run-1/notes.md"
                    .into(),
            )],
        }];
        let links = managed_artifact_links(&messages, Some("/work"));
        assert_eq!(
            links,
            vec![
                "/work/.ycoding/artifacts/run-1/report.html".to_owned(),
                "/work/.ycoding/artifacts/run-1/notes.md".to_owned(),
            ]
        );
        assert_eq!(
            mcp_reference_text(&McpAppTarget {
                session_id: "ses_1".into(),
                message_id: "msg_1".into(),
                call_id: "call_1".into(),
                tool_name: "release_checks".into(),
            }),
            "release_checks · call_1 · msg_1"
        );
    }

    #[test]
    fn parse_file_items_rejects_mismatched_location_and_tags_live_origin() {
        let valid = json!({
            "location": {"directory": "/repo"},
            "data": [
                {"path": "src", "type": "directory"},
                {"path": "src/main.rs", "type": "file"}
            ]
        });
        let items = parse_file_items(&valid, "/repo", None).unwrap();
        assert_eq!(items.len(), 2);
        assert!(items[0].directory);
        assert_eq!(items[0].origin, DataOrigin::LiveFile);
        assert!(!items[1].directory);

        assert!(parse_file_items(&valid, "/other", None).is_err());

        let bad_path = json!({
            "location": {"directory": "/repo"},
            "data": [{"path": "../escape", "type": "file"}]
        });
        assert!(parse_file_items(&bad_path, "/repo", None).is_err());
    }

    #[test]
    fn parse_vcs_diff_distinguishes_real_working_and_branch_data_from_missing_patches() {
        let branches = json!({"current": "feat", "default": "main"});
        let status = vec![
            json!({"file": "src/a.rs", "status": "modified", "additions": 2, "deletions": 1}),
            json!({"file": "src/no_patch.rs", "status": "added"}),
        ];
        let diffs = vec![json!({
            "file": "src/a.rs",
            "patch": "@@ -1,1 +1,2 @@\n-old\n+new\n+more\n",
            "additions": 2,
            "deletions": 1
        })];
        let working = parse_vcs_diff(RevisionMode::Working, &branches, &status, &diffs);
        assert_eq!(working.origin, DataOrigin::VcsWorking);
        assert_eq!(working.branch_current.as_deref(), Some("feat"));
        assert_eq!(working.branch_default.as_deref(), Some("main"));
        assert_eq!(working.files.len(), 2);
        assert_eq!(working.files[0].path, "src/a.rs");
        assert!(working.files[0].patch.is_some());
        assert_eq!(working.files[1].path, "src/no_patch.rs");
        assert!(working.files[1].patch.is_none());
        assert!(working.files[1].additions.is_none());
    }

    #[test]
    fn branch_comparison_never_inherits_working_status_when_the_branch_has_no_patch() {
        let branches = json!({"current":"main","default":"main"});
        let status =
            [json!({"file":"working.rs","additions":12,"deletions":1,"status":"modified"})];
        let branch = parse_vcs_diff(RevisionMode::Branch, &branches, &status, &[]);
        assert!(branch.files.is_empty());
        let working = parse_vcs_diff(RevisionMode::Working, &branches, &status, &[]);
        assert_eq!(working.files[0].additions, Some(12));
    }

    #[test]
    fn artifact_shelf_collects_completed_tool_outputs_once_and_excludes_unfinished_results() {
        let tool = |status: &str, path: &str| MessagePart::Tool {
            id: "call".into(),
            name: "build".into(),
            status: status.into(),
            input: String::new(),
            content: vec![path.into()],
            executed: Some(true),
            time: ToolTime::default(),
            structured: None,
            result: Some(path.into()),
            error: None,
        };
        let messages = [Message {
            id: "msg_build".into(),
            created: 1,
            streaming: false,
            author: "assistant".into(),
            text: String::new(),
            from_user: false,
            delivery: DeliveryStatus::Sent,
            rating: None,
            parts: vec![
                tool("completed", "/work/report.html"),
                tool("running", "/work/draft.html"),
            ],
        }];
        assert_eq!(
            managed_artifact_links(&messages, Some("/work")),
            ["/work/report.html"]
        );
    }

    #[test]
    fn revert_guards_block_running_stale_and_empty_boundaries() {
        assert!(validate_stage(true, None, None, "msg_1").is_err());
        assert!(validate_stage(false, None, None, "").is_err());
        assert!(validate_stage(false, Some("msg_2"), None, "msg_1").is_err());
        assert!(validate_stage(false, None, None, "msg_1").is_ok());

        assert!(validate_commit(true, Some("msg_1"), "msg_1").is_err());
        assert!(validate_commit(false, Some("msg_1"), "").is_err());
        assert!(validate_commit(false, Some("msg_2"), "msg_1").is_err());
        assert!(validate_commit(false, Some("msg_1"), "msg_1").is_ok());

        assert!(validate_clear(true, Some("msg_1"), "msg_1").is_err());
        assert!(validate_clear(false, None, "msg_1").is_err());
        assert!(validate_clear(false, Some("msg_1"), "msg_1").is_ok());
    }

    #[test]
    fn completed_mcp_targets_include_only_completed_tool_results() {
        let messages = vec![Message {
            id: "msg_1".into(),
            created: 1,
            streaming: false,
            author: "assistant".into(),
            text: String::new(),
            from_user: false,
            delivery: DeliveryStatus::Sent,
            rating: None,
            parts: vec![
                MessagePart::Tool {
                    id: "call_done".into(),
                    name: "weather".into(),
                    status: "completed".into(),
                    input: "{}".into(),
                    content: vec![],
                    executed: Some(true),
                    time: ToolTime::default(),
                    structured: None,
                    result: Some("sunny".into()),
                    error: None,
                },
                MessagePart::Tool {
                    id: "call_run".into(),
                    name: "slow".into(),
                    status: "running".into(),
                    input: "{}".into(),
                    content: vec![],
                    executed: None,
                    time: ToolTime::default(),
                    structured: None,
                    result: None,
                    error: None,
                },
                MessagePart::Tool {
                    id: String::new(),
                    name: "bad".into(),
                    status: "completed".into(),
                    input: "{}".into(),
                    content: vec![],
                    executed: Some(true),
                    time: ToolTime::default(),
                    structured: None,
                    result: None,
                    error: None,
                },
            ],
        }];
        let targets = completed_mcp_targets("ses_1", &messages);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].call_id, "call_done");
        assert_eq!(targets[0].tool_name, "weather");
        assert!(completed_mcp_targets("", &messages).is_empty());
    }

    #[test]
    fn parse_mcp_app_view_handles_absent_valid_and_malformed_payloads() {
        assert_eq!(parse_mcp_app_view(&d_obj(vec![])).unwrap(), None);
        assert_eq!(
            parse_mcp_app_view(&d_obj(vec![("data", Domain::Null)])).unwrap(),
            None
        );
        let payload = d_obj(vec![(
            "data",
            d_obj(vec![
                ("resourceUri", d_text("ui://weather/card")),
                ("html", d_text("<div>72F</div>")),
                ("tool", d_text("weather")),
                ("input", d_obj(vec![("city", d_text("BKK"))])),
                ("output", d_obj(vec![("temp", Domain::Number(72.0))])),
                (
                    "csp",
                    d_obj(vec![(
                        "connectDomains",
                        Domain::List(vec![d_text("api.example")]),
                    )]),
                ),
                ("permissions", d_obj(vec![("camera", Domain::Bool(true))])),
                ("prefersBorder", Domain::Bool(true)),
            ]),
        )]);
        let parsed = parse_mcp_app_view(&payload).unwrap().unwrap();
        assert_eq!(parsed.origin, DataOrigin::McpToolResult);
        assert_eq!(parsed.resource_uri, "ui://weather/card");
        assert_eq!(parsed.csp.connect_domains, vec!["api.example"]);
        assert!(parsed.permissions.camera);
        assert!(!parsed.permissions.microphone);
        assert_eq!(parsed.prefers_border, Some(true));
        assert!(parsed.input_text.contains("city: BKK"));
        assert!(parsed.output_text.contains("temp: 72"));

        let missing_html = d_obj(vec![(
            "data",
            d_obj(vec![
                ("resourceUri", d_text("ui://x")),
                ("tool", d_text("x")),
            ]),
        )]);
        assert!(parse_mcp_app_view(&missing_html).is_err());
    }

    #[test]
    fn files_restore_and_preview_settle_independently_without_duplicate_mutations() {
        let mut state = State::default();
        let restore = Command::CommitRevert {
            revision: 5,
            session_id: "ses_a".into(),
            expected_revert: "msg_1".into(),
        };
        let preview = Command::ReadFile {
            revision: 5,
            session_id: "ses_a".into(),
            path: "one.html".into(),
        };
        let first = state.begin(&restore).unwrap();
        let second = state.begin(&preview).unwrap();
        assert_eq!(state.begin(&restore), None);
        let failed = Outcome::RevertCommitted {
            result: Err("Boundary changed".into()),
        };
        assert!(apply_outcome(
            &mut state,
            Some(5),
            Some("ses_a"),
            5,
            "ses_a",
            first,
            failed.clone()
        ));
        assert!(!state.restore_busy);
        assert_eq!(state.restore_error.as_deref(), Some("Boundary changed"));
        assert!(!apply_outcome(
            &mut state,
            Some(5),
            Some("ses_a"),
            5,
            "ses_a",
            first,
            failed
        ));
        assert!(apply_outcome(
            &mut state,
            Some(5),
            Some("ses_a"),
            5,
            "ses_a",
            second,
            Outcome::FilePreview {
                path: "one.html".into(),
                result: Err("Unreadable".into())
            }
        ));
        assert!(matches!(state.preview, Read::Failed(_)));
        assert!(state.begin(&restore).is_some());
    }

    #[test]
    fn files_open_once_across_session_switch_and_allow_an_independent_owner() {
        let mut state = State::default();
        let open = |id: &str| Command::OpenHtml {
            revision: 5,
            session_id: id.into(),
            path: "one.html".into(),
        };
        let first = state.begin(&open("ses_a")).unwrap();
        assert!(state.begin(&open("ses_b")).is_some());
        assert_eq!(state.begin(&open("ses_a")), None);
        assert!(!apply_outcome(
            &mut state,
            Some(5),
            Some("ses_b"),
            5,
            "ses_a",
            first,
            Outcome::HtmlOpened {
                path: "one.html".into(),
                result: Ok(())
            }
        ));
        assert!(state.open_status.is_none());
        assert!(state.begin(&open("ses_a")).is_some());
    }

    #[test]
    fn files_branch_and_working_reads_do_not_leave_each_other_loading() {
        let mut state = State::default();
        let diff = |mode| Command::LoadVcsDiff {
            revision: 5,
            session_id: "ses_a".into(),
            mode,
        };
        let prior = state.begin(&diff(RevisionMode::Working)).unwrap();
        let branch = state.begin(&diff(RevisionMode::Branch)).unwrap();
        let working = state.begin(&diff(RevisionMode::Working)).unwrap();
        let fail = |state: &mut State, token, mode| {
            apply_outcome(
                state,
                Some(5),
                Some("ses_a"),
                5,
                "ses_a",
                token,
                Outcome::VcsDiff {
                    mode,
                    result: Err("Unavailable".into()),
                },
            )
        };
        assert!(!fail(&mut state, prior, RevisionMode::Working));
        assert!(fail(&mut state, branch, RevisionMode::Branch));
        assert!(fail(&mut state, working, RevisionMode::Working));
        assert!(matches!(state.working_diff, Read::Failed(_)));
        assert!(matches!(state.branch_diff, Read::Failed(_)));
    }

    #[test]
    fn apply_outcome_drops_stale_revision_session_or_token() {
        let mut state = State::default();
        state.reset_for_scope(5, "ses_a");
        let tok = state
            .begin(&Command::ListDir {
                revision: 5,
                session_id: "ses_a".into(),
                subpath: "src".into(),
            })
            .unwrap();
        let outcome = Outcome::Entries {
            folder: "src".into(),
            query: String::new(),
            result: Ok(vec![]),
        };
        assert!(!apply_outcome(
            &mut state.clone(),
            Some(6),
            Some("ses_a"),
            5,
            "ses_a",
            tok,
            outcome.clone()
        ));
        assert!(!apply_outcome(
            &mut state.clone(),
            Some(5),
            Some("ses_b"),
            5,
            "ses_a",
            tok,
            outcome.clone()
        ));
        assert!(!apply_outcome(
            &mut state,
            Some(5),
            Some("ses_a"),
            5,
            "ses_a",
            tok + 1,
            outcome.clone()
        ));
        assert!(apply_outcome(
            &mut state,
            Some(5),
            Some("ses_a"),
            5,
            "ses_a",
            tok,
            outcome
        ));
        assert_eq!(state.folder, "src");
        assert!(matches!(state.entries, Read::Ready(_)));
    }

    #[test]
    fn read_and_load_commands_are_non_mutating() {
        assert!(
            !Command::ListDir {
                revision: 1,
                session_id: "ses_1".into(),
                subpath: String::new(),
            }
            .is_mutation()
        );
        assert!(
            !Command::LoadVcsDiff {
                revision: 1,
                session_id: "ses_1".into(),
                mode: RevisionMode::Working,
            }
            .is_mutation()
        );
        assert!(
            !Command::LoadMcpApp {
                revision: 1,
                target: McpAppTarget {
                    session_id: "ses_1".into(),
                    message_id: "msg_1".into(),
                    call_id: "call_1".into(),
                    tool_name: "tool".into(),
                },
            }
            .is_mutation()
        );
        assert!(
            Command::StageRevert {
                revision: 1,
                session_id: "ses_1".into(),
                message_id: "msg_1".into(),
                expected_revert: None,
            }
            .is_mutation()
        );
        assert!(
            Command::CommitRevert {
                revision: 1,
                session_id: "ses_1".into(),
                expected_revert: "msg_1".into(),
            }
            .is_mutation()
        );
        assert!(
            Command::ClearRevert {
                revision: 1,
                session_id: "ses_1".into(),
                expected_revert: "msg_1".into(),
            }
            .is_mutation()
        );
    }
}

#[cfg(test)]
mod panel_title_tests {
    use super::*;

    #[test]
    fn the_side_panel_is_titled_by_what_it_shows() {
        assert_eq!(Screen::ArtifactViewer.panel_title(), "Artifacts");
        assert_eq!(Screen::CompareRevisions.panel_title(), "Compare revisions");
    }
}
