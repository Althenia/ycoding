use std::path::Path;

use ycoding_protocol::domain_json::Domain;

pub const PAGE_SIZE: u32 = 50;
pub const READ_CHUNK_BYTES: u32 = 256 * 1024;
pub const SAVE_CHUNK_BYTES: u32 = 256 * 1024;
pub const MAX_ARTIFACT_READ_BYTES: u32 = 1024 * 1024;
pub const MAX_PREVIEW_TEXT_BYTES: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArtifactErrorKind {
    Missing,
    Expired,
    Generating,
    Denied,
    Changed,
    Error,
}

impl ArtifactErrorKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Missing => "Missing",
            Self::Expired => "Expired",
            Self::Generating => "Generating",
            Self::Denied => "Access denied",
            Self::Changed => "Changed",
            Self::Error => "Could not open this artifact",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArtifactError {
    pub kind: ArtifactErrorKind,
    pub message: String,
}

impl ArtifactError {
    pub fn new(kind: ArtifactErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolveRequest {
    pub session_id: String,
    pub path: Option<String>,
    pub artifact_id: Option<String>,
    pub subpath: Option<String>,
}

impl ResolveRequest {
    pub fn to_domain(&self) -> Domain {
        let mut params = vec![text_field("sessionID", &self.session_id)];
        if let Some(path) = &self.path {
            params.push(text_field("path", path));
        }
        if let Some(artifact_id) = &self.artifact_id {
            params.push(text_field("artifactID", artifact_id));
        }
        if let Some(subpath) = &self.subpath {
            params.push(text_field("subpath", subpath));
        }
        Domain::Object(vec![(utf16("params"), Domain::Object(params))])
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedArtifact {
    pub artifact_id: String,
    pub owner_session_id: String,
    pub run_id: Option<String>,
    pub display_name: String,
    pub resolved_path: String,
    pub kind: String,
    pub mime: String,
    pub size: u64,
    pub modified_ms: u64,
    pub revision: String,
    pub status: String,
    pub report_entry: Option<String>,
    pub entry_count: Option<u32>,
    pub actions: Vec<String>,
}

impl ResolvedArtifact {
    pub fn from_domain(value: &Domain) -> Result<Self, ArtifactError> {
        let actions = match field(value, "actions") {
            Some(Domain::List(items)) => {
                items.iter().map(as_text).collect::<Result<Vec<_>, _>>()?
            }
            None => Vec::new(),
            Some(_) => return Err(invalid_payload()),
        };
        Ok(Self {
            artifact_id: required_text(value, "artifactID")?,
            owner_session_id: required_text(value, "ownerSessionID")?,
            run_id: optional_text(value, "runID")?,
            display_name: required_text(value, "displayName")?,
            resolved_path: required_text(value, "resolvedPath")?,
            kind: required_text(value, "kind")?,
            mime: required_text(value, "mime")?,
            size: required_u64(value, "size")?,
            modified_ms: required_u64(value, "modifiedMs")?,
            revision: required_text(value, "revision")?,
            status: required_text(value, "status")?,
            report_entry: optional_text(value, "reportEntry")?,
            entry_count: optional_u32(value, "entryCount")?,
            actions,
        })
    }

    pub fn status_error(&self) -> Option<ArtifactError> {
        match self.status.to_ascii_lowercase().as_str() {
            "generating" => Some(ArtifactError::new(
                ArtifactErrorKind::Generating,
                "Artifact is still generating.",
            )),
            "expired" => Some(ArtifactError::new(
                ArtifactErrorKind::Expired,
                "Artifact grant has expired.",
            )),
            "missing" => Some(ArtifactError::new(
                ArtifactErrorKind::Missing,
                "Artifact is missing.",
            )),
            "denied" => Some(ArtifactError::new(
                ArtifactErrorKind::Denied,
                "Artifact access denied.",
            )),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListRequest {
    pub session_id: String,
    pub artifact_id: Option<String>,
    pub path: Option<String>,
    pub subpath: Option<String>,
    pub filter: Option<String>,
    pub kind: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

impl ListRequest {
    pub fn to_domain(&self) -> Domain {
        let mut params = vec![text_field("sessionID", &self.session_id)];
        if let Some(artifact_id) = &self.artifact_id {
            params.push(text_field("artifactID", artifact_id));
        }
        if let Some(path) = &self.path {
            params.push(text_field("path", path));
        }
        if let Some(subpath) = &self.subpath {
            params.push(text_field("subpath", subpath));
        }
        if let Some(filter) = &self.filter {
            params.push(text_field("filter", filter));
        }
        if let Some(kind) = &self.kind {
            params.push(text_field("kind", kind));
        }
        if let Some(cursor) = &self.cursor {
            params.push(text_field("cursor", cursor));
        }
        if let Some(limit) = self.limit {
            params.push((utf16("limit"), Domain::Number(f64::from(limit))));
        }
        Domain::Object(vec![(utf16("params"), Domain::Object(params))])
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArtifactEntry {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub mime: String,
    pub size: u64,
    pub modified_ms: u64,
    pub revision: String,
    pub thumbnail: Option<bool>,
}

impl ArtifactEntry {
    pub fn from_domain(value: &Domain) -> Result<Self, ArtifactError> {
        let thumbnail = match field(value, "thumbnail") {
            Some(Domain::Bool(flag)) => Some(*flag),
            None | Some(Domain::Null) => None,
            Some(_) => return Err(invalid_payload()),
        };
        Ok(Self {
            path: required_text(value, "path")?,
            name: required_text(value, "name")?,
            kind: required_text(value, "kind")?,
            mime: required_text(value, "mime")?,
            size: required_u64(value, "size")?,
            modified_ms: required_u64(value, "modifiedMs")?,
            revision: required_text(value, "revision")?,
            thumbnail,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListResult {
    pub artifact_id: String,
    pub revision: String,
    pub subpath: String,
    pub total_count: u32,
    pub items: Vec<ArtifactEntry>,
    pub next_cursor: Option<String>,
    pub report_entry: Option<String>,
}

impl ListResult {
    pub fn from_domain(value: &Domain) -> Result<Self, ArtifactError> {
        let items = match field(value, "items") {
            Some(Domain::List(entries)) => entries
                .iter()
                .map(ArtifactEntry::from_domain)
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
            Some(_) => return Err(invalid_payload()),
        };
        Ok(Self {
            artifact_id: required_text(value, "artifactID")?,
            revision: required_text(value, "revision")?,
            subpath: required_text(value, "subpath")?,
            total_count: required_u32(value, "totalCount")?,
            items,
            next_cursor: optional_text(value, "nextCursor")?,
            report_entry: optional_text(value, "reportEntry")?,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadRequest {
    pub session_id: String,
    pub path: String,
    pub resource: Option<String>,
    pub offset: u64,
    pub length: u32,
    pub artifact_id: Option<String>,
    pub expected_revision: Option<String>,
}

impl ReadRequest {
    pub fn to_domain(&self) -> Domain {
        let mut params = vec![
            text_field("sessionID", &self.session_id),
            text_field("path", &self.path),
        ];
        if let Some(resource) = &self.resource {
            params.push(text_field("resource", resource));
        }
        params.push((utf16("offset"), Domain::Number(self.offset as f64)));
        params.push((utf16("length"), Domain::Number(f64::from(self.length))));
        if let Some(artifact_id) = &self.artifact_id {
            params.push(text_field("artifactID", artifact_id));
        }
        if let Some(expected_revision) = &self.expected_revision {
            params.push(text_field("expectedRevision", expected_revision));
        }
        Domain::Object(vec![(utf16("params"), Domain::Object(params))])
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadResult {
    pub data: Vec<u8>,
    pub size: u64,
    pub revision: Option<String>,
    pub mime: Option<String>,
}

impl ReadResult {
    pub fn from_domain(value: &Domain) -> Result<Self, ArtifactError> {
        let data = match field(value, "data") {
            Some(Domain::Bytes(bytes)) => bytes.clone(),
            _ => return Err(invalid_payload()),
        };
        Ok(Self {
            data,
            size: required_u64(value, "size")?,
            revision: optional_text(value, "revision")?,
            mime: optional_text(value, "mime")?,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FileBody {
    Image { mime: String, bytes: Vec<u8> },
    Text { text: String, truncated: bool },
    Metadata { note: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilePreview {
    pub rel_path: String,
    pub name: String,
    pub kind: String,
    pub mime: String,
    pub size: u64,
    pub revision: String,
    pub body: FileBody,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SelectedFileState {
    Loading {
        entry: ArtifactEntry,
    },
    Ready(FilePreview),
    Error {
        entry: ArtifactEntry,
        error: ArtifactError,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ViewerContent {
    Loading,
    Folder {
        subpath: String,
        entries: Vec<ArtifactEntry>,
        total_count: u32,
        next_cursor: Option<String>,
        report_entry: Option<String>,
        kind_filter: String,
        query: String,
        directory_revision: String,
        loading_more: bool,
        selected: Option<SelectedFileState>,
    },
    File(FilePreview),
    Error(ArtifactError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SaveTarget {
    pub artifact_id: String,
    pub resolved_path: String,
    pub resource: Option<String>,
    pub name: String,
    pub expected_revision: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SaveState {
    Saving { name: String },
    Saved { name: String, path: String },
    Failed { name: String, error: ArtifactError },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ViewerState {
    pub revision: u64,
    pub session_id: String,
    pub requested_path: String,
    pub title: String,
    pub resolved: Option<ResolvedArtifact>,
    pub content: ViewerContent,
    pub save: Option<SaveState>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaSource {
    pub revision: u64,
    pub session_id: String,
    pub(crate) video: Option<Box<crate::video::Selection>>,
    pub target: SaveTarget,
    pub size: u64,
    pub content_type: &'static str,
    pub extension: &'static str,
}

impl MediaSource {
    pub fn current(&self, state: &crate::ui::State) -> bool {
        if let Some(selection) = &self.video {
            return selection.current(state).is_some_and(|held| {
                held.source.as_ref() == Some(self)
                    && held.job.original.as_ref().is_some_and(|clip| {
                        clip.bytes == self.size && clip.artifact == self.target.artifact_id
                    })
                    && self.session_id == held.owner.session
                    && self.revision == held.owner.revision
                    && self.target.resolved_path == self.target.artifact_id
                    && self.target.resource.is_none()
                    && self
                        .target
                        .expected_revision
                        .as_ref()
                        .is_some_and(|r| !r.is_empty())
            });
        }
        !self.target.artifact_id.starts_with("video:")
            && state.page == crate::ui::Page::Chat
            && state.connection.revision() == Some(self.revision)
            && state.chat.selected_session.as_ref() == Some(&self.session_id)
            && state
                .chat
                .artifact
                .as_ref()
                .and_then(ViewerState::media_source)
                .as_ref()
                == Some(self)
    }

    pub fn request(&self, offset: u64, length: u32) -> Option<ReadRequest> {
        let available = self.size.checked_sub(offset)?;
        let length = u64::from(length.min(READ_CHUNK_BYTES)).min(available) as u32;
        (length > 0).then(|| ReadRequest {
            session_id: self.session_id.clone(),
            path: self.target.resolved_path.clone(),
            resource: self.target.resource.clone(),
            artifact_id: Some(self.target.artifact_id.clone()),
            expected_revision: self.target.expected_revision.clone(),
            offset,
            length,
        })
    }
}

impl ViewerState {
    pub fn media_source(&self) -> Option<MediaSource> {
        let preview = match &self.content {
            ViewerContent::File(file)
            | ViewerContent::Folder {
                selected: Some(SelectedFileState::Ready(file)),
                ..
            } => file,
            _ => return None,
        };
        let (content_type, extension) = match preview.mime.as_str() {
            "video/mp4" => ("public.mpeg-4", "mp4"),
            "video/quicktime" => ("com.apple.quicktime-movie", "mov"),
            "audio/mp4" => ("public.mpeg-4-audio", "m4a"),
            "audio/mpeg" => ("public.mp3", "mp3"),
            "audio/wav" => ("com.microsoft.waveform-audio", "wav"),
            "audio/flac" => ("org.xiph.flac", "flac"),
            _ => return None,
        };
        let target = self.active_save_target()?;
        target.expected_revision.as_ref()?;
        (preview.size > 0).then(|| MediaSource {
            revision: self.revision,
            session_id: self.session_id.clone(),
            video: None,
            target,
            size: preview.size,
            content_type,
            extension,
        })
    }

    pub fn loading(revision: u64, session_id: String, requested_path: String) -> Self {
        let title = display_title_from_path(&requested_path);
        Self {
            revision,
            session_id,
            requested_path,
            title,
            resolved: None,
            content: ViewerContent::Loading,
            save: None,
        }
    }

    pub fn display_target(&self) -> &str {
        self.resolved
            .as_ref()
            .map(|resolved| resolved.resolved_path.as_str())
            .unwrap_or(self.requested_path.as_str())
    }

    pub fn active_save_target(&self) -> Option<SaveTarget> {
        let resolved = self.resolved.as_ref()?;
        let action = match self.content {
            ViewerContent::Folder { .. } => "browse",
            _ => "download",
        };
        if !resolved.actions.is_empty()
            && !resolved
                .actions
                .iter()
                .any(|available| available == action || available == "read")
        {
            return None;
        }
        match &self.content {
            ViewerContent::File(preview) => Some(SaveTarget {
                artifact_id: resolved.artifact_id.clone(),
                resolved_path: resolved.resolved_path.clone(),
                resource: None,
                name: preview.name.clone(),
                expected_revision: non_empty(&preview.revision)
                    .or_else(|| non_empty(&resolved.revision)),
            }),
            ViewerContent::Folder {
                selected: Some(SelectedFileState::Ready(preview)),
                ..
            } => Some(SaveTarget {
                artifact_id: resolved.artifact_id.clone(),
                resolved_path: resolved.resolved_path.clone(),
                resource: Some(preview.rel_path.clone()),
                name: preview.name.clone(),
                expected_revision: non_empty(&preview.revision),
            }),
            _ => None,
        }
    }
}

pub fn sanitize_save_filename(name: &str) -> String {
    let segment = name
        .rsplit(['/', '\\'])
        .find(|part| !part.trim().is_empty())
        .unwrap_or("");
    let cleaned: String = segment
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '/' && *ch != '\\')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "artifact".into()
    } else {
        trimmed.to_owned()
    }
}

#[derive(Clone, Debug)]
pub struct PositionBook<T> {
    limit: usize,
    entries: Vec<(String, String, T)>,
}

impl<T: Clone> PositionBook<T> {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            entries: Vec::new(),
        }
    }

    pub fn remember(&mut self, scope: &str, revision: &str, position: T) {
        self.entries.retain(|(key, _, _)| key != scope);
        self.entries
            .push((scope.to_owned(), revision.to_owned(), position));
        if self.entries.len() > self.limit {
            self.entries.remove(0);
        }
    }

    pub fn recall(&mut self, scope: &str, revision: &str) -> Option<T> {
        let index = self.entries.iter().position(|(key, _, _)| key == scope)?;
        if self.entries[index].1 == revision {
            return Some(self.entries[index].2.clone());
        }
        self.entries.remove(index);
        None
    }
}

pub fn position_scope(session_id: &str, resolved: &ResolvedArtifact, rel_path: &str) -> String {
    [
        session_id,
        resolved.owner_session_id.as_str(),
        resolved.artifact_id.as_str(),
        rel_path,
    ]
    .join("\u{1f}")
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoadedTarget {
    Folder {
        resolved: ResolvedArtifact,
        list: ListResult,
    },
    File {
        resolved: ResolvedArtifact,
        preview: FilePreview,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Open {
        revision: u64,
        session_id: String,
        path: String,
    },
    Browse {
        revision: u64,
        session_id: String,
        subpath: String,
        kind_filter: String,
        query: String,
    },
    LoadMore {
        revision: u64,
        session_id: String,
    },
    SelectEntry {
        revision: u64,
        session_id: String,
        entry: ArtifactEntry,
    },
    OpenReport {
        revision: u64,
        session_id: String,
        report_entry: String,
    },
    Play(MediaSource),
    PromptSaveOriginal {
        revision: u64,
        session_id: String,
        target: SaveTarget,
    },
    SaveOriginal {
        revision: u64,
        session_id: String,
        target: SaveTarget,
        destination: String,
    },
    StepBack,
    Close,
}

pub fn parent_subpath(subpath: &str) -> Option<String> {
    let trimmed = subpath.trim().trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rsplit_once('/') {
        Some((parent, _)) => Some(parent.to_owned()),
        None => Some(String::new()),
    }
}

pub fn previewable_image(mime: &str, size: u64) -> bool {
    crate::ui::previewable_image(mime, size)
        || (matches!(mime, "image/gif" | "image/webp")
            && (1..=crate::ui::IMAGE_PREVIEW_MAX_BYTES).contains(&size))
}

pub fn bounded_raster(mime: &str, bytes: &[u8]) -> bool {
    if !previewable_image(mime, bytes.len() as u64) {
        return false;
    }
    let (width, height, frames) = match mime {
        "image/gif" => {
            let mut options = gif::DecodeOptions::new();
            options.check_frame_consistency(true);
            options.skip_frame_decoding(true);
            let Ok(mut gif) = options.read_info(bytes) else {
                return false;
            };
            let mut frames = 0;
            loop {
                match gif.next_frame_info() {
                    Ok(Some(_)) if frames < 256 => frames += 1,
                    Ok(None) => break,
                    _ => return false,
                }
            }
            (u32::from(gif.width()), u32::from(gif.height()), frames)
        }
        "image/webp" => {
            let Ok(webp) = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)) else {
                return false;
            };
            let (width, height) = webp.dimensions();
            (
                width,
                height,
                if webp.is_animated() {
                    webp.num_frames()
                } else {
                    1
                },
            )
        }
        _ => return crate::ui::safe_static_raster(mime, bytes),
    };
    let pixels = u64::from(width) * u64::from(height);
    (1..=256).contains(&frames)
        && (1..=crate::ui::IMAGE_PREVIEW_MAX_PIXELS / u64::from(frames)).contains(&pixels)
}

pub fn is_text_mime(mime: &str) -> bool {
    mime.starts_with("text/") || mime == "application/json" || mime == "image/svg+xml"
}

pub fn is_task_artifact_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("~/.ycoding/data/tasks/") {
        return rest.split('/').filter(|part| !part.is_empty()).count() >= 1;
    }
    if let Some((_, rest)) = trimmed.split_once("/.ycoding/data/tasks/") {
        return rest.split('/').filter(|part| !part.is_empty()).count() >= 1;
    }
    false
}

pub fn is_managed_artifact_link(
    raw_path: &str,
    line: Option<u32>,
    session_directory: Option<&str>,
) -> bool {
    if line.is_some() {
        return false;
    }
    if is_task_artifact_path(raw_path) {
        return true;
    }
    let normalized = raw_path.replace('\\', "/");
    let is_dir_hint = normalized.ends_with('/');
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    let previewable = is_dir_hint || is_previewable_extension(Path::new(trimmed));
    if !previewable {
        return false;
    }
    let raw = Path::new(trimmed);
    if !raw.is_absolute() && !trimmed.starts_with("~/") {
        return true;
    }
    let Some(dir) = session_directory.filter(|dir| !dir.trim().is_empty()) else {
        return false;
    };
    let dir_path = Path::new(dir);
    raw.starts_with(dir_path) && raw != dir_path
}

fn is_previewable_extension(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some(
            "html"
                | "htm"
                | "pdf"
                | "svg"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "webp"
                | "avif"
                | "bmp"
                | "mp4"
                | "webm"
                | "mov"
                | "mp3"
                | "wav"
                | "m4a"
                | "ogg"
                | "csv"
                | "tsv"
                | "md"
                | "markdown"
                | "zip"
        )
    )
}

pub fn classify_server_error(type_name: &str, payload: &Domain) -> ArtifactError {
    let code = optional_text(payload, "code").ok().flatten();
    let message = optional_text(payload, "message")
        .ok()
        .flatten()
        .map(|text| crate::view::safe_text(&text).trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "Artifact could not be loaded.".into());
    classify_error(Some(type_name), code.as_deref(), message)
}

pub fn classify_error(
    type_name: Option<&str>,
    code: Option<&str>,
    message: impl Into<String>,
) -> ArtifactError {
    let message = message.into();
    let lower = message.to_ascii_lowercase();
    let kind = if lower.contains("generating") {
        ArtifactErrorKind::Generating
    } else if lower.contains("expired") {
        ArtifactErrorKind::Expired
    } else if lower.contains("revision") || lower.contains("changed") {
        ArtifactErrorKind::Changed
    } else if matches!(code, Some("not_found"))
        || type_name == Some("ycoding.v5.NotFoundError")
        || lower.contains("not found")
        || lower.contains("missing")
    {
        ArtifactErrorKind::Missing
    } else if matches!(
        code,
        Some("forbidden" | "unauthorized" | "session_not_allowed")
    ) || matches!(
        type_name,
        Some("ycoding.v5.ForbiddenError" | "ycoding.v5.UnauthorizedError")
    ) || lower.contains("denied")
        || lower.contains("not allowed")
        || lower.contains("forbidden")
    {
        ArtifactErrorKind::Denied
    } else {
        ArtifactErrorKind::Error
    };
    ArtifactError::new(kind, message)
}

fn display_title_from_path(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(crate::view::safe_text)
        .unwrap_or_else(|| "Artifact".into())
}

fn invalid_payload() -> ArtifactError {
    ArtifactError::new(
        ArtifactErrorKind::Error,
        "The backend returned invalid artifact data.",
    )
}

fn utf16(value: &str) -> Vec<u16> {
    value.encode_utf16().collect()
}

fn text_field(key: &str, value: &str) -> (Vec<u16>, Domain) {
    (utf16(key), Domain::Text(utf16(value)))
}

fn field<'a>(value: &'a Domain, name: &str) -> Option<&'a Domain> {
    let Domain::Object(entries) = value else {
        return None;
    };
    entries
        .iter()
        .find(|(key, _)| key.iter().copied().eq(name.encode_utf16()))
        .map(|(_, value)| value)
}

fn as_text(value: &Domain) -> Result<String, ArtifactError> {
    let Domain::Text(units) = value else {
        return Err(invalid_payload());
    };
    String::from_utf16(units).map_err(|_| invalid_payload())
}

fn required_text(value: &Domain, name: &str) -> Result<String, ArtifactError> {
    as_text(field(value, name).ok_or_else(invalid_payload)?)
}

fn optional_text(value: &Domain, name: &str) -> Result<Option<String>, ArtifactError> {
    match field(value, name) {
        None | Some(Domain::Null) => Ok(None),
        Some(other) => as_text(other).map(Some),
    }
}

fn required_u64(value: &Domain, name: &str) -> Result<u64, ArtifactError> {
    let Some(Domain::Number(number)) = field(value, name) else {
        return Err(invalid_payload());
    };
    if !number.is_finite() || *number < 0.0 || number.fract() != 0.0 || *number > u64::MAX as f64 {
        return Err(invalid_payload());
    }
    Ok(*number as u64)
}

fn required_u32(value: &Domain, name: &str) -> Result<u32, ArtifactError> {
    u32::try_from(required_u64(value, name)?).map_err(|_| invalid_payload())
}

fn optional_u32(value: &Domain, name: &str) -> Result<Option<u32>, ArtifactError> {
    match field(value, name) {
        None | Some(Domain::Null) => Ok(None),
        Some(Domain::Number(number))
            if number.is_finite()
                && *number >= 0.0
                && number.fract() == 0.0
                && *number <= f64::from(u32::MAX) =>
        {
            Ok(Some(*number as u32))
        }
        Some(_) => Err(invalid_payload()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_position_returns_only_for_the_same_scope_and_revision_and_stays_bounded() {
        let mut book = PositionBook::new(3);
        book.remember("a", "v1:10:1", 120.);
        book.remember("b", "v1:20:1", 7.5);
        assert_eq!(book.recall("a", "v1:10:1"), Some(120.));
        assert_eq!(book.recall("b", "v1:20:1"), Some(7.5));
        assert_eq!(book.recall("a", "v1:10:2"), None);
        assert_eq!(book.recall("a", "v1:10:1"), None);
        book.remember("c", "r", 1.);
        book.remember("d", "r", 2.);
        book.remember("e", "r", 3.);
        assert_eq!(book.recall("b", "v1:20:1"), None);
        assert_eq!(book.recall("e", "r"), Some(3.));
    }

    #[test]
    fn reading_position_scope_separates_session_owner_artifact_and_file() {
        let resolved = |owner: &str, artifact: &str| ResolvedArtifact {
            artifact_id: artifact.into(),
            owner_session_id: owner.into(),
            run_id: None,
            display_name: "notes".into(),
            resolved_path: "/runtime/tasks/ses_owner/notes.txt".into(),
            kind: "file".into(),
            mime: "text/plain".into(),
            size: 16,
            modified_ms: 1,
            revision: "v1:16:1".into(),
            status: "ready".into(),
            report_entry: None,
            entry_count: None,
            actions: Vec::new(),
        };
        let base = position_scope("ses_a", &resolved("ses_owner", "task:ses_owner:notes"), "");
        assert_ne!(
            base,
            position_scope("ses_b", &resolved("ses_owner", "task:ses_owner:notes"), "")
        );
        assert_ne!(
            base,
            position_scope("ses_a", &resolved("ses_other", "task:ses_owner:notes"), "")
        );
        assert_ne!(
            base,
            position_scope("ses_a", &resolved("ses_owner", "task:ses_owner:other"), "")
        );
        assert_ne!(
            base,
            position_scope(
                "ses_a",
                &resolved("ses_owner", "task:ses_owner:notes"),
                "sub/a.txt"
            )
        );
        assert_eq!(
            base,
            position_scope("ses_a", &resolved("ses_owner", "task:ses_owner:notes"), "")
        );
    }

    #[test]
    fn managed_artifact_link_classification_never_touches_filesystem() {
        assert!(is_managed_artifact_link(
            "~/.ycoding/data/tasks/ses_owner/evidence-run4/",
            None,
            None,
        ));
        assert!(is_managed_artifact_link(
            "/Users/alice/.ycoding/data/tasks/ses_owner/evidence-run4/",
            None,
            None,
        ));
        assert!(is_managed_artifact_link(
            "~/.ycoding/data/tasks/ses_owner/",
            None,
            None,
        ));
        assert!(!is_managed_artifact_link(
            "~/.ycoding/data/tasks/",
            None,
            None,
        ));
        assert!(is_managed_artifact_link(
            "report/index.html",
            None,
            Some("/workspace/app"),
        ));
        assert!(is_managed_artifact_link(
            "evidence-run4/",
            None,
            Some("/workspace/app"),
        ));
        assert!(!is_managed_artifact_link(
            "src/lib.rs",
            Some(42),
            Some("/workspace/app"),
        ));
        assert!(!is_managed_artifact_link(
            "/outside/notes.html",
            None,
            Some("/workspace/app"),
        ));
    }

    #[test]
    fn server_error_classification_maps_runtime_states() {
        assert_eq!(
            classify_error(
                Some("ycoding.v5.Connector_Error"),
                Some("not_found"),
                "Artifact not found"
            )
            .kind,
            ArtifactErrorKind::Missing
        );
        assert_eq!(
            classify_error(
                Some("ycoding.v5.Connector_Error"),
                Some("forbidden"),
                "Artifact grant expired"
            )
            .kind,
            ArtifactErrorKind::Expired
        );
        assert_eq!(
            classify_error(
                Some("ycoding.v5.Connector_Error"),
                Some("invalid_message"),
                "Artifact is still generating"
            )
            .kind,
            ArtifactErrorKind::Generating
        );
        assert_eq!(
            classify_error(
                Some("ycoding.v5.Connector_Error"),
                Some("forbidden"),
                "Artifact path is not allowed"
            )
            .kind,
            ArtifactErrorKind::Denied
        );
        assert_eq!(
            classify_error(
                Some("ycoding.v5.Connector_Error"),
                Some("invalid_message"),
                "Artifact revision changed. Refresh the preview."
            )
            .kind,
            ArtifactErrorKind::Changed
        );
    }

    #[test]
    fn read_result_roundtrip_preserves_binary_bytes_revision_and_mime() {
        let domain = Domain::Object(vec![
            (utf16("data"), Domain::Bytes(vec![0x89, b'P', b'N', b'G'])),
            (utf16("size"), Domain::Number(4.0)),
            text_field("revision", "v1:4:12345"),
            text_field("mime", "image/png"),
        ]);
        let decoded = ReadResult::from_domain(&domain).unwrap();
        assert_eq!(decoded.data, vec![0x89, b'P', b'N', b'G']);
        assert_eq!(decoded.size, 4);
        assert_eq!(decoded.revision.as_deref(), Some("v1:4:12345"));
        assert_eq!(decoded.mime.as_deref(), Some("image/png"));
    }

    #[test]
    fn sanitize_save_filename_keeps_safe_basename_only() {
        assert_eq!(sanitize_save_filename("videos/01.webm"), "01.webm");
        assert_eq!(sanitize_save_filename("..\\..\\trace.zip"), "trace.zip");
        assert_eq!(sanitize_save_filename(".."), "artifact");
        assert_eq!(sanitize_save_filename(".\n"), "artifact");
        assert_eq!(sanitize_save_filename("bad\0name.bin"), "badname.bin");
    }

    #[test]
    fn active_save_target_respects_actions_and_preview_selection() {
        let mut state = ViewerState::loading(3, "ses_owner".into(), "evidence-run4/".into());
        assert!(state.active_save_target().is_none());
        let resolved = ResolvedArtifact {
            artifact_id: "task:ses_owner:evidence-run4".into(),
            owner_session_id: "ses_owner".into(),
            run_id: Some("run4".into()),
            display_name: "evidence-run4".into(),
            resolved_path: "/runtime/tasks/ses_owner/evidence-run4".into(),
            kind: "directory".into(),
            mime: "inode/directory".into(),
            size: 0,
            modified_ms: 1,
            revision: "dir:v1".into(),
            status: "ready".into(),
            report_entry: None,
            entry_count: Some(1),
            actions: vec!["list".into(), "read".into()],
        };
        state.resolved = Some(resolved.clone());
        state.content = ViewerContent::Folder {
            subpath: String::new(),
            entries: Vec::new(),
            total_count: 1,
            next_cursor: None,
            report_entry: None,
            kind_filter: String::new(),
            query: String::new(),
            directory_revision: "dir:v1".into(),
            loading_more: false,
            selected: Some(SelectedFileState::Ready(FilePreview {
                rel_path: "videos/01.webm".into(),
                name: "01.webm".into(),
                kind: "video".into(),
                mime: "video/webm".into(),
                size: 600_000,
                revision: "v1:600000:9".into(),
                body: FileBody::Metadata {
                    note: "Video metadata".into(),
                },
            })),
        };
        assert_eq!(
            state.active_save_target(),
            Some(SaveTarget {
                artifact_id: "task:ses_owner:evidence-run4".into(),
                resolved_path: "/runtime/tasks/ses_owner/evidence-run4".into(),
                resource: Some("videos/01.webm".into()),
                name: "01.webm".into(),
                expected_revision: Some("v1:600000:9".into()),
            })
        );
        state.resolved.as_mut().unwrap().actions = vec!["list".into()];
        assert!(state.active_save_target().is_none());
    }
}
