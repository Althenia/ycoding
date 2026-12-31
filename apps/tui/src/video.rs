use crate::{
    attachment, chrome,
    graphics::{self, Picture, store::Image},
    session::{App, Modal},
    style::Color,
    terminal::{Frame, Hit},
    wire::field,
};
use futures_channel::oneshot;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use ycoding_client::Location;

mod transfer;
mod viewer;
use transfer::{Asset, Delivery, Intent};
pub(crate) use transfer::{Reply, Request};
pub(crate) use viewer::{Viewer, edit, frame};

const STATUS_LIMIT: u64 = 8192;
const POSTER_LIMIT: u64 = 1_048_576;
const ORIGINAL_LIMIT: u64 = 134_217_728;
const MAX_READS: usize = 4;
const MAX_POSTERS: usize = 8;
static SERIAL: AtomicU64 = AtomicU64::new(1);
const RECHECK: Duration = Duration::from_secs(3);

pub(crate) fn tool(part: &Value) -> bool {
    attachment::media_tool(part, "video_gen")
        || part["name"] == "execute" && part["state"]["structured"].get("video").is_some()
}

fn hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn valid_id(id: &str) -> bool {
    id.strip_prefix("vid_").is_some_and(|value| hex(value, 32))
}

fn positive(value: &Value, name: &str) -> Option<u64> {
    value[name]
        .as_u64()
        .filter(|n| (1..=9_007_199_254_740_991).contains(n))
}

#[derive(Clone, PartialEq, Eq)]
struct Media {
    bytes: u64,
    digest: String,
}

impl Media {
    fn parse(value: &Value, id: &str, asset: Asset) -> Option<Self> {
        let bytes = positive(value, "bytes")?;
        let digest = field(value, "digest")?;
        if value.as_object()?.keys().any(|key| {
            !matches!(key.as_str(), "artifactID" | "mime" | "bytes" | "digest")
                && !(asset == Asset::Original
                    && matches!(key.as_str(), "width" | "height" | "durationMs" | "audio"))
        }) {
            return None;
        }
        (value["artifactID"] == asset.id(id)
            && value["mime"] == asset.mime()
            && bytes <= asset.limit()
            && hex(digest, 64))
        .then(|| Self {
            bytes,
            digest: digest.into(),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Movie {
    data: Media,
    width: u32,
    height: u32,
    duration: u64,
    audio: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Job {
    id: String,
    revision: u64,
    operation: &'static str,
    model: &'static str,
    aspect: &'static str,
    resolution: &'static str,
    seconds: u64,
    audio: Option<bool>,
    stage: &'static str,
    progress: Option<u64>,
    estimate: Option<u64>,
    confirmed: Option<u64>,
    remote: bool,
    reason: Option<&'static str>,
    parent: Option<String>,
    export: Option<&'static str>,
    movie: Option<Movie>,
    poster: Option<Media>,
}

fn reason(code: &str) -> &'static str {
    match code {
        "quota" | "quota_exhausted" | "insufficient_credits" | "budget" => {
            "Not enough included Flow credits"
        }
        "permission_denied" | "denied" | "forbidden" | "access_denied" => "Access denied",
        "wrong_account" | "account_changed" | "profile_changed" => "The Flow account changed",
        "paused" | "takeover" | "login_required" => "Continue in the paired browser",
        "unsupported" | "unavailable" | "unsupported_model" => {
            "Unavailable for this model or account"
        }
        "target_lost" | "tab_lost" | "extension_lost" => "Lost the Flow tab",
        "upload_failed" => "Upload failed",
        "download_failed" | "download_interrupted" => "Download interrupted",
        "verification_failed" | "invalid_media" => "Video verification failed",
        "timeout" | "timed_out" => "Timed out",
        "ambiguous" | "uncertain" | "ambiguous_submission" => "Submission not confirmed",
        "refused" | "refusal" => "Flow declined the request",
        "cancelled" => "Stopped locally",
        _ => "Check the job in Flow",
    }
}

impl Job {
    fn parse(value: &Value) -> Option<Self> {
        let id = field(value, "jobID")?;
        if !valid_id(id)
            || value["route"] != "flow"
            || value.as_object()?.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "jobID"
                        | "revision"
                        | "route"
                        | "operation"
                        | "model"
                        | "aspectRatio"
                        | "resolution"
                        | "duration"
                        | "audio"
                        | "stage"
                        | "progress"
                        | "estimatedCredits"
                        | "confirmedCredits"
                        | "remoteMayContinue"
                        | "code"
                        | "parentJobID"
                        | "export"
                        | "poster"
                        | "original"
                )
            })
            || value.get("code").is_some_and(|code| !code.is_string())
        {
            return None;
        }
        let select = |key: &str, values: &'static [&'static str]| {
            values.iter().copied().find(|&v| value[key] == v)
        };
        let operation = select(
            "operation",
            &["generate", "animate", "reference", "edit", "extend"],
        )?;
        let aspect = select("aspectRatio", &["16:9", "9:16"])?;
        let resolution = select("resolution", &["360p", "720p"])?;
        let seconds = positive(value, "duration")?;
        let model = match field(value, "model")? {
            "omni_flash_1_2"
                if (3..=15).contains(&seconds) && (operation != "extend" || seconds <= 10) =>
            {
                "Omni Flash 1.2"
            }
            "veo_3_1_lite"
                if !matches!(operation, "edit" | "extend")
                    && resolution == "720p"
                    && matches!(seconds, 4 | 6 | 8)
                    && (operation != "reference" || seconds == 8) =>
            {
                "Veo 3.1 Lite"
            }
            _ => return None,
        };
        let stage = select(
            "stage",
            &[
                "queued",
                "preparing",
                "submitting",
                "generating",
                "paused",
                "downloading",
                "verifying",
                "completed",
                "uncertain",
                "interrupted",
                "cancelled",
                "failed",
            ],
        )?;
        let export = select("export", &["saved", "failed"]);
        let parent = field(value, "parentJobID");
        if value.get("parentJobID").is_some() && !parent.is_some_and(|p| p != id && valid_id(p))
            || value.get("export").is_some() && export.is_none()
            || value
                .get("progress")
                .is_some_and(|p| p.as_u64().is_none_or(|n| n > 100))
            || ["estimatedCredits", "confirmedCredits"].iter().any(|&key| {
                value
                    .get(key)
                    .is_some_and(|v| v.as_u64().is_none_or(|n| n > 9_007_199_254_740_991))
            })
            || ["audio", "remoteMayContinue"]
                .iter()
                .any(|&key| value.get(key).is_some_and(|v| !v.is_boolean()))
            || stage != "completed"
                && (value.get("poster").is_some() || value.get("original").is_some())
            || stage == "completed" && value.get("original").is_none()
        {
            return None;
        }
        let movie = if let Some(original) = value.get("original") {
            let width = u32::try_from(positive(original, "width")?).ok()?;
            let height = u32::try_from(positive(original, "height")?).ok()?;
            let audio = original["audio"].as_bool()?;
            if u64::from(width) * u64::from(height) > 4096 * 2160
                || value["audio"]
                    .as_bool()
                    .is_some_and(|requested| requested != audio)
            {
                return None;
            }
            Some(Movie {
                data: Media::parse(original, id, Asset::Original)?,
                width,
                height,
                duration: positive(original, "durationMs")?,
                audio,
            })
        } else {
            None
        };
        let poster = if let Some(poster) = value.get("poster") {
            Some(Media::parse(poster, id, Asset::Poster)?)
        } else {
            None
        };
        Some(Self {
            id: id.into(),
            revision: positive(value, "revision")?,
            operation,
            model,
            aspect,
            resolution,
            seconds,
            audio: value["audio"].as_bool(),
            stage,
            progress: value["progress"].as_u64(),
            estimate: value["estimatedCredits"].as_u64(),
            confirmed: value["confirmedCredits"].as_u64(),
            remote: value["remoteMayContinue"] == true,
            reason: field(value, "code").map(reason),
            parent: parent.map(str::to_owned),
            export,
            movie,
            poster,
        })
    }

    fn active(&self) -> bool {
        matches!(
            self.stage,
            "queued"
                | "preparing"
                | "submitting"
                | "generating"
                | "paused"
                | "downloading"
                | "verifying"
        )
    }

    fn color(&self) -> Color {
        match self.stage {
            "completed" => chrome::SUCCESS,
            "paused" | "uncertain" | "interrupted" => chrome::WARNING,
            "failed" | "cancelled" => chrome::ERROR,
            _ => chrome::INFO,
        }
    }

    fn title(&self) -> String {
        let progress = self
            .progress
            .filter(|_| self.active())
            .map_or_else(String::new, |p| format!(" {p}%"));
        format!("Google Flow · {} · {}{progress}", self.model, self.stage)
    }

    fn settings(&self) -> String {
        let audio = match self.audio.or_else(|| self.movie.as_ref().map(|m| m.audio)) {
            Some(true) => "audio on",
            Some(false) => "audio off",
            None => "audio not reported",
        };
        let sign = if self.operation == "extend" { "+" } else { "" };
        format!(
            "{} · {sign}{}s · {} · {} · {audio} · 1 video",
            self.operation, self.seconds, self.aspect, self.resolution
        )
    }

    fn credits(&self) -> String {
        let amount = |number: Option<u64>, label: &str| {
            number.map_or_else(
                || format!("{label} not reported"),
                |n| format!("{n} {label}"),
            )
        };
        format!(
            "Flow credits · {} · {}",
            amount(self.estimate, "estimated"),
            amount(self.confirmed, "confirmed")
        )
    }

    fn detail(&self) -> Option<String> {
        if self.remote {
            return Some("Flow may continue and use credits. No automatic replay.".into());
        }
        if matches!(self.stage, "uncertain" | "interrupted") {
            return Some("Check Flow before retrying. No automatic replay.".into());
        }
        if self.stage == "completed" {
            let Some(movie) = &self.movie else {
                return Some("Original unavailable".into());
            };
            let export = match self.export {
                Some("saved") => " · exported",
                Some("failed") => " · export failed",
                _ => "",
            };
            return Some(format!(
                "{}×{} · {} ms · {}{export}",
                movie.width,
                movie.height,
                movie.duration,
                crate::files::size_label(Some(movie.data.bytes))
            ));
        }
        self.reason.map(str::to_owned)
    }

    fn follows(&self, previous: &Self) -> bool {
        self.id == previous.id
            && self.operation == previous.operation
            && self.model == previous.model
            && self.aspect == previous.aspect
            && self.seconds == previous.seconds
            && self.resolution == previous.resolution
            && self.parent == previous.parent
            && (previous.audio.is_none() || self.audio == previous.audio)
            && (self.revision > previous.revision || self == previous)
            && (previous.stage != "cancelled" || self.stage == "cancelled")
            && previous
                .movie
                .as_ref()
                .is_none_or(|m| self.movie.as_ref() == Some(m))
    }
}

fn receipt(state: &Value) -> Option<Job> {
    let job = Job::parse(&state["structured"]["video"])?;
    let failed = !state["error"].is_null() || state["structured"]["error"] == true;
    match field(state, "status")? {
        "completed" if !failed => {}
        "error" if !job.active() && job.stage != "completed" => {}
        _ => return None,
    }
    let input = &state["input"];
    if input.get("jobID").is_some_and(|id| id != job.id.as_str())
        || field(input, "operation").is_some_and(|op| {
            !matches!(op, "status" | "cancel" | "save" | "resume") && op != job.operation
        })
        || input
            .get("route")
            .is_some_and(|route| route != "flow" && route != "auto")
    {
        return None;
    }
    Some(job)
}

fn fallback(state: &Value, local: bool) -> String {
    match field(state, "status") {
        Some("running" | "streaming") => {
            if local
                && let Some(job) = Job::parse(&state["structured"]["video"]).filter(Job::active)
            {
                return format!(
                    "Video · {}\n{}\n{}",
                    job.title(),
                    job.settings(),
                    job.credits()
                );
            }
            "Video · preparing".into()
        }
        Some("error") if state["error"]["type"] == "aborted" => "Video · cancelled".into(),
        Some("error") => "Video · failed · check the tool result".into(),
        _ => "Video · result unavailable".into(),
    }
}

pub(crate) fn summary(part: &Value) -> Option<String> {
    if !tool(part) {
        return None;
    }
    let mut rows = Vec::new();
    for (state, local) in attachment::media_calls(part, "video_gen") {
        if let Some(job) = receipt(state).filter(|_| local) {
            rows.extend([
                format!("Video · {}", job.title()),
                job.settings(),
                job.credits(),
            ]);
            rows.extend(job.detail());
        } else {
            rows.push(fallback(state, local));
        }
    }
    if rows.is_empty() {
        rows.push(fallback(&part["state"], part["executed"] == false));
    }
    Some(rows.join("\n"))
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Card {
    message: String,
    call: String,
    job: Job,
}

impl Card {
    pub(crate) fn storage(cards: &[Self]) -> usize {
        std::mem::size_of_val(cards)
            + cards
                .iter()
                .map(|card| {
                    card.message.capacity()
                        + card.call.capacity()
                        + card.job.id.capacity()
                        + card.job.parent.as_ref().map_or(0, String::capacity)
                        + card
                            .job
                            .poster
                            .as_ref()
                            .map_or(0, |poster| poster.digest.capacity())
                        + card
                            .job
                            .movie
                            .as_ref()
                            .map_or(0, |movie| movie.data.digest.capacity())
                })
                .sum::<usize>()
    }
}

fn inventory(app: &App) -> BTreeMap<String, Card> {
    let mut jobs = BTreeMap::<String, Card>::new();
    let Some(session) = app.image_session() else {
        return jobs;
    };
    for message in &app.transcript.messages {
        if message["type"] != "assistant"
            || message
                .get("sessionID")
                .is_some_and(|owner| owner != session)
        {
            continue;
        }
        let Some(id) = field(message, "id") else {
            continue;
        };
        for part in message["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| tool(part))
        {
            let Some(call) = field(part, "id") else {
                continue;
            };
            for (state, local) in attachment::media_calls(part, "video_gen") {
                let Some(job) = receipt(state).filter(|_| local) else {
                    continue;
                };
                if let Some(card) = jobs.get_mut(&job.id) {
                    if job.follows(&card.job) {
                        card.job = job;
                    }
                } else {
                    jobs.insert(
                        job.id.clone(),
                        Card {
                            message: id.into(),
                            call: call.into(),
                            job,
                        },
                    );
                }
            }
        }
    }
    jobs
}

pub(crate) fn entries(app: &App) -> Vec<(String, String, String)> {
    inventory(app)
        .into_iter()
        .map(|(id, card)| {
            let job = current_job(app, &card);
            (id, job.title(), job.settings())
        })
        .collect()
}

pub(crate) struct Index(BTreeMap<String, Arc<[Card]>>);

impl Index {
    pub(crate) fn new(app: &App) -> Self {
        let mut by_message = BTreeMap::<String, Vec<Card>>::new();
        for mut card in inventory(app).into_values() {
            card.job = current_job(app, &card).clone();
            by_message
                .entry(card.message.clone())
                .or_default()
                .push(card);
        }
        Self(
            by_message
                .into_iter()
                .map(|(id, cards)| (id, cards.into()))
                .collect(),
        )
    }

    pub(crate) fn rows(&self, id: &str) -> Option<Arc<[Card]>> {
        self.0.get(id).cloned()
    }
}

pub(crate) fn hit_id(hit: &Hit) -> Option<&str> {
    let Hit::Toggle { target, .. } = hit else {
        return None;
    };
    target.strip_prefix("video:").filter(|id| valid_id(id))
}

pub(crate) struct Inline<'a> {
    pub id: Option<&'a str>,
    pub poster: bool,
    pub lines: Vec<(String, Color)>,
}

impl Inline<'_> {
    fn status(state: &Value, local: bool) -> Self {
        Self {
            id: None,
            poster: false,
            lines: vec![(fallback(state, local), chrome::SUBDUED)],
        }
    }
}

pub(crate) fn inline<'a>(part: &Value, cards: &'a [Card]) -> Vec<Inline<'a>> {
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let mut any = false;
    for (state, local) in attachment::media_calls(part, "video_gen") {
        any = true;
        let Some(job) = receipt(state).filter(|_| local) else {
            rows.push(Inline::status(state, local));
            continue;
        };
        let Some(card) = cards
            .iter()
            .find(|c| c.job.id == job.id && part["id"] == c.call)
        else {
            continue;
        };
        let job = &card.job;
        if !seen.insert(&job.id) {
            continue;
        }
        let mut lines = vec![
            (job.title(), job.color()),
            (job.settings(), chrome::TEXT),
            (job.credits(), chrome::SUBDUED),
        ];
        if let Some(detail) = job.detail() {
            let tone = if job.export == Some("failed") || job.remote || job.stage != "completed" {
                chrome::WARNING
            } else {
                chrome::SUBDUED
            };
            lines.push((detail, tone));
        }
        lines.push(("Video details".into(), chrome::ACTIVE));
        rows.push(Inline {
            id: Some(&job.id),
            poster: job.poster.is_some(),
            lines,
        });
    }
    if !any {
        rows.push(Inline::status(&part["state"], part["executed"] == false));
    }
    rows
}

#[derive(Clone, PartialEq, Eq)]
struct Owner {
    session: String,
    location: Location,
    epoch: String,
    agent: Value,
    ceiling: Value,
}

impl Owner {
    fn capture(app: &App) -> Option<Self> {
        Some(Self {
            session: app.image_session()?.to_owned(),
            location: app.location.clone(),
            epoch: app.backend_epoch().into(),
            agent: app.transcript.info["agent"].clone(),
            ceiling: app.transcript.info["permissionCeiling"].clone(),
        })
    }

    fn current(&self, app: &App) -> bool {
        app.image_session() == Some(self.session.as_str())
            && self.epoch == app.backend_epoch()
            && self.location == app.location
            && self.agent == app.transcript.info["agent"]
            && self.ceiling == app.transcript.info["permissionCeiling"]
    }
}

struct Pending {
    serial: u64,
    intent: Intent,
    _cancel: oneshot::Sender<()>,
}

struct Watch {
    source: Card,
    job: Job,
    pending: Option<Pending>,
    next: Option<Instant>,
    failure: Option<&'static str>,
    poster: Option<Image>,
}

impl Watch {
    fn new(source: Card) -> Self {
        Self {
            job: source.job.clone(),
            source,
            pending: None,
            next: None,
            failure: None,
            poster: None,
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    owner: Option<Owner>,
    watches: BTreeMap<String, Watch>,
}

impl State {
    fn current(&self, app: &App) -> bool {
        self.owner.as_ref().is_some_and(|owner| owner.current(app))
    }

    pub(crate) fn refresh_at(&self) -> Option<Instant> {
        if self
            .watches
            .values()
            .filter(|w| w.pending.is_some())
            .count()
            >= MAX_READS
        {
            return None;
        }
        self.watches.values().filter_map(|w| w.next).min()
    }
}

fn current_job<'a>(app: &'a App, card: &'a Card) -> &'a Job {
    if let Some(watch) = app.videos.watches.get(&card.job.id)
        && watch.source == *card
        && app.videos.current(app)
    {
        &watch.job
    } else {
        &card.job
    }
}

fn active(app: &App) -> bool {
    !app.terminal_hidden()
        && !app.finder_open()
        && app.session_preview.is_none()
        && app.message_menu.is_none()
        && app.more_tools.is_none()
        && (matches!(app.modal, Modal::None) || crate::files::video(app).is_some())
}

pub(crate) fn disconnect(app: &mut App) {
    if crate::files::video(app).is_some() {
        crate::files::close_video(app);
    }
    if !app.videos.watches.is_empty() {
        graphics::retire();
    }
    app.videos = State::default();
}

pub(crate) fn resolve(app: &App, frame: &mut Frame) {
    if app.videos.watches.is_empty() || !active(app) || !app.videos.current(app) {
        return;
    }
    let mut inventory = None;
    for line in &mut frame.lines {
        if line.images.is_empty() {
            continue;
        }
        let Some(id) = line.hit.as_ref().and_then(hit_id) else {
            continue;
        };
        let Some(watch) = app.videos.watches.get(id) else {
            continue;
        };
        if inventory
            .get_or_insert_with(|| self::inventory(app))
            .get(id)
            != Some(&watch.source)
        {
            continue;
        }
        for slice in &mut line.images {
            if let Some(image) = &watch.poster {
                slice.picture = Picture::Ready(image.clone());
            } else if watch.failure.is_some() {
                slice.picture = Picture::Missing("Unavailable".into());
            }
        }
    }
}

pub(crate) fn observe(app: &mut App, frame: &Frame) {
    let viewer = crate::files::video(app);
    let mut visible = BTreeSet::new();
    if active(app) {
        if let Some(viewer) = viewer {
            if viewer.owner.current(app) && !frame.lines.is_empty() && frame.width >= 20 {
                visible.insert(viewer.id.clone());
            }
        } else {
            for line in &frame.lines {
                if let Some(id) = line.hit.as_ref().and_then(hit_id) {
                    visible.insert(id.to_owned());
                }
            }
        }
    }
    if visible.is_empty() {
        if !app.videos.watches.is_empty() {
            graphics::retire();
            app.videos = State::default();
        }
        if let Some(viewer) = crate::files::video_mut(app) {
            viewer.interrupt();
        }
        return;
    }
    let mut sources = inventory(app);
    let mut previous = std::mem::take(&mut app.videos);
    let mut state = State {
        owner: Owner::capture(app),
        ..State::default()
    };
    if state.owner != previous.owner {
        previous.watches.clear();
    }
    for id in visible {
        let Some(source) = sources.remove(&id) else {
            continue;
        };
        let mut watch = previous
            .watches
            .remove(&id)
            .filter(|w| w.source == source)
            .unwrap_or_else(|| Watch::new(source));
        if let Some(pending) = &watch.pending
            && pending.intent.asset() == Asset::Original
            && !crate::files::video(app).is_some_and(|v| v.transfer == Some(pending.serial))
        {
            watch.pending = None;
        }
        state.watches.insert(id, watch);
    }
    if previous.watches.values().any(|w| w.poster.is_some()) {
        graphics::retire();
    }
    app.videos = state;
    let stale = crate::files::video(app).is_some_and(|v| {
        !app.videos.watches.get(&v.id).is_some_and(|watch| {
            v.transfer.is_none()
                || v.transfer == watch.pending.as_ref().map(|pending| pending.serial)
        })
    });
    if stale && let Some(viewer) = crate::files::video_mut(app) {
        viewer.interrupt();
    }
}

pub(crate) fn requests(app: &mut App, now: Instant) -> Vec<Request> {
    if app.videos.watches.is_empty() || !active(app) || !app.videos.current(app) {
        return Vec::new();
    }
    let owner = app.videos.owner.as_ref().expect("verified video owner");
    let mut issued = Vec::new();
    let mut slots = MAX_READS.saturating_sub(
        app.videos
            .watches
            .values()
            .filter(|w| w.pending.is_some())
            .count(),
    );
    let mut posters = MAX_POSTERS;
    let sources = inventory(app);
    let viewer = match &mut app.modal {
        Modal::Files(state) => state.video.as_mut().map(|v| (v, &state.save_dir)),
        _ => None,
    };
    let mut viewer = viewer;
    for (id, watch) in &mut app.videos.watches {
        if sources.get(id) != Some(&watch.source) {
            continue;
        }
        let selected = viewer
            .as_mut()
            .filter(|(v, _)| v.id == *id && v.owner == *owner);
        let mut folder = None;
        let intent = if let Some((v, dir)) = selected
            && let Some((intent, revision)) = v.queued.take()
        {
            if watch.job.revision != revision || watch.job.movie.is_none() {
                v.notice = Some(("Video changed. Select the original again.".into(), true));
                continue;
            }
            if watch.pending.take().is_some() {
                slots += 1;
            }
            if intent == Intent::Save {
                folder = Some(dir.to_path_buf());
            }
            intent
        } else {
            if watch.job.poster.is_some() {
                if posters == 0 {
                    continue;
                }
                posters -= 1;
            }
            if watch.pending.is_some()
                || watch.failure.is_some()
                || watch.next.is_some_and(|at| at > now)
            {
                continue;
            }
            if watch.job.active() {
                Intent::Status
            } else if watch.job.poster.is_some()
                && watch.poster.is_none()
                && app.settings.graphics_mode() != "text"
            {
                Intent::Poster
            } else {
                continue;
            }
        };
        if slots == 0 {
            break;
        }
        slots -= 1;
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        if intent.asset() == Asset::Original
            && let Some((v, _)) = viewer.as_mut()
        {
            v.transfer = Some(serial);
        }
        let (sender, request) = Request::new(
            serial,
            &owner.epoch,
            &owner.session,
            watch.job.clone(),
            intent,
            folder,
        );
        watch.pending = Some(Pending {
            serial,
            intent,
            _cancel: sender,
        });
        watch.next = None;
        issued.push(request);
    }
    issued
}

pub(crate) fn settle(app: &mut App, reply: Reply, now: Instant) {
    if !active(app) || !app.videos.current(app) {
        return;
    }
    let Some(source) = inventory(app).remove(&reply.id) else {
        return;
    };
    let original = crate::files::video(app).is_some_and(|viewer| {
        viewer.owner.current(app) && viewer.id == reply.id && viewer.transfer == Some(reply.serial)
    });
    let Some(watch) = app.videos.watches.get_mut(&reply.id) else {
        return;
    };
    if watch.source != source {
        return;
    }
    let Some(pending) = watch.pending.take_if(|p| p.serial == reply.serial) else {
        return;
    };
    if pending.intent.asset() == Asset::Original {
        if original && let Some(viewer) = crate::files::video_mut(app) {
            viewer.complete(pending.intent, reply.result);
        }
        return;
    }
    match reply.result {
        Ok(Delivery::Status(job))
            if pending.intent == Intent::Status && job.follows(&watch.job) =>
        {
            watch.next = job.active().then_some(now + RECHECK);
            watch.job = *job;
        }
        Ok(Delivery::Poster(image)) if pending.intent == Intent::Poster => {
            watch.poster = Some(image)
        }
        Err(reason) => watch.failure = Some(reason),
        _ => watch.failure = Some("Video result changed"),
    }
}
