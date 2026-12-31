use crate::{
    artifact::{MediaSource, SaveTarget},
    ui::{self, MessagePart, State, ToolTime},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Queued,
    Preparing,
    Submitting,
    Generating,
    Paused,
    Downloading,
    Verifying,
    Completed,
    Uncertain,
    Interrupted,
    Cancelled,
    Failed,
}

impl Status {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Preparing => "Preparing",
            Self::Submitting => "Submitting",
            Self::Generating => "Generating",
            Self::Paused => "Paused",
            Self::Downloading => "Downloading",
            Self::Verifying => "Verifying",
            Self::Completed => "Completed",
            Self::Uncertain => "Submission uncertain",
            Self::Interrupted => "Interrupted",
            Self::Cancelled => "Cancelled",
            Self::Failed => "Failed",
        }
    }

    pub(crate) fn active(self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::Preparing
                | Self::Submitting
                | Self::Generating
                | Self::Paused
                | Self::Downloading
                | Self::Verifying
        )
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Paused | Self::Interrupted | Self::Uncertain => "waiting",
            _ => "running",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Original {
    #[serde(rename = "artifactID")]
    pub(crate) artifact: String,
    mime: String,
    pub bytes: u64,
    pub digest: String,
    width: u32,
    height: u32,
    duration_ms: u32,
    audio: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Poster {
    #[serde(rename = "artifactID")]
    artifact: String,
    mime: String,
    pub bytes: u64,
    pub digest: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Receipt {
    #[serde(rename = "jobID")]
    pub id: String,
    pub revision: u64,
    route: String,
    operation: String,
    model: String,
    aspect_ratio: String,
    duration: u8,
    resolution: String,
    audio: Option<bool>,
    pub stage: Status,
    pub progress: Option<u8>,
    estimated_credits: Option<u64>,
    confirmed_credits: Option<u64>,
    remote_may_continue: Option<bool>,
    code: Option<Issue>,
    #[serde(rename = "parentJobID")]
    pub parent: Option<String>,
    export: Option<String>,
    pub original: Option<Original>,
    pub poster: Option<Poster>,
}

fn lower_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("vid_")
        .is_some_and(|suffix| lower_hex(suffix, 32))
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    hex(&ring::digest::digest(&ring::digest::SHA256, bytes))
}

pub(crate) fn hex(hash: &ring::digest::Digest) -> String {
    hash.as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Issue {
    #[serde(alias = "quota", alias = "rate_limit")]
    Credits,
    #[serde(alias = "permission", alias = "revoked")]
    Denied,
    #[serde(alias = "authentication", alias = "sign_in", alias = "account_changed")]
    Account,
    Project,
    #[serde(alias = "refusal", alias = "refused")]
    Policy,
    #[serde(alias = "tab_lost")]
    TargetLost,
    #[serde(
        alias = "settings",
        alias = "unsupported_model",
        alias = "unsupported_operation"
    )]
    Unsupported,
    #[serde(alias = "takeover", alias = "takeover_required")]
    Paused,
    #[serde(
        alias = "invalid_video",
        alias = "video_mismatch",
        alias = "invalid_media",
        alias = "video_changed",
        alias = "media_changed"
    )]
    VerificationFailed,
    #[serde(
        alias = "transfer",
        alias = "transfer_interrupted",
        alias = "download_failed",
        alias = "download_interrupted"
    )]
    Download,
    #[serde(alias = "media_unavailable", alias = "video_unavailable")]
    Import,
    VideoLimit,
    #[serde(alias = "source")]
    Upload,
    #[serde(alias = "interrupted")]
    Restart,
    Timeout,
    Generation,
    #[serde(other)]
    Other,
}

impl Issue {
    fn label(self) -> &'static str {
        match self {
            Self::Credits => "Flow quota or credit limit reached",
            Self::Denied => "Access was denied",
            Self::Account => "Check the signed-in Flow account",
            Self::Project => "Check the selected Flow project",
            Self::Policy => "Flow refused this request",
            Self::TargetLost => "Flow tab unavailable",
            Self::Unsupported => "These video settings are unavailable",
            Self::Paused => "Complete the requested step in Chrome",
            Self::VerificationFailed => "Video verification failed",
            Self::Download => "Download interrupted",
            Self::Import => "Video import did not finish",
            Self::VideoLimit => "Video exceeds the supported limit",
            Self::Upload => "The selected media could not be uploaded",
            Self::Restart => "The connection was interrupted",
            Self::Timeout => "The operation timed out",
            Self::Generation => "Flow could not generate this video",
            Self::Other => "Check video status in this Session",
        }
    }
}

impl Receipt {
    pub(crate) fn parse(value: &Value) -> Option<Self> {
        if value.as_object()?.values().any(Value::is_null) {
            return None;
        }
        if value.get("code").is_some_and(|code| !code.is_string()) {
            return None;
        }
        let job = Self::deserialize(value).ok()?;
        let extend = job.operation == "extend";
        if job.route != "flow"
            || !valid_id(&job.id)
            || job.revision == 0
            || !matches!(
                job.operation.as_str(),
                "generate" | "animate" | "reference" | "edit" | "extend"
            )
            || !matches!(job.aspect_ratio.as_str(), "16:9" | "9:16")
            || !matches!(job.resolution.as_str(), "360p" | "720p")
            || job.progress.is_some_and(|p| p > 100)
            || job.parent.as_ref().is_some_and(|id| {
                !valid_id(id)
                    || id == &job.id
                    || !matches!(job.operation.as_str(), "edit" | "extend")
            })
            || !matches!(job.export.as_deref(), None | Some("saved" | "failed"))
        {
            return None;
        }
        let settings = match job.model.as_str() {
            "omni_flash_1_2" => (3..=if extend { 10 } else { 15 }).contains(&job.duration),
            "veo_3_1_lite" => {
                job.resolution == "720p"
                    && matches!(job.duration, 4 | 6 | 8)
                    && !matches!(job.operation.as_str(), "edit" | "extend")
                    && (job.operation != "reference" || job.duration == 8)
            }
            _ => false,
        };
        if !settings {
            return None;
        }
        if job.stage == Status::Completed {
            let clip = job.original.as_ref()?;
            let poster = job.poster.as_ref()?;
            let (w, h) = if job.resolution == "360p" {
                (640, 360)
            } else {
                (1280, 720)
            };
            let dimensions = if job.aspect_ratio == "16:9" {
                (w, h)
            } else {
                (h, w)
            };
            let millis = u32::from(job.duration) * 1000;
            if clip.artifact != format!("video:{}:original", job.id)
                || clip.mime != "video/mp4"
                || !(1..=134_217_728).contains(&clip.bytes)
                || !lower_hex(&clip.digest, 64)
                || (clip.width, clip.height) != dimensions
                || job.audio.is_some_and(|audio| audio != clip.audio)
                || if extend {
                    clip.duration_ms <= millis
                } else {
                    clip.duration_ms != millis
                }
                || poster.artifact != format!("video:{}:poster", job.id)
                || poster.mime != "image/jpeg"
                || !(1..=1_048_576).contains(&poster.bytes)
                || !lower_hex(&poster.digest, 64)
            {
                return None;
            }
        } else if job.original.is_some() || job.poster.is_some() || job.export.is_some() {
            return None;
        }
        Some(job)
    }

    fn can_resume(&self) -> bool {
        matches!(
            self.stage,
            Status::Paused | Status::Interrupted | Status::Uncertain
        ) || self.stage == Status::Failed
            && (self.remote_may_continue == Some(true)
                || matches!(
                    self.code,
                    Some(Issue::Download | Issue::Import | Issue::VerificationFailed)
                ))
    }

    pub(crate) fn follows(&self, previous: &Self) -> bool {
        self == previous
            || (self.id == previous.id
                && self.revision > previous.revision
                && self.operation == previous.operation
                && self.model == previous.model
                && self.duration == previous.duration
                && self.resolution == previous.resolution
                && self.aspect_ratio == previous.aspect_ratio
                && self.parent == previous.parent
                && previous.audio.is_none_or(|value| self.audio == Some(value))
                && (previous.stage.active()
                    || previous.can_resume()
                        && !matches!(
                            self.stage,
                            Status::Queued | Status::Preparing | Status::Submitting
                        )
                    || (self.stage == previous.stage
                        && self.original == previous.original
                        && self.poster == previous.poster)))
    }

    pub(crate) fn title(&self) -> String {
        let operation = match self.operation.as_str() {
            "animate" => "Animation",
            "reference" => "Reference video",
            "edit" => "Edited video",
            "extend" => "Extended video",
            _ => "Video",
        };
        let model = if self.model == "omni_flash_1_2" {
            "Omni Flash 1.2"
        } else {
            "Veo 3.1 Lite"
        };
        format!("{operation} · Flow · {model}")
    }

    pub(crate) fn settings(&self) -> String {
        let delta = if self.operation == "extend" { "+" } else { "" };
        let mut parts = vec![format!(
            "{delta}{} s · {} · {}",
            self.duration, self.aspect_ratio, self.resolution
        )];
        if let Some(clip) = &self.original {
            if self.operation == "extend" {
                parts.push(format!("{} s total", f64::from(clip.duration_ms) / 1000.));
            }
            parts.push(format!(
                "{} × {} · {}",
                clip.width,
                clip.height,
                crate::view::bytes(clip.bytes)
            ));
        }
        if let Some(audio) = self.original.as_ref().map(|clip| clip.audio).or(self.audio) {
            parts.push(if audio { "Audio on" } else { "Audio off" }.into());
        }
        parts.join(" · ")
    }

    pub(crate) fn details(&self) -> String {
        let mut parts = Vec::new();
        if let Some(credits) = self.estimated_credits {
            parts.push(format!("{credits} credits estimated"));
        }
        if let Some(credits) = self.confirmed_credits {
            parts.push(format!("{credits} credits confirmed"));
        }
        if let Some(export) = &self.export {
            parts.push(
                if export == "saved" {
                    "Saved"
                } else {
                    "Save failed"
                }
                .into(),
            );
        }
        if self.stage == Status::Paused {
            parts.push(Issue::Paused.label().into());
        } else if let Some(reason) = self.code {
            parts.push(reason.label().into());
        }
        if self.stage == Status::Uncertain {
            parts.push("Do not submit again".into());
        }
        if self.remote_may_continue == Some(true) {
            parts.push("Remote work may continue and may use credits".into());
        }
        parts.join(" · ")
    }

    pub(crate) fn stage_label(&self) -> String {
        let label = self.stage.label();
        self.progress
            .filter(|_| self.stage.active())
            .map_or_else(|| label.into(), |p| format!("{label} · {p}%"))
    }

    pub(crate) fn summary(&self) -> String {
        [
            self.stage_label(),
            self.title(),
            self.settings(),
            self.details(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Card {
    pub(crate) tool: String,
    pub(crate) index: usize,
    pub(crate) job: Receipt,
    pub(crate) time: ToolTime,
}

pub(crate) fn calls(value: &Value) -> impl Iterator<Item = &Value> {
    value["toolCalls"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|call| call["tool"] == "video_gen" || call["name"] == "video_gen")
}

fn nested(call: &Value) -> bool {
    call["name"] == "video_gen"
        && call["tool"] == "video_gen"
        && call["id"].as_str().is_some_and(|s| !s.is_empty())
        && call["index"].as_u64().is_some()
        && call.get("executed").is_none_or(|v| *v == false)
}

pub(crate) fn progress(value: &Value) -> Option<String> {
    let receipts = value.get("video").into_iter().chain(
        calls(value)
            .filter(|call| {
                nested(call) && matches!(call["status"].as_str(), Some("running" | "completed"))
            })
            .map(|call| &call["structured"]["video"]),
    );
    let labels = receipts
        .filter_map(Receipt::parse)
        .map(|job| job.summary())
        .collect::<Vec<_>>();
    (!labels.is_empty()).then(|| labels.join("\n"))
}

fn request_matches(input: &Value, job: &Receipt) -> bool {
    if input.is_null() {
        return true;
    }
    let Some(fields) = input.as_object() else {
        return false;
    };
    if matches!(
        input["operation"].as_str(),
        Some("status" | "cancel" | "resume" | "save")
    ) {
        return input["jobID"] == job.id.as_str()
            && fields
                .keys()
                .all(|field| matches!(field.as_str(), "operation" | "jobID" | "savePath"))
            && (input["operation"] == "save") == fields.contains_key("savePath");
    }
    !fields.contains_key("jobID")
        && fields
            .get("operation")
            .is_none_or(|op| op == job.operation.as_str())
        && fields
            .get("route")
            .is_none_or(|route| matches!(route.as_str(), Some("auto" | "flow")))
        && fields
            .get("model")
            .is_none_or(|model| model == job.model.as_str())
        && fields
            .get("aspectRatio")
            .is_none_or(|aspect| aspect == job.aspect_ratio.as_str())
        && fields
            .get("resolution")
            .is_none_or(|resolution| resolution == job.resolution.as_str())
        && fields.get("duration").is_none_or(|n| {
            job.operation != "extend" && n.as_u64() == Some(u64::from(job.duration))
        })
        && fields.get("extendBy").is_none_or(|n| {
            job.operation == "extend" && n.as_u64() == Some(u64::from(job.duration))
        })
        && fields
            .get("audio")
            .is_none_or(|audio| audio.as_bool().is_some_and(|a| Some(a) == job.audio))
        && input["inputs"][0].get("jobID").is_none_or(|id| {
            id.as_str()
                .is_some_and(|id| job.parent.as_deref() == Some(id))
        })
}

fn failure(call: &Value) -> &'static str {
    let error = &call["error"];
    match error["type"]
        .as_str()
        .and_then(|kind| kind.rsplit('.').next())
    {
        Some("cancelled" | "canceled") => return "Video cancelled",
        Some("aborted") if error["message"] == "Step interrupted" => return "Video cancelled",
        Some("aborted" | "interrupted" | "stalled") => {
            return "Video interrupted · Check the existing job before trying again";
        }
        _ => {}
    }
    match error["message"].as_str() {
        Some("Video cancellation is pending; remote work may continue and use credits") => {
            "Cancellation pending · Remote work may continue and may use credits"
        }
        Some(
            "Insufficient included Flow credits. Nothing was submitted."
            | "Included subscription credits are insufficient or unverified. Nothing was submitted.",
        ) => Issue::Credits.label(),
        Some("The signed-in Flow account is unavailable or changed. Nothing was submitted.") => {
            Issue::Account.label()
        }
        Some(
            "ACP video generation is unavailable: no verified native Antigravity operation. Nothing was submitted.",
        ) => "ACP video generation is unavailable · Nothing was submitted",
        Some(
            "Google Flow needs a paired YCoding Chrome extension with video transfer support. Nothing was submitted.",
        ) => "Pair the Chrome extension with video support · Nothing was submitted",
        Some(
            "Video generation denied by policy"
            | "Flow access denied or the granted target changed",
        ) => Issue::Denied.label(),
        Some("No uniquely recorded provider item can be resumed. Generate was not repeated.") => {
            "No matching video to resume · Nothing was resubmitted"
        }
        _ => "Video failed",
    }
}

pub(crate) fn project(
    item: &Value,
    name: &str,
    time: ToolTime,
    parts: &mut Vec<MessagePart>,
) -> bool {
    let state = &item["state"];
    let direct = name == "video_gen";
    if !direct && name != "execute" {
        return false;
    }
    let mut nested_calls = calls(&state["structured"]).peekable();
    let tool = item["id"].as_str().unwrap_or_default();
    let native = item["executed"] == false && !tool.is_empty();
    let mut append = |index: usize, call: &Value, trusted: bool| {
        let running = matches!(
            call["status"].as_str(),
            Some("running" | "pending" | "streaming")
        );
        if native
            && trusted
            && call["error"].is_null()
            && call["structured"]["error"].is_null()
            && (call["status"] == "completed" || running)
            && let Some(job) = Receipt::parse(&call["structured"]["video"])
            && (!running || job.stage.active() && (direct || state["status"] == "running"))
            && request_matches(&call["input"], &job)
        {
            parts.push(MessagePart::Video(Box::new(Card {
                tool: tool.into(),
                index,
                job,
                time,
            })));
        } else {
            let label = if running {
                "Preparing video…"
            } else if call["status"] == "error" {
                failure(call)
            } else {
                "Video unavailable"
            };
            parts.push(MessagePart::Tool {
                id: if direct {
                    tool.into()
                } else {
                    format!("{tool}-video-{index}")
                },
                name: "video_gen".into(),
                status: if running { "running" } else { "error" }.into(),
                input: String::new(),
                content: vec![label.into()],
                executed: item["executed"].as_bool(),
                time,
                structured: None,
                result: None,
                error: None,
            });
        }
    };
    if direct {
        append(0, state, true);
    } else if nested_calls.peek().is_some() {
        for (index, call) in nested_calls.enumerate() {
            append(
                index,
                call,
                nested(call)
                    && matches!(
                        state["status"].as_str(),
                        Some("running" | "completed" | "error")
                    ),
            );
        }
    } else if state["structured"].get("video").is_some()
        || state["input"]["code"]
            .as_str()
            .is_some_and(|s| s.contains("video_gen"))
    {
        append(0, state, false);
    } else {
        return false;
    }
    true
}

pub(crate) fn deduplicate(messages: &mut [crate::workspace::Message]) {
    let mut latest: HashMap<String, Receipt> = HashMap::new();
    for part in messages.iter().flat_map(|message| &message.parts) {
        if let MessagePart::Video(card) = part {
            latest
                .entry(card.job.id.clone())
                .and_modify(|job| {
                    if card.job.revision > job.revision && card.job.follows(job) {
                        *job = card.job.clone();
                    }
                })
                .or_insert_with(|| card.job.clone());
        }
    }
    if latest.is_empty() {
        return;
    }
    for message in messages {
        message.parts.retain_mut(|part| {
            let MessagePart::Video(card) = part else {
                return true;
            };
            let Some(job) = latest.remove(&card.job.id) else {
                return false;
            };
            card.job = job;
            true
        });
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Owner {
    pub(crate) revision: u64,
    generation: u64,
    epoch: String,
    origin: Option<String>,
    revert: Option<String>,
    pub(crate) session: String,
    message: String,
    pub(crate) id: String,
    tool: String,
    index: usize,
    initial: u64,
}

impl Owner {
    pub(crate) fn for_message(state: &State, message: &str, id: &str) -> Option<Self> {
        let pages = ui::current_pages(state)?;
        let session = ui::image_owner(state, pages.revision, message)?;
        if state.page != ui::Page::Chat
            || state.dot_thread.is_some()
            || state.deleting.contains_key(session)
            || state.chat.videos.blocked
            || pages.page.epoch.is_empty()
        {
            return None;
        }
        let row = crate::view::visible(&state.chat.transcript, Some(pages.revision))?
            .iter()
            .find(|row| !row.from_user && row.id == message)?;
        let card = row.parts.iter().find_map(|part| match part {
            MessagePart::Video(card) if card.job.id == id => Some(card),
            _ => None,
        })?;
        Some(Self {
            revision: pages.revision,
            generation: pages.generation,
            epoch: pages.page.epoch.clone(),
            origin: pages
                .page
                .origin
                .as_ref()
                .map(|url| ycoding_protocol::transcript::segment_revision(url.as_str().as_bytes())),
            revert: pages.page.revert.clone(),
            session: session.into(),
            message: message.into(),
            id: id.into(),
            tool: card.tool.clone(),
            index: card.index,
            initial: card.job.revision,
        })
    }

    pub(crate) fn record<'a>(&self, state: &'a State) -> Option<&'a Receipt> {
        if Self::for_message(state, &self.message, &self.id).as_ref() != Some(self) {
            return None;
        }
        crate::view::visible(&state.chat.transcript, Some(self.revision))?
            .iter()
            .find(|row| row.id == self.message)?
            .parts
            .iter()
            .find_map(|part| match part {
                MessagePart::Video(card) if card.job.id == self.id => Some(&card.job),
                _ => None,
            })
    }

    pub(crate) fn prepared<'a>(&self, state: &'a State) -> Option<&'a Prepared> {
        let held = state.chat.videos.jobs.get(&self.id)?;
        (held.owner == *self && held.job.follows(self.record(state)?)).then_some(held)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Deck {
    pub jobs: HashMap<String, Prepared>,
    pub blocked: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Prepared {
    pub owner: Owner,
    pub job: Receipt,
    pub source: Option<MediaSource>,
    pub poster: Option<Arc<[u8]>>,
    pub error: Option<&'static str>,
    pub token: u64,
    pub saving: bool,
    pub notice: Option<&'static str>,
}

impl Prepared {
    pub(crate) fn new(owner: Owner, job: Receipt) -> Self {
        Self {
            owner,
            job,
            source: None,
            poster: None,
            error: None,
            token: 0,
            saving: false,
            notice: None,
        }
    }

    pub(crate) fn selection(&self) -> Selection {
        Selection {
            owner: self.owner.clone(),
            revision: self.job.revision,
            token: self.token,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selection {
    pub(crate) owner: Owner,
    revision: u64,
    token: u64,
}

impl Selection {
    pub(crate) fn current<'a>(&self, state: &'a State) -> Option<&'a Prepared> {
        self.owner.prepared(state).filter(|p| {
            p.token == self.token && p.job.revision == self.revision && p.error.is_none()
        })
    }

    pub(crate) fn media(&self, size: u64, revision: String) -> MediaSource {
        let artifact = format!("video:{}:original", self.owner.id);
        MediaSource {
            revision: self.owner.revision,
            session_id: self.owner.session.clone(),
            video: Some(Box::new(self.clone())),
            target: SaveTarget {
                artifact_id: artifact.clone(),
                resolved_path: artifact,
                resource: None,
                name: "video.mp4".into(),
                expected_revision: Some(revision),
            },
            size,
            content_type: "public.mpeg-4",
            extension: "mp4",
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn draft(&self, state: &State, action: Control) -> Option<String> {
        let held = self.current(state)?;
        let stage = held.job.stage;
        let verb = match action {
            Control::Status => "Check status of",
            Control::Resume if held.job.can_resume() => "Resume",
            Control::Cancel if stage.active() => "Cancel",
            Control::Edit | Control::Extend | Control::Save
                if held
                    .source
                    .as_ref()
                    .is_some_and(|source| source.current(state)) =>
            {
                match action {
                    Control::Save => "Save original for",
                    Control::Edit if held.job.model == "omni_flash_1_2" => "Edit",
                    Control::Extend if held.job.model == "omni_flash_1_2" => "Extend",
                    _ => return None,
                }
            }
            _ => return None,
        };
        Some(format!("{verb} video job {} with video_gen", self.owner.id))
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn current_receipt<'a>(state: &'a State, job: &'a Receipt) -> &'a Receipt {
    state
        .chat
        .videos
        .jobs
        .get(&job.id)
        .filter(|held| held.owner.prepared(state).is_some())
        .map_or(job, |held| &held.job)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Control {
    Status,
    Cancel,
    Resume,
    Edit,
    Extend,
    Save,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Watch(Owner, u64),
    Leave(Owner, u64),
    Refresh(Owner, u64),
    Draft(Selection, Control),
    Play(Selection),
    StopPlayback(Selection),
    Download(Selection),
    Save(Selection, std::path::PathBuf),
}
