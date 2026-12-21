use super::*;
use crate::{
    application::{APP_VERSION, DesktopApplication},
    atelier::View as AtelierView,
    backend::NativeBackend,
    client::NativeClientFactory,
    resources::Bundle,
    ui::ConnectionPhase,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::Path, time::Instant};
use url::Host;

const SPEC_VERSION: u32 = 1;
const DEFAULT_TIMEOUT_SECS: u64 = 60;
const MAX_TIMEOUT_SECS: u64 = 300;
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum JourneyKind {
    CrossClient,
    Workspace,
    Intelligent,
    ProjectsTeam,
    ContextUsage,
    ConversationTools,
    AllGrouped,
}

impl JourneyKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::CrossClient => "cross-client",
            Self::Workspace => "workspace",
            Self::Intelligent => "intelligent",
            Self::ProjectsTeam => "projects-team",
            Self::ContextUsage => "context-usage",
            Self::ConversationTools => "conversation-tools",
            Self::AllGrouped => "all-grouped",
        }
    }

    fn default_steps(self, expect_intelligent: bool) -> Vec<StepId> {
        match self {
            Self::CrossClient => {
                let mut steps = vec![
                    StepId::Connect,
                    StepId::Sessions,
                    StepId::Focus,
                    StepId::ComposerSend,
                    StepId::Board,
                    StepId::Timeline,
                    StepId::Activity,
                ];
                if expect_intelligent {
                    steps.push(StepId::Intelligent3d);
                    steps.push(StepId::IntelligentControls);
                }
                steps
            }
            Self::Workspace => vec![
                StepId::Connect,
                StepId::Sessions,
                StepId::Focus,
                StepId::ComposerSend,
                StepId::Board,
                StepId::Timeline,
                StepId::Activity,
                StepId::Settings,
            ],
            Self::Intelligent => vec![
                StepId::Connect,
                StepId::Focus,
                StepId::Intelligent3d,
                StepId::IntelligentControls,
                StepId::Board,
                StepId::Timeline,
            ],
            Self::ProjectsTeam => vec![
                StepId::Connect,
                StepId::Projects,
                StepId::Team,
                StepId::Office,
            ],
            Self::ContextUsage => vec![StepId::Connect, StepId::Focus, StepId::Usage],
            Self::ConversationTools => vec![
                StepId::Connect,
                StepId::Focus,
                StepId::Changes,
                StepId::Review,
            ],
            Self::AllGrouped => vec![
                StepId::Connect,
                StepId::Sessions,
                StepId::Focus,
                StepId::ComposerSend,
                StepId::Board,
                StepId::Timeline,
                StepId::Activity,
                StepId::Settings,
                StepId::Projects,
                StepId::Team,
                StepId::Office,
                StepId::Usage,
                StepId::Intelligent3d,
                StepId::IntelligentControls,
                StepId::Changes,
                StepId::Review,
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
enum ThemeKind {
    #[default]
    Dark,
    Light,
}

impl ThemeKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum StepId {
    Connect,
    Sessions,
    Focus,
    ComposerSend,
    Steer,
    Interrupt,
    PreservedDraft,
    Reconnect,
    SiblingIsolation,
    Board,
    Timeline,
    Activity,
    Settings,
    Projects,
    Team,
    Office,
    Usage,
    #[serde(rename = "intelligent-3d")]
    Intelligent3d,
    IntelligentControls,
    StaleAnswerHold,
    SessionArchiveVanishedUndo,
    Changes,
    Review,
}

impl StepId {
    fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Sessions => "sessions",
            Self::Focus => "focus",
            Self::ComposerSend => "composer-send",
            Self::Steer => "steer",
            Self::Interrupt => "interrupt",
            Self::PreservedDraft => "preserved-draft",
            Self::Reconnect => "reconnect",
            Self::SiblingIsolation => "sibling-isolation",
            Self::Board => "board",
            Self::Timeline => "timeline",
            Self::Activity => "activity",
            Self::Settings => "settings",
            Self::Projects => "projects",
            Self::Team => "team",
            Self::Office => "office",
            Self::Usage => "usage",
            Self::Intelligent3d => "intelligent-3d",
            Self::IntelligentControls => "intelligent-controls",
            Self::StaleAnswerHold => "stale-answer-hold",
            Self::SessionArchiveVanishedUndo => "session-archive-vanished-undo",
            Self::Changes => "changes",
            Self::Review => "review",
        }
    }

    fn screen_ids(self) -> &'static [&'static str] {
        match self {
            Self::Connect => &[],
            Self::Sessions | Self::SessionArchiveVanishedUndo => &["#04"],
            Self::Focus | Self::ComposerSend | Self::Steer | Self::Interrupt | Self::Reconnect => {
                &["#01"]
            }
            Self::PreservedDraft | Self::SiblingIsolation => &["#01", "#04"],
            Self::Board => &["#02"],
            Self::Timeline => &["#03"],
            Self::Activity => &["#05"],
            Self::Settings => &["#06"],
            Self::Projects => &["#07"],
            Self::Team => &["#08", "#09", "#10", "#11", "#12", "#13"],
            Self::Office => &["#87"],
            Self::Usage => &["#14", "#15", "#16", "#17"],
            Self::Intelligent3d => &["#18"],
            Self::IntelligentControls => &["#19"],
            Self::StaleAnswerHold => &["#18", "#19"],
            Self::Changes => &["#21"],
            Self::Review => &["#22"],
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JourneySpec {
    version: u32,
    origin: String,
    project_dir: String,
    journey: JourneyKind,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    sibling_session_id: Option<String>,
    #[serde(default)]
    viewport: Option<String>,
    #[serde(default)]
    theme: Option<ThemeKind>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    steer_prompt: Option<String>,
    #[serde(default)]
    preserved_draft: Option<String>,
    #[serde(default)]
    wait_for_settle: Option<bool>,
    #[serde(default)]
    require_running_for_steer: bool,
    #[serde(default)]
    verify_interrupt: bool,
    #[serde(default)]
    verify_reconnect: bool,
    #[serde(default)]
    expect_transcript_contains: Vec<String>,
    #[serde(default)]
    expect_sibling_transcript_contains: Vec<String>,
    #[serde(default)]
    expect_sibling_running: Option<bool>,
    #[serde(default)]
    expect_intelligent: bool,
    #[serde(default)]
    steps: Option<Vec<StepId>>,
}

#[derive(Debug)]
struct ValidatedJourney {
    origin: preferences::SharedOrigin,
    project_dir: String,
    journey: JourneyKind,
    session_id: Option<String>,
    sibling_session_id: Option<String>,
    viewport: (u16, u16),
    theme: ThemeKind,
    timeout: Duration,
    prompt: Option<String>,
    steer_prompt: Option<String>,
    preserved_draft: Option<String>,
    wait_for_settle: bool,
    require_running_for_steer: bool,
    expect_transcript_contains: Vec<String>,
    expect_sibling_transcript_contains: Vec<String>,
    expect_sibling_running: Option<bool>,
    expect_intelligent: bool,
    steps: Vec<StepId>,
}

fn validate_loopback_origin(raw: &str) -> Result<preferences::SharedOrigin, String> {
    let origin = preferences::SharedOrigin::parse(raw)
        .map_err(|error| format!("invalid loopback origin: {error}"))?
        .ok_or_else(|| "origin must not be empty".to_owned())?;
    let url = origin.url();
    if url.scheme() != "http" {
        return Err("real-backend offscreen journey requires a loopback http:// origin".to_owned());
    }
    let loopback = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain("localhost")) => true,
        _ => false,
    };
    if !loopback {
        return Err("real-backend offscreen journey refuses non-loopback origin".to_owned());
    }
    Ok(origin)
}

fn parse_and_validate_spec(
    raw_json: &str,
    cli_viewport: Option<&str>,
) -> Result<ValidatedJourney, String> {
    let spec: JourneySpec = serde_json::from_str(raw_json)
        .map_err(|error| format!("invalid real-backend journey spec JSON: {error}"))?;
    if spec.version != SPEC_VERSION {
        return Err(format!(
            "unsupported real-backend journey spec version {}; expected {SPEC_VERSION}",
            spec.version
        ));
    }
    let origin = validate_loopback_origin(&spec.origin)?;
    let project_path = Path::new(&spec.project_dir);
    if !project_path.is_absolute() {
        return Err(format!(
            "projectDir must be an absolute path, got `{}`",
            spec.project_dir
        ));
    }
    if !fs::metadata(project_path).is_ok_and(|meta| meta.is_dir()) {
        return Err(format!(
            "projectDir does not exist or is not a directory: `{}`",
            spec.project_dir
        ));
    }
    let project_dir = fs::canonicalize(project_path)
        .map_err(|error| format!("canonicalize projectDir: {error}"))?
        .to_str()
        .ok_or("projectDir must be valid UTF-8")?
        .to_owned();
    let session_id = parse_optional_non_blank(spec.session_id, "sessionId")?;
    let sibling_session_id = parse_optional_non_blank(spec.sibling_session_id, "siblingSessionId")?;
    if session_id.is_some() && session_id == sibling_session_id {
        return Err("siblingSessionId must differ from sessionId".into());
    }
    let prompt = parse_optional_non_blank(spec.prompt, "prompt")?;
    let steer_prompt = parse_optional_non_blank(spec.steer_prompt, "steerPrompt")?;
    let preserved_draft = parse_optional_non_blank(spec.preserved_draft, "preservedDraft")?;
    let timeout_secs = spec.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
    if !(1..=MAX_TIMEOUT_SECS).contains(&timeout_secs) {
        return Err(format!(
            "timeoutSecs must be within 1..={MAX_TIMEOUT_SECS}, got {timeout_secs}"
        ));
    }
    let viewport = cli_viewport
        .or(spec.viewport.as_deref())
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let mut steps = match spec.steps {
        Some(list) => {
            if list.is_empty() {
                return Err("steps must not be empty when supplied".into());
            }
            list
        }
        None => {
            let mut list = spec.journey.default_steps(spec.expect_intelligent);
            if spec.journey == JourneyKind::CrossClient {
                if steer_prompt.is_some() {
                    list.push(StepId::Steer);
                }
                if spec.verify_interrupt {
                    list.push(StepId::Interrupt);
                }
                if preserved_draft.is_some() {
                    list.push(StepId::PreservedDraft);
                }
                if spec.verify_reconnect {
                    list.push(StepId::Reconnect);
                }
                if sibling_session_id.is_some() {
                    list.push(StepId::SiblingIsolation);
                }
            }
            list
        }
    };
    if steps.first() != Some(&StepId::Connect) {
        steps.insert(0, StepId::Connect);
    }
    Ok(ValidatedJourney {
        origin,
        project_dir,
        journey: spec.journey,
        session_id,
        sibling_session_id,
        viewport,
        theme: spec.theme.unwrap_or_default(),
        timeout: Duration::from_secs(timeout_secs),
        prompt,
        steer_prompt,
        preserved_draft,
        wait_for_settle: spec.wait_for_settle.unwrap_or(true),
        require_running_for_steer: spec.require_running_for_steer,
        expect_transcript_contains: spec.expect_transcript_contains,
        expect_sibling_transcript_contains: spec.expect_sibling_transcript_contains,
        expect_sibling_running: spec.expect_sibling_running,
        expect_intelligent: spec.expect_intelligent,
        steps,
    })
}

fn parse_optional_non_blank(raw: Option<String>, field: &str) -> Result<Option<String>, String> {
    match raw {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(format!("{field} must not be blank when supplied"));
            }
            Ok(Some(trimmed.to_owned()))
        }
        None => Ok(None),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ActivationGuard {
    window_active: bool,
    activation_requests: usize,
}

impl ActivationGuard {
    #[cfg(test)]
    const fn clean() -> Self {
        Self {
            window_active: false,
            activation_requests: 0,
        }
    }

    const fn passed(self) -> bool {
        !self.window_active && self.activation_requests == 0
    }

    const fn status(self) -> &'static str {
        if self.passed() { "passed" } else { "failed" }
    }
}

struct StepOutcome {
    id: StepId,
    status: &'static str,
    duration_ms: u64,
    session_id: Option<String>,
    screenshot: Option<String>,
    geometry_json: Option<String>,
    observed: Value,
    error: Option<String>,
}

impl StepOutcome {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id.as_str(),
            "screenIds": self.id.screen_ids(),
            "status": self.status,
            "durationMs": self.duration_ms,
            "sessionId": self.session_id,
            "screenshot": self.screenshot,
            "geometryJson": self.geometry_json,
            "observed": self.observed,
            "error": self.error,
        })
    }
}

struct BackendInfo {
    revision: u64,
    version: String,
    pid: u32,
    generation: u64,
}

fn build_result_json(
    spec: &ValidatedJourney,
    backend: Option<&BackendInfo>,
    active_session: Option<&str>,
    steps: &[StepOutcome],
    activation: ActivationGuard,
    error: Option<&str>,
) -> Value {
    let status = if error.is_none()
        && activation.passed()
        && steps.iter().all(|step| step.status != "failed")
    {
        "passed"
    } else {
        "failed"
    };
    json!({
        "schemaVersion": SPEC_VERSION,
        "runner": "visual-scene-offscreen-real-backend",
        "installedWindowAcceptance": false,
        "offscreenActivationGuard": activation.status(),
        "activationRequests": activation.activation_requests,
        "windowActive": activation.window_active,
        "journey": spec.journey.as_str(),
        "origin": spec.origin.url().as_str(),
        "projectDir": spec.project_dir,
        "sessionId": active_session,
        "connectedRevision": backend.map(|info| info.revision),
        "backendHealth": backend.map(|info| json!({
            "version": info.version,
            "pid": info.pid,
            "generation": info.generation,
            "sourceEpoch": Value::Null,
        })),
        "viewport": [spec.viewport.0, spec.viewport.1],
        "theme": spec.theme.as_str(),
        "status": status,
        "error": error,
        "steps": steps.iter().map(StepOutcome::to_json).collect::<Vec<_>>(),
    })
}

fn sample_activation_guard(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> ActivationGuard {
    let window_active = window
        .update(cx, |_, window, _| window.is_window_active())
        .unwrap_or(false);
    ActivationGuard {
        window_active,
        activation_requests: activation_requests(),
    }
}

fn verify_non_activating(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    stage: &str,
) -> Result<ActivationGuard, String> {
    let window_active = window
        .update(cx, |_, window, _| window.is_window_active())
        .map_err(|error| error.to_string())?;
    let guard = ActivationGuard {
        window_active,
        activation_requests: activation_requests(),
    };
    if !guard.passed() {
        return Err(format!(
            "Desktop took focus at {stage}: window_active={}, activation_requests={}",
            guard.window_active, guard.activation_requests
        ));
    }
    Ok(guard)
}

fn capture_step(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    output: &Path,
    step: StepId,
    theme: ThemeKind,
) -> Result<(String, String, Value), String> {
    draw_scene(window.into(), cx)?;
    let guard = verify_non_activating(window, cx, step.as_str())?;
    let capture = window
        .update(cx, |root, window, _| {
            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
            let viewport = window.viewport_size();
            let scale = window.scale_factor();
            let page = format!("{:?}", desktop.state.page);
            let atelier_view = desktop.atelier_view.label().to_owned();
            let session_id = desktop.state.chat.selected_session.clone();
            let connection_phase = match &desktop.state.connection.phase {
                ConnectionPhase::Ready { .. } => "ready",
                ConnectionPhase::Connecting => "connecting",
                ConnectionPhase::Reconnecting => "reconnecting",
                ConnectionPhase::Disconnecting => "disconnecting",
                ConnectionPhase::Failed(_) => "failed",
                ConnectionPhase::Idle => "idle",
            };
            let image = window
                .render_to_image()
                .map_err(|error| error.to_string())?;
            Ok::<_, String>((
                viewport,
                scale,
                page,
                atelier_view,
                session_id,
                connection_phase,
                image,
            ))
        })
        .map_err(|error| error.to_string())??;
    let (viewport, scale, page, atelier_view, session_id, connection_phase, image) = capture;
    let geometry = GEOMETRY.with(|geometry| geometry.borrow().clone());
    let probe_count = geometry.as_ref().map_or(0, BTreeMap::len);
    let png_name = format!("{}.png", step.as_str());
    let json_name = format!("{}.json", step.as_str());
    image
        .save(output.join(&png_name))
        .map_err(|error| format!("save {png_name}: {error}"))?;
    let manifest = json!({
        "step": step.as_str(),
        "screenIds": step.screen_ids(),
        "runner": "visual-scene-offscreen-real-backend",
        "installedWindowAcceptance": false,
        "offscreenActivationGuard": guard.status(),
        "activationRequests": guard.activation_requests,
        "windowActive": guard.window_active,
        "appearance": theme.as_str(),
        "page": page,
        "atelierView": atelier_view,
        "sessionId": session_id,
        "connectionPhase": connection_phase,
        "viewport": [f32::from(viewport.width), f32::from(viewport.height)],
        "backingScale": scale,
        "rasterSize": [image.width(), image.height()],
        "capture": "metal-content",
        "geometry": geometry,
    });
    fs::write(
        output.join(&json_name),
        serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("save {json_name}: {error}"))?;
    Ok((
        png_name,
        json_name,
        json!({
            "page": page,
            "atelierView": atelier_view,
            "connectionPhase": connection_phase,
            "offscreenActivationGuard": guard.status(),
            "activationRequests": guard.activation_requests,
            "windowActive": guard.window_active,
            "probeCount": probe_count,
            "rasterSize": [image.width(), image.height()],
        }),
    ))
}

fn find_probe_by_prefix(prefixes: &[&str]) -> Option<(String, [f32; 4])> {
    GEOMETRY.with(|geometry| {
        let map = geometry.borrow();
        let map = map.as_ref()?;
        for prefix in prefixes {
            if let Some((key, rect)) = map
                .iter()
                .find(|(key, rect)| key.starts_with(prefix) && rect[2] > 0. && rect[3] > 0.)
            {
                return Some((key.clone(), *rect));
            }
        }
        None
    })
}

fn find_probe_exact(target: &str) -> Option<[f32; 4]> {
    GEOMETRY.with(|geometry| {
        let map = geometry.borrow();
        let map = map.as_ref()?;
        map.get(target)
            .copied()
            .filter(|rect| rect[2] > 0. && rect[3] > 0.)
    })
}

struct OwnedDisposableDir {
    canonical_root: PathBuf,
    path: PathBuf,
    removed: bool,
}

impl OwnedDisposableDir {
    fn create_exclusive(root: &Path, child_name: &str) -> Result<Self, String> {
        let mut components = Path::new(child_name).components();
        match (components.next(), components.next()) {
            (Some(std::path::Component::Normal(name)), None) if !name.is_empty() => {}
            _ => {
                return Err(format!(
                    "disposable child name `{child_name}` must be a single normal path component"
                ));
            }
        }
        let canonical_root = fs::canonicalize(root)
            .map_err(|error| format!("canonicalize test root `{}`: {error}", root.display()))?;
        let root_meta = fs::symlink_metadata(&canonical_root).map_err(|error| {
            format!(
                "inspect canonical test root `{}`: {error}",
                canonical_root.display()
            )
        })?;
        if !root_meta.file_type().is_dir() || root_meta.file_type().is_symlink() {
            return Err("canonical test root must be a real directory".into());
        }
        let path = canonical_root.join(child_name);
        if fs::symlink_metadata(&path).is_ok() {
            return Err(format!(
                "refusing preexisting entry at disposable target `{child_name}`"
            ));
        }
        fs::create_dir(&path)
            .map_err(|error| format!("create exclusive disposable dir `{child_name}`: {error}"))?;
        let meta = fs::symlink_metadata(&path).map_err(|error| {
            let _ = fs::remove_dir(&path);
            format!("inspect created disposable dir `{child_name}`: {error}")
        })?;
        if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
            return Err(format!(
                "created disposable target `{child_name}` is not a non-symlink directory"
            ));
        }
        Ok(Self {
            canonical_root,
            path,
            removed: false,
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn remove_empty(&mut self) -> Result<(), String> {
        if self.removed {
            return Ok(());
        }
        if self.path.parent() != Some(self.canonical_root.as_path()) {
            return Err("disposable dir escaped canonical test root".into());
        }
        let meta = fs::symlink_metadata(&self.path)
            .map_err(|error| format!("inspect disposable dir before removal: {error}"))?;
        if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
            return Err("refusing to remove non-directory or symlink target".into());
        }
        fs::remove_dir(&self.path)
            .map_err(|error| format!("remove empty owned disposable dir: {error}"))?;
        self.removed = true;
        Ok(())
    }
}

impl Drop for OwnedDisposableDir {
    fn drop(&mut self) {
        if !self.removed && self.path.parent() == Some(self.canonical_root.as_path()) {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

fn validate_isolated_revert_target(spec: &ValidatedJourney) -> Result<(), String> {
    if spec.session_id.is_some() {
        return Err(
            "stale-answer-hold requires an isolated newly created session (sessionId must be unset)"
                .into(),
        );
    }
    if Path::new(&spec.project_dir).join(".git").exists() {
        return Err(
            "stale-answer-hold refuses Git repositories so revert performs no Git or file operations"
                .into(),
        );
    }
    Ok(())
}

async fn settle_frames(window: gpui::WindowHandle<Root>, cx: &mut gpui::AsyncApp, frames: usize) {
    for _ in 0..frames {
        let _ = window.update(cx, |root, window, cx| {
            if let Some(desktop) = root.0.as_mut() {
                desktop.refresh(window, cx);
                desktop.update_inputs();
            }
            window.refresh();
        });
        let _ = draw_scene(window.into(), cx);
        cx.background_executor().timer(POLL_INTERVAL).await;
    }
}

async fn wait_for_connection(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    deadline: Instant,
) -> Result<BackendInfo, String> {
    wait_for_connection_after(window, cx, deadline, 0).await
}

async fn wait_for_connection_after(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    deadline: Instant,
    min_generation_exclusive: u64,
) -> Result<BackendInfo, String> {
    loop {
        let check = window
            .update(cx, |root, window, cx| {
                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                desktop.refresh(window, cx);
                match &desktop.state.connection.phase {
                    ConnectionPhase::Ready {
                        revision,
                        version,
                        pid,
                    } if desktop.state.connection.generation > min_generation_exclusive => {
                        Ok(Some(BackendInfo {
                            revision: *revision,
                            version: version.clone(),
                            pid: *pid,
                            generation: desktop.state.connection.generation,
                        }))
                    }
                    ConnectionPhase::Failed(message) => {
                        Err(format!("real backend connection failed: {message}"))
                    }
                    _ => Ok(None),
                }
            })
            .map_err(|error| error.to_string())?;
        match check {
            Ok(Some(info)) => return Ok(info),
            Ok(None) => {}
            Err(error) => return Err(error),
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for real loopback backend connection".into());
        }
        cx.background_executor().timer(POLL_INTERVAL).await;
    }
}

async fn wait_until<F>(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    deadline: Instant,
    label: &str,
    mut check: F,
) -> Result<(), String>
where
    F: FnMut(&mut Desktop, &mut Window, &mut Context<Root>) -> Result<bool, String>,
{
    loop {
        let done = window
            .update(cx, |root, window, cx| {
                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                desktop.refresh(window, cx);
                desktop.update_inputs();
                check(desktop, window, cx)
            })
            .map_err(|error| error.to_string())??;
        if done {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {label}"));
        }
        let _ = draw_scene(window.into(), cx);
        cx.background_executor().timer(POLL_INTERVAL).await;
    }
}

fn transcript_contains_all(state: &State, needles: &[String]) -> bool {
    if needles.is_empty() {
        return true;
    }
    let Read::Ready(messages) = &state.chat.transcript else {
        return false;
    };
    needles.iter().all(|needle| {
        messages
            .value
            .iter()
            .any(|message| message.text.contains(needle.as_str()))
    })
}

fn transcript_contains_any(state: &State, needles: &[String]) -> bool {
    if needles.is_empty() {
        return false;
    }
    let Read::Ready(messages) = &state.chat.transcript else {
        return false;
    };
    needles.iter().any(|needle| {
        messages
            .value
            .iter()
            .any(|message| message.text.contains(needle.as_str()))
    })
}

fn steer_admitted_in_transcript(state: &State, needle: &str) -> bool {
    let Read::Ready(messages) = &state.chat.transcript else {
        return false;
    };
    messages
        .value
        .iter()
        .any(|message| message.text.contains(needle))
}

fn steer_admitted_in_pending_inputs(state: &State, needle: &str) -> bool {
    let Read::Ready(pending) = &state.chat.pending_inputs else {
        return false;
    };
    pending.value.iter().any(|item| item.text.contains(needle))
}

fn session_is_running(state: &State, session_id: Option<&str>) -> bool {
    state
        .chat
        .session
        .as_ref()
        .is_some_and(|row| session_id.is_none_or(|id| row.id == id) && row.running)
}

enum CapturePlan {
    None,
    After,
    Captured(String, String, Value),
}

struct RunContext<'a> {
    spec: &'a ValidatedJourney,
    output: &'a Path,
    deadline: Instant,
}

async fn run_step(
    step: StepId,
    ctx: &RunContext<'_>,
    backend: &mut BackendInfo,
    active_session: &mut Option<String>,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> StepOutcome {
    let spec = ctx.spec;
    let output = ctx.output;
    let deadline = ctx.deadline;
    let started = Instant::now();
    let result: Result<(&'static str, Value, CapturePlan), String> = async {
        match step {
            StepId::Connect => {
                if let Some(target_session) = &spec.session_id {
                    let target = target_session.clone();
                    window
                        .update(cx, |root, _, _| {
                            let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                            desktop
                                .application
                                .submit(Intent::SelectSession {
                                    revision: backend.revision,
                                    session_id: target.clone(),
                                })
                                .map_err(str::to_owned)
                        })
                        .map_err(|error| error.to_string())??;
                    wait_until(
                        window,
                        cx,
                        deadline,
                        "selected Session transcript",
                        |desktop, _, _| {
                            Ok(desktop.state.chat.selected_session.as_deref()
                                == Some(target_session.as_str())
                                && matches!(desktop.state.chat.transcript, Read::Ready(_)))
                        },
                    )
                    .await?;
                    *active_session = Some(target_session.clone());
                } else {
                    settle_frames(window, cx, 3).await;
                    let selected = window
                        .update(cx, |root, _, _| {
                            let desktop = root.0.as_ref()?;
                            desktop.state.chat.selected_session.clone().or_else(|| {
                                let Read::Ready(page) = &desktop.state.sessions else {
                                    return None;
                                };
                                page.value
                                    .items
                                    .iter()
                                    .find(|row| {
                                        row.directory.as_deref()
                                            == Some(spec.project_dir.as_str())
                                    })
                                    .or_else(|| page.value.items.first())
                                    .map(|row| row.id.clone())
                            })
                        })
                        .map_err(|error| error.to_string())?;
                    if let Some(id) = selected {
                        window
                            .update(cx, |root, _, _| {
                                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                                desktop
                                    .application
                                    .submit(Intent::SelectSession {
                                        revision: backend.revision,
                                        session_id: id.clone(),
                                    })
                                    .map_err(str::to_owned)
                            })
                            .map_err(|error| error.to_string())??;
                        wait_until(
                            window,
                            cx,
                            deadline,
                            "initial Session selection",
                            |desktop, _, _| {
                                Ok(desktop.state.chat.selected_session.as_deref()
                                    == Some(id.as_str()))
                            },
                        )
                        .await?;
                        *active_session = Some(id);
                    }
                }
                Ok((
                    "passed",
                    json!({
                        "revision": backend.revision,
                        "version": backend.version,
                        "pid": backend.pid,
                        "attachedSessionId": active_session.clone(),
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::Sessions => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Sessions)), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(window, cx, deadline, "Sessions page ready", |desktop, _, _| {
                    Ok(desktop.state.page == Page::Sessions
                        && matches!(desktop.state.sessions, Read::Ready(_)))
                })
                .await?;
                let count = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref()?;
                        let Read::Ready(page) = &desktop.state.sessions else {
                            return None;
                        };
                        Some(page.value.items.len())
                    })
                    .map_err(|error| error.to_string())?
                    .unwrap_or(0);
                Ok(("passed", json!({ "sessionCount": count }), CapturePlan::After))
            }
            StepId::Focus => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(window, cx, deadline, "Focus view ready", |desktop, _, _| {
                    if desktop.state.page != Page::Chat
                        || desktop.atelier_view != AtelierView::Focus
                    {
                        return Ok(false);
                    }
                    if !spec.expect_transcript_contains.is_empty() {
                        return Ok(transcript_contains_all(
                            &desktop.state,
                            &spec.expect_transcript_contains,
                        ));
                    }
                    Ok(true)
                })
                .await?;
                let message_count = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref()?;
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return None;
                        };
                        Some(messages.value.len())
                    })
                    .map_err(|error| error.to_string())?
                    .unwrap_or(0);
                Ok((
                    "passed",
                    json!({
                        "messageCount": message_count,
                        "expectedMatches": spec.expect_transcript_contains.len(),
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::ComposerSend => {
                let Some(prompt) = &spec.prompt else {
                    return Ok((
                        "skipped",
                        json!({ "reason": "no prompt configured in spec" }),
                        CapturePlan::None,
                    ));
                };
                let before_count = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        let count = match &desktop.state.chat.transcript {
                            Read::Ready(messages) => messages.value.len(),
                            _ => 0,
                        };
                        desktop.composer.set_text(prompt);
                        desktop.read_composer();
                        desktop.update_inputs();
                        desktop.handle(Action::Compose, window, cx);
                        Ok::<_, String>(count)
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "composer admission and real backend settlement",
                    |desktop, _, _| {
                        if !desktop.state.chat.outbox.is_empty() {
                            return Ok(false);
                        }
                        let Some(id) = desktop.state.chat.selected_session.as_ref() else {
                            return Ok(false);
                        };
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return Ok(false);
                        };
                        let admitted = messages.value.len() > before_count
                            && messages
                                .value
                                .iter()
                                .any(|message| message.text.contains(prompt.as_str()));
                        let settled = desktop
                            .state
                            .chat
                            .session
                            .as_ref()
                            .is_none_or(|row| !row.running);
                        Ok(admitted && !id.is_empty() && (!spec.wait_for_settle || settled))
                    },
                )
                .await?;
                verify_non_activating(window, cx, "composer-send")?;
                let (sid, after_count) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref()?;
                        let count = match &desktop.state.chat.transcript {
                            Read::Ready(messages) => messages.value.len(),
                            _ => 0,
                        };
                        Some((desktop.state.chat.selected_session.clone(), count))
                    })
                    .map_err(|error| error.to_string())?
                    .unwrap_or((None, before_count));
                if sid.is_some() {
                    *active_session = sid;
                }
                Ok((
                    "passed",
                    json!({
                        "messagesBefore": before_count,
                        "messagesAfter": after_count,
                        "waitedForSettle": spec.wait_for_settle,
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::Steer => {
                let Some(steer_prompt) = &spec.steer_prompt else {
                    return Err("step `steer` requires `steerPrompt` in spec".into());
                };
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                if spec.require_running_for_steer {
                    let target = active_session.clone();
                    wait_until(
                        window,
                        cx,
                        deadline,
                        "running session before steer",
                        |desktop, _, _| Ok(session_is_running(&desktop.state, target.as_deref())),
                    )
                    .await?;
                }
                let (was_running, before_count, before_pending) = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        let running =
                            session_is_running(&desktop.state, active_session.as_deref());
                        let count = match &desktop.state.chat.transcript {
                            Read::Ready(messages) => messages.value.len(),
                            _ => 0,
                        };
                        let pending = match &desktop.state.chat.pending_inputs {
                            Read::Ready(items) => items.value.len(),
                            _ => 0,
                        };
                        desktop.composer.set_text(steer_prompt);
                        desktop.read_composer();
                        desktop.update_inputs();
                        if desktop.draft.action(&desktop.state) != crate::view::ComposerAction::Send
                        {
                            return Err(
                                "composer action did not enter Send mode for steer input".into()
                            );
                        }
                        desktop.handle(Action::Compose, window, cx);
                        Ok::<_, String>((running, count, pending))
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "steer admission on real backend",
                    |desktop, _, _| {
                        if !desktop.state.chat.outbox.is_empty() || !desktop.draft.text().is_empty()
                        {
                            return Ok(false);
                        }
                        Ok(steer_admitted_in_transcript(&desktop.state, steer_prompt)
                            || steer_admitted_in_pending_inputs(&desktop.state, steer_prompt))
                    },
                )
                .await?;
                verify_non_activating(window, cx, "steer")?;
                let (
                    admitted_in_transcript,
                    admitted_in_pending,
                    after_count,
                    after_pending,
                    composer_empty,
                ) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let count = match &desktop.state.chat.transcript {
                            Read::Ready(messages) => messages.value.len(),
                            _ => 0,
                        };
                        let pending = match &desktop.state.chat.pending_inputs {
                            Read::Ready(items) => items.value.len(),
                            _ => 0,
                        };
                        Ok::<_, String>((
                            steer_admitted_in_transcript(&desktop.state, steer_prompt),
                            steer_admitted_in_pending_inputs(&desktop.state, steer_prompt),
                            count,
                            pending,
                            desktop.draft.text().is_empty() && desktop.composer.text().is_empty(),
                        ))
                    })
                    .map_err(|error| error.to_string())??;
                if !composer_empty {
                    return Err("composer did not clear after steer submission".into());
                }
                Ok((
                    "passed",
                    json!({
                        "wasRunning": was_running,
                        "admittedInTranscript": admitted_in_transcript,
                        "admittedInPendingInputs": admitted_in_pending,
                        "messagesBefore": before_count,
                        "messagesAfter": after_count,
                        "pendingBefore": before_pending,
                        "pendingAfter": after_pending,
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::Interrupt => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                let target = active_session.clone();
                wait_until(
                    window,
                    cx,
                    deadline,
                    "running session before interrupt",
                    |desktop, _, _| Ok(session_is_running(&desktop.state, target.as_deref())),
                )
                .await?;
                let (control, draft_before) = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        let draft_before = desktop.draft.text().to_owned();
                        let control = if draft_before.trim().is_empty()
                            && desktop.draft.action(&desktop.state)
                                == crate::view::ComposerAction::Stop
                        {
                            desktop.handle(Action::Compose, window, cx);
                            "composer-stop"
                        } else {
                            desktop.handle(Action::InterruptSession, window, cx);
                            "interrupt-session"
                        };
                        Ok::<_, String>((control, draft_before))
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "running session to stop after interrupt",
                    |desktop, _, _| Ok(!session_is_running(&desktop.state, target.as_deref())),
                )
                .await?;
                settle_frames(window, cx, 2).await;
                let draft_preserved = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        Ok::<_, String>(desktop.draft.text() == draft_before)
                    })
                    .map_err(|error| error.to_string())??;
                if !draft_preserved {
                    return Err("interrupt modified existing composer draft".into());
                }
                verify_non_activating(window, cx, "interrupt")?;
                Ok((
                    "passed",
                    json!({
                        "control": control,
                        "runningBefore": true,
                        "runningAfter": false,
                        "draftPreserved": true,
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::PreservedDraft => {
                let Some(draft_text) = &spec.preserved_draft else {
                    return Err("step `preserved-draft` requires `preservedDraft` in spec".into());
                };
                let (origin_session, outbox_before) = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        desktop.composer.set_text(draft_text);
                        desktop.read_composer();
                        desktop.update_inputs();
                        if desktop.draft.text() != draft_text
                            || desktop.composer.text() != *draft_text
                        {
                            return Err("composer did not accept draft text".into());
                        }
                        Ok::<_, String>((
                            desktop.state.chat.selected_session.clone(),
                            desktop.state.chat.outbox.len(),
                        ))
                    })
                    .map_err(|error| error.to_string())??;
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Sessions)), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "Sessions page during preserved-draft check",
                    |desktop, _, _| Ok(desktop.state.page == Page::Sessions),
                )
                .await?;
                let mut sibling_draft_isolated = false;
                if let Some(sibling_id) = &spec.sibling_session_id {
                    let revision = backend.revision;
                    let target = sibling_id.clone();
                    window
                        .update(cx, |root, window, cx| {
                            let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                            desktop.handle(
                                Action::Intent(Intent::SelectSession {
                                    revision,
                                    session_id: target.clone(),
                                }),
                                window,
                                cx,
                            );
                            Ok::<_, String>(())
                        })
                        .map_err(|error| error.to_string())??;
                    wait_until(
                        window,
                        cx,
                        deadline,
                        "sibling Session during preserved-draft check",
                        |desktop, _, _| {
                            Ok(desktop.state.chat.selected_session.as_deref()
                                == Some(sibling_id.as_str())
                                && matches!(desktop.state.chat.transcript, Read::Ready(_)))
                        },
                    )
                    .await?;
                    settle_frames(window, cx, 2).await;
                    let leaked = window
                        .update(cx, |root, _, _| {
                            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                            Ok::<_, String>(
                                desktop.draft.text() == draft_text
                                    || desktop.composer.text() == *draft_text,
                            )
                        })
                        .map_err(|error| error.to_string())??;
                    if leaked {
                        return Err("unsent draft leaked into sibling session composer".into());
                    }
                    sibling_draft_isolated = true;
                    if let Some(origin_id) = &origin_session {
                        let origin_target = origin_id.clone();
                        window
                            .update(cx, |root, window, cx| {
                                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                                desktop.handle(
                                    Action::Intent(Intent::SelectSession {
                                        revision,
                                        session_id: origin_target.clone(),
                                    }),
                                    window,
                                    cx,
                                );
                                Ok::<_, String>(())
                            })
                            .map_err(|error| error.to_string())??;
                    }
                }
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "origin Focus view after preserved-draft navigation",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Chat
                            && desktop.atelier_view == AtelierView::Focus
                            && desktop.state.chat.selected_session == origin_session)
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;
                let (draft_restored, outbox_unchanged, unsent) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let restored = desktop.draft.text() == draft_text
                            && desktop.composer.text() == *draft_text;
                        let outbox_same = desktop.state.chat.outbox.len() == outbox_before;
                        let not_in_transcript = !transcript_contains_any(
                            &desktop.state,
                            std::slice::from_ref(draft_text),
                        );
                        Ok::<_, String>((restored, outbox_same, not_in_transcript))
                    })
                    .map_err(|error| error.to_string())??;
                if !draft_restored {
                    return Err("unsent draft was not preserved across navigation".into());
                }
                if !outbox_unchanged || !unsent {
                    return Err("preserved draft was unexpectedly sent".into());
                }
                verify_non_activating(window, cx, "preserved-draft")?;
                Ok((
                    "passed",
                    json!({
                        "draftLength": draft_text.len(),
                        "siblingDraftIsolated": sibling_draft_isolated,
                        "outboxUnchanged": true,
                        "unsent": true,
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::Reconnect => {
                let before_revision = backend.revision;
                let before_generation = backend.generation;
                let before_session = active_session.clone();
                let before_draft = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        let draft = desktop.draft.text().to_owned();
                        desktop.handle(Action::Intent(Intent::Disconnect), window, cx);
                        Ok::<_, String>(draft)
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "real backend disconnect",
                    |desktop, _, _| Ok(desktop.state.connection.revision().is_none()),
                )
                .await?;
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::RetryConnection), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                let reconnected =
                    wait_for_connection_after(window, cx, deadline, before_generation).await?;
                *backend = reconnected;
                if let Some(sid) = &before_session {
                    let target = sid.clone();
                    let revision = backend.revision;
                    window
                        .update(cx, |root, window, cx| {
                            let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                            desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                            desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                            if desktop.state.chat.selected_session.as_deref() != Some(target.as_str())
                            {
                                desktop.handle(
                                    Action::Intent(Intent::SelectSession {
                                        revision,
                                        session_id: target.clone(),
                                    }),
                                    window,
                                    cx,
                                );
                            }
                            Ok::<_, String>(())
                        })
                        .map_err(|error| error.to_string())??;
                    wait_until(
                        window,
                        cx,
                        deadline,
                        "reconnected Session transcript",
                        |desktop, _, _| {
                            Ok(desktop.state.chat.selected_session.as_deref()
                                == Some(sid.as_str())
                                && matches!(desktop.state.chat.transcript, Read::Ready(_))
                                && transcript_contains_all(
                                    &desktop.state,
                                    &spec.expect_transcript_contains,
                                ))
                        },
                    )
                    .await?;
                }
                settle_frames(window, cx, 2).await;
                let draft_preserved = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        Ok::<_, String>(
                            before_draft.is_empty()
                                || (desktop.draft.text() == before_draft
                                    && desktop.composer.text() == before_draft),
                        )
                    })
                    .map_err(|error| error.to_string())??;
                if !draft_preserved {
                    return Err("composer draft was lost across reconnect".into());
                }
                verify_non_activating(window, cx, "reconnect")?;
                Ok((
                    "passed",
                    json!({
                        "revisionBefore": before_revision,
                        "revisionAfter": backend.revision,
                        "generationBefore": before_generation,
                        "generationAfter": backend.generation,
                        "draftPreserved": draft_preserved,
                        "hadDraft": !before_draft.is_empty(),
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::SiblingIsolation => {
                let Some(sibling_id) = &spec.sibling_session_id else {
                    return Err(
                        "step `sibling-isolation` requires `siblingSessionId` in spec".into(),
                    );
                };
                let origin_session = active_session.clone();
                if origin_session.as_deref() == Some(sibling_id.as_str()) {
                    return Err(
                        "siblingSessionId must be distinct from the active primary session".into(),
                    );
                }
                let origin_draft = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        let draft = desktop.draft.text().to_owned();
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        desktop.handle(
                            Action::Intent(Intent::SelectSession {
                                revision: backend.revision,
                                session_id: sibling_id.clone(),
                            }),
                            window,
                            cx,
                        );
                        Ok::<_, String>(draft)
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "sibling Session transcript ready",
                    |desktop, _, _| {
                        Ok(desktop.state.chat.selected_session.as_deref()
                            == Some(sibling_id.as_str())
                            && matches!(desktop.state.chat.transcript, Read::Ready(_)))
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;

                let primary_only_markers: Vec<String> = [&spec.prompt, &spec.steer_prompt, &spec.preserved_draft]
                    .into_iter()
                    .flatten()
                    .filter(|marker| !spec.expect_sibling_transcript_contains.contains(*marker))
                    .cloned()
                    .collect();

                let (sibling_running, expected_ok, primary_leaked, draft_leaked, sibling_messages) =
                    window
                        .update(cx, |root, _, _| {
                            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                            let running =
                                session_is_running(&desktop.state, Some(sibling_id.as_str()));
                            let expected = transcript_contains_all(
                                &desktop.state,
                                &spec.expect_sibling_transcript_contains,
                            );
                            let leaked =
                                transcript_contains_any(&desktop.state, &primary_only_markers);
                            let draft_leak = !origin_draft.is_empty()
                                && (desktop.draft.text() == origin_draft
                                    || desktop.composer.text() == origin_draft);
                            let count = match &desktop.state.chat.transcript {
                                Read::Ready(messages) => messages.value.len(),
                                _ => 0,
                            };
                            Ok::<_, String>((running, expected, leaked, draft_leak, count))
                        })
                        .map_err(|error| error.to_string())??;
                if !expected_ok {
                    return Err("sibling session transcript missing expected markers".into());
                }
                if primary_leaked {
                    return Err("primary session prompt or steer leaked into sibling session".into());
                }
                if draft_leaked {
                    return Err("primary session draft leaked into sibling session".into());
                }
                if let Some(expected_running) = spec.expect_sibling_running
                    && sibling_running != expected_running
                {
                    return Err(format!(
                        "sibling session running state mismatch: expected {expected_running}, got {sibling_running}"
                    ));
                }
                let (png, geo, capture_info) =
                    capture_step(window, cx, output, StepId::SiblingIsolation, spec.theme)?;

                let mut restored_origin = false;
                if let Some(origin_id) = &origin_session {
                    let revision = backend.revision;
                    let target = origin_id.clone();
                    window
                        .update(cx, |root, window, cx| {
                            let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                            desktop.handle(
                                Action::Intent(Intent::SelectSession {
                                    revision,
                                    session_id: target.clone(),
                                }),
                                window,
                                cx,
                            );
                            Ok::<_, String>(())
                        })
                        .map_err(|error| error.to_string())??;
                    wait_until(
                        window,
                        cx,
                        deadline,
                        "origin Session restoration after sibling isolation",
                        |desktop, _, _| {
                            Ok(desktop.state.chat.selected_session.as_deref()
                                == Some(origin_id.as_str())
                                && matches!(desktop.state.chat.transcript, Read::Ready(_)))
                        },
                    )
                    .await?;
                    settle_frames(window, cx, 2).await;
                    let origin_draft_intact = window
                        .update(cx, |root, _, _| {
                            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                            Ok::<_, String>(
                                origin_draft.is_empty()
                                    || (desktop.draft.text() == origin_draft
                                        && desktop.composer.text() == origin_draft),
                            )
                        })
                        .map_err(|error| error.to_string())??;
                    if !origin_draft_intact {
                        return Err(
                            "origin session draft was not restored after sibling isolation".into(),
                        );
                    }
                    restored_origin = true;
                }
                verify_non_activating(window, cx, "sibling-isolation-restore")?;
                Ok((
                    "passed",
                    json!({
                        "siblingSessionId": sibling_id,
                        "siblingMessageCount": sibling_messages,
                        "siblingRunning": sibling_running,
                        "primaryLeaked": false,
                        "draftLeaked": false,
                        "restoredOriginSession": restored_origin,
                    }),
                    CapturePlan::Captured(png, geo, capture_info),
                ))
            }
            StepId::Board => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Canvas), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(window, cx, deadline, "Board view ready", |desktop, _, _| {
                    Ok(desktop.state.page == Page::Chat
                        && desktop.atelier_view == AtelierView::Canvas)
                })
                .await?;
                settle_frames(window, cx, 2).await;
                Ok(("passed", json!({ "atelierView": "Board" }), CapturePlan::After))
            }
            StepId::Timeline => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Timeline), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(window, cx, deadline, "Timeline view ready", |desktop, _, _| {
                    Ok(desktop.state.page == Page::Chat
                        && desktop.atelier_view == AtelierView::Timeline)
                })
                .await?;
                settle_frames(window, cx, 2).await;
                Ok(("passed", json!({ "atelierView": "Timeline" }), CapturePlan::After))
            }
            StepId::Activity => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(
                            Action::Companion(companion::Action::Show(model::Tab::Activity)),
                            window,
                            cx,
                        );
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "Activity companion tab open",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Chat
                            && desktop.companion.state.open
                            && desktop.companion.state.tab == model::Tab::Activity)
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;
                Ok(("passed", json!({ "companionTab": "Activity" }), CapturePlan::After))
            }
            StepId::Settings => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Settings)), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(window, cx, deadline, "Settings page ready", |desktop, _, _| {
                    Ok(desktop.state.page == Page::Settings
                        && !matches!(desktop.state.backend_settings, Read::Loading))
                })
                .await?;
                settle_frames(window, cx, 2).await;
                Ok(("passed", json!({ "page": "Settings" }), CapturePlan::After))
            }
            StepId::Projects => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Projects)), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(window, cx, deadline, "Projects page ready", |desktop, _, _| {
                    Ok(desktop.state.page == Page::Projects
                        && !matches!(desktop.state.projects, Read::Loading))
                })
                .await?;
                settle_frames(window, cx, 2).await;
                Ok(("passed", json!({ "page": "Projects" }), CapturePlan::After))
            }
            StepId::Team => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.office_store.set_visible(false);
                        desktop.handle(Action::Intent(Intent::Show(Page::Team)), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(window, cx, deadline, "Team page ready", |desktop, _, _| {
                    Ok(desktop.state.page == Page::Team
                        && !desktop.office_store.is_rendering()
                        && !matches!(desktop.state.team, Read::Loading))
                })
                .await?;
                settle_frames(window, cx, 2).await;
                Ok(("passed", json!({ "page": "Team" }), CapturePlan::After))
            }
            StepId::Office => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::OpenOffice, window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "Office floor rendering",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Team && desktop.office_store.is_rendering())
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;
                let has_office = find_probe_by_prefix(&[
                    "office-workspace",
                    "office-floor-grid",
                    "office-floor-empty",
                ])
                .is_some();
                if !has_office {
                    return Err("Office floor did not register office-workspace probe".into());
                }
                Ok(("passed", json!({ "officeRendering": true }), CapturePlan::After))
            }
            StepId::Usage => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Usage)), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(window, cx, deadline, "Usage page ready", |desktop, _, _| {
                    Ok(desktop.state.page == Page::Usage
                        && !matches!(desktop.state.usage, Read::Loading))
                })
                .await?;
                settle_frames(window, cx, 2).await;
                Ok(("passed", json!({ "page": "Usage" }), CapturePlan::After))
            }
            StepId::Intelligent3d => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 3).await;
                if let Some((probe_id, [x, y, w, h])) = find_probe_by_prefix(&["scene-"]) {
                    cx.update_window(window.into(), |_, window, cx| {
                        click_at(window, cx, x + w / 2., y + h / 2.);
                    })
                    .map_err(|error| error.to_string())?;
                    settle_frames(window, cx, 2).await;
                    Ok((
                        "passed",
                        json!({
                            "sceneProbe": probe_id,
                            "clicked": [x + w / 2., y + h / 2.],
                        }),
                        CapturePlan::After,
                    ))
                } else if spec.expect_intelligent {
                    Err("expected live ycoding-ui 3D scene probe (`scene-*`) in Focus transcript, found none".into())
                } else {
                    Ok((
                        "skipped",
                        json!({ "reason": "no live ycoding-ui 3D scene in session transcript" }),
                        CapturePlan::None,
                    ))
                }
            }
            StepId::IntelligentControls => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 3).await;
                if let Some((probe_id, [x, y, w, h])) =
                    find_probe_by_prefix(&["rollout-", "slider-", "control-", "value-"])
                {
                    let target_x = x + (w * 0.75).max(1.);
                    let target_y = y + h / 2.;
                    cx.update_window(window.into(), |_, window, cx| {
                        click_at(window, cx, target_x, target_y);
                    })
                    .map_err(|error| error.to_string())?;
                    settle_frames(window, cx, 2).await;
                    Ok((
                        "passed",
                        json!({
                            "controlProbe": probe_id,
                            "clicked": [target_x, target_y],
                        }),
                        CapturePlan::After,
                    ))
                } else if spec.expect_intelligent {
                    Err("expected live ycoding-ui rollout/control probe in Focus transcript, found none".into())
                } else {
                    Ok((
                        "skipped",
                        json!({ "reason": "no live ycoding-ui controls in session transcript" }),
                        CapturePlan::None,
                    ))
                }
            }
            StepId::SessionArchiveVanishedUndo => {
                let (revision, target_id) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let revision = desktop
                            .state
                            .connection
                            .revision()
                            .ok_or("active connection revision missing")?;
                        let session_id = desktop
                            .state
                            .chat
                            .selected_session
                            .clone()
                            .ok_or("no active Session selected for #04 archive/vanished/undo")?;
                        Ok::<_, String>((revision, session_id))
                    })
                    .map_err(|error| error.to_string())??;

                let unique_child = format!(
                    "vanished-session-target-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |duration| duration.as_nanos())
                );
                let mut owned_dir = OwnedDisposableDir::create_exclusive(
                    Path::new(&spec.project_dir),
                    &unique_child,
                )?;
                let vanished_str = owned_dir.path().to_string_lossy().into_owned();

                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(
                            Action::Intent(Intent::ManageSession {
                                revision,
                                session_id: target_id.clone(),
                                change: ui::SessionManage::Move(vanished_str.clone()),
                            }),
                            window,
                            cx,
                        );
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;

                wait_until(
                    window,
                    cx,
                    deadline,
                    "Session moved to disposable subdirectory",
                    |desktop, _, _| {
                        let Read::Ready(page) = &desktop.state.sessions else {
                            return Ok(false);
                        };
                        Ok(page.value.items.iter().any(|row| {
                            row.id == target_id
                                && row.directory.as_deref() == Some(vanished_str.as_str())
                        }))
                    },
                )
                .await?;

                owned_dir.remove_empty()?;
                if owned_dir.path().exists() || !Path::new(&spec.project_dir).exists() {
                    return Err(
                        "vanished target directory removal failed or violated projectDir boundary"
                            .into(),
                    );
                }

                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.open_screen_destination(4, window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 3).await;

                let archive_probe = format!("quick-session-archive-{target_id}");
                let [ax, ay, aw, ah] = find_probe_exact(&archive_probe).ok_or_else(|| {
                    format!("native archive control `{archive_probe}` not found in Sessions panel")
                })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(window, cx, ax + aw / 2., ay + ah / 2.);
                })
                .map_err(|error| error.to_string())?;

                wait_until(
                    window,
                    cx,
                    deadline,
                    "Session archived with vanished working directory",
                    |desktop, _, _| {
                        if desktop.state.pending_archives.contains(&target_id) {
                            return Ok(false);
                        }
                        let Read::Ready(page) = &desktop.state.sessions else {
                            return Ok(false);
                        };
                        Ok(page
                            .value
                            .items
                            .iter()
                            .any(|row| row.id == target_id && row.archived))
                    },
                )
                .await?;
                settle_frames(window, cx, 3).await;

                let restore_probe = format!("quick-session-restore-{target_id}");
                let [rx, ry, rw, rh] = find_probe_exact(&restore_probe).ok_or_else(|| {
                    format!("native Undo/restore control `{restore_probe}` not found after archive")
                })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(window, cx, rx + rw / 2., ry + rh / 2.);
                })
                .map_err(|error| error.to_string())?;

                wait_until(
                    window,
                    cx,
                    deadline,
                    "Session restored via Undo control",
                    |desktop, _, _| {
                        if desktop.state.pending_archives.contains(&target_id) {
                            return Ok(false);
                        }
                        let Read::Ready(page) = &desktop.state.sessions else {
                            return Ok(false);
                        };
                        Ok(page
                            .value
                            .items
                            .iter()
                            .any(|row| row.id == target_id && !row.archived))
                    },
                )
                .await?;
                settle_frames(window, cx, 3).await;

                let reopen_probe = format!("quick-session-{target_id}");
                let [ox, oy, ow, oh] = find_probe_exact(&reopen_probe).ok_or_else(|| {
                    format!("native session row `{reopen_probe}` not found after Undo")
                })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(window, cx, ox + ow / 2., oy + oh / 2.);
                })
                .map_err(|error| error.to_string())?;

                wait_until(
                    window,
                    cx,
                    deadline,
                    "Session reopened after Undo",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Chat
                            && desktop.state.chat.selected_session.as_deref()
                                == Some(target_id.as_str()))
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;

                Ok((
                    "passed",
                    json!({
                        "sessionId": target_id,
                        "vanishedDirRemoved": !owned_dir.path().exists(),
                        "projectDirIntact": Path::new(&spec.project_dir).exists(),
                        "archiveControl": archive_probe,
                        "undoControl": restore_probe,
                        "reopenControl": reopen_probe,
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::StaleAnswerHold => {
                validate_isolated_revert_target(spec)?;
                let (revision, session_id, user_msg_id, assistant_msg_id) = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        let revision = desktop
                            .state
                            .connection
                            .revision()
                            .ok_or("active connection revision missing")?;
                        let session_id = desktop
                            .state
                            .chat
                            .selected_session
                            .clone()
                            .ok_or("no active Session selected for stale-answer-hold")?;
                        if view::visible(&desktop.state.chat.revert, Some(revision)) != Some(&None)
                        {
                            return Err(
                                "stale-answer-hold requires a clean session with no prior staged revert"
                                    .into(),
                            );
                        }
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return Err("transcript not ready for stale-answer-hold".into());
                        };
                        if messages.value.len() != 2 {
                            return Err(format!(
                                "stale-answer-hold requires an isolated single-turn newly created session (found {} messages)",
                                messages.value.len()
                            ));
                        }
                        let assistant_msg = messages
                            .value
                            .iter()
                            .rev()
                            .find(|msg| !msg.from_user && !msg.streaming)
                            .ok_or("no settled assistant response in transcript")?;
                        let user_msg = messages
                            .value
                            .iter()
                            .rev()
                            .find(|msg| msg.from_user)
                            .ok_or("no user message in transcript to revert")?;
                        Ok::<_, String>((
                            revision,
                            session_id,
                            user_msg.id.clone(),
                            assistant_msg.id.clone(),
                        ))
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 3).await;

                let (part_probe, [px_x, px_y, px_w, px_h]) = find_probe_by_prefix(&["part-"])
                    .ok_or_else(|| {
                        "expected live ycoding-ui part probe (`part-*`) to attach follow-up ask"
                            .to_owned()
                    })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(window, cx, px_x + px_w / 2., px_y + px_h / 2.);
                })
                .map_err(|error| error.to_string())?;
                settle_frames(window, cx, 2).await;

                let (ask_btn_probe, [ax, ay, aw, ah]) = find_probe_by_prefix(&["ask-part-"])
                    .ok_or_else(|| {
                        "expected native `ask-part-*` control after selecting 3D part".to_owned()
                    })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(window, cx, ax + aw / 2., ay + ah / 2.);
                })
                .map_err(|error| error.to_string())?;
                settle_frames(window, cx, 2).await;

                let follow_up_text = "Follow-up on removed answer part";
                window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.composer.set_text(follow_up_text);
                        desktop.read_composer();
                        desktop.update_inputs();
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 2).await;

                let (ask_chip_probe, _) = find_probe_by_prefix(&["ask-chip-"]).ok_or_else(|| {
                    "expected native `ask-chip-*` in composer after clicking ask-part".to_owned()
                })?;
                if find_probe_by_prefix(&["ask-detached"]).is_some() {
                    return Err("ask chip unexpectedly detached before answer removal".into());
                }

                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(
                            Action::Intent(Intent::Files(crate::files::Command::StageRevert {
                                revision,
                                session_id: session_id.clone(),
                                message_id: user_msg_id.clone(),
                                expected_revert: None,
                            })),
                            window,
                            cx,
                        );
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;

                wait_until(
                    window,
                    cx,
                    deadline,
                    "revert staged for target turn",
                    |desktop, _, _| {
                        Ok(view::visible(&desktop.state.chat.revert, Some(revision))
                            == Some(&Some(user_msg_id.clone())))
                    },
                )
                .await?;

                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(
                            Action::Intent(Intent::Files(crate::files::Command::CommitRevert {
                                revision,
                                session_id: session_id.clone(),
                                expected_revert: user_msg_id.clone(),
                            })),
                            window,
                            cx,
                        );
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;

                wait_until(
                    window,
                    cx,
                    deadline,
                    "reverted assistant response removed from transcript",
                    |desktop, _, _| {
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return Ok(false);
                        };
                        Ok(!messages.value.iter().any(|msg| msg.id == assistant_msg_id))
                    },
                )
                .await?;
                settle_frames(window, cx, 3).await;

                if find_probe_by_prefix(&["ask-detached"]).is_none()
                    || find_probe_by_prefix(&["ask-stale-"]).is_none()
                {
                    return Err(
                        "expected `ask-detached` and `ask-stale-*` probes after answer removal"
                            .into(),
                    );
                }

                let (notice, draft_kept, outbox_empty) = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Compose, window, cx);
                        Ok::<_, String>((
                            desktop.notice.clone(),
                            desktop.draft.text() == follow_up_text,
                            desktop.state.chat.outbox.is_empty(),
                        ))
                    })
                    .map_err(|error| error.to_string())??;
                if notice.as_deref() != Some(crate::view::STALE_ANSWER)
                    || !draft_kept
                    || !outbox_empty
                {
                    return Err(format!(
                        "stale-answer hold failed: notice={notice:?}, draft_kept={draft_kept}, outbox_empty={outbox_empty}"
                    ));
                }

                let (remove_probe, [rmx, rmy, rmw, rmh]) = find_probe_by_prefix(&["ask-remove-"])
                    .ok_or_else(|| "expected native `ask-remove-*` control on stale ask".to_owned())?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(window, cx, rmx + rmw / 2., rmy + rmh / 2.);
                })
                .map_err(|error| error.to_string())?;
                settle_frames(window, cx, 2).await;

                if find_probe_by_prefix(&["ask-detached"]).is_some()
                    || find_probe_by_prefix(&["ask-chip-"]).is_some()
                {
                    return Err("stale ask chip remained after clicking ask-remove".into());
                }

                Ok((
                    "passed",
                    json!({
                        "sessionId": session_id,
                        "revertedUserMessageId": user_msg_id,
                        "removedAssistantMessageId": assistant_msg_id,
                        "partProbe": part_probe,
                        "askButtonProbe": ask_btn_probe,
                        "askChipProbe": ask_chip_probe,
                        "removeProbe": remove_probe,
                        "staleNotice": notice,
                        "draftHeld": draft_kept,
                        "outboundEmpty": outbox_empty,
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::Changes => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(
                            Action::Companion(companion::Action::Show(model::Tab::Changes)),
                            window,
                            cx,
                        );
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "Changes companion tab open",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Chat
                            && desktop.companion.state.open
                            && desktop.companion.state.tab == model::Tab::Changes)
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;
                Ok(("passed", json!({ "companionTab": "Changes" }), CapturePlan::After))
            }
            StepId::Review => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(
                            Action::Companion(companion::Action::Show(model::Tab::Review)),
                            window,
                            cx,
                        );
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "Review companion tab open",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Chat
                            && desktop.companion.state.open
                            && desktop.companion.state.tab == model::Tab::Review)
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;
                Ok(("passed", json!({ "companionTab": "Review" }), CapturePlan::After))
            }
        }
    }
    .await;

    let duration_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok((status, mut observed, capture_plan)) => {
            let (screenshot, geometry_json) = match capture_plan {
                CapturePlan::After => match capture_step(window, cx, output, step, spec.theme) {
                    Ok((png, geo, capture_info)) => {
                        if let Some(obj) = observed.as_object_mut() {
                            obj.insert("capture".into(), capture_info);
                        }
                        (Some(png), Some(geo))
                    }
                    Err(error) => {
                        return StepOutcome {
                            id: step,
                            status: "failed",
                            duration_ms,
                            session_id: active_session.clone(),
                            screenshot: None,
                            geometry_json: None,
                            observed,
                            error: Some(error),
                        };
                    }
                },
                CapturePlan::Captured(png, geo, capture_info) => {
                    if let Some(obj) = observed.as_object_mut() {
                        obj.insert("capture".into(), capture_info);
                    }
                    (Some(png), Some(geo))
                }
                CapturePlan::None => (None, None),
            };
            StepOutcome {
                id: step,
                status,
                duration_ms,
                session_id: active_session.clone(),
                screenshot,
                geometry_json,
                observed,
                error: None,
            }
        }
        Err(error) => StepOutcome {
            id: step,
            status: "failed",
            duration_ms,
            session_id: active_session.clone(),
            screenshot: None,
            geometry_json: None,
            observed: json!({}),
            error: Some(error),
        },
    }
}

pub fn real_backend_journey(
    spec_path: PathBuf,
    output: PathBuf,
    viewport: Option<&str>,
) -> Result<(), String> {
    let raw_spec = fs::read_to_string(&spec_path)
        .map_err(|error| format!("read spec `{}`: {error}", spec_path.display()))?;
    let spec = parse_and_validate_spec(&raw_spec, viewport)?;
    let isolated_dir = output.join("isolated");
    fs::create_dir_all(&isolated_dir)
        .map_err(|error| format!("create isolated output directory: {error}"))?;
    let prefs_path = isolated_dir.join("desktop.json");
    let layout_path = isolated_dir.join("layout.json");
    preferences::Preferences::save(
        &prefs_path,
        &preferences::Selection::Shared(Some(spec.origin.clone())),
    )
    .map_err(|error| format!("save isolated preferences: {error}"))?;

    let app = Rc::new(
        DesktopApplication::start(
            Arc::new(NativeBackend::new(Bundle::new(&isolated_dir, APP_VERSION))),
            Arc::new(NativeClientFactory::new()),
            prefs_path,
            Some(spec.project_dir.clone()),
        )
        .map_err(|error| format!("start real DesktopApplication: {error}"))?,
    );

    let (width, height) = spec.viewport;
    let window_size = size(px(f32::from(width)), px(f32::from(height)));
    let outcome = Rc::new(RefCell::new(Err(
        "real-backend offscreen journey exited before completion".into(),
    )));
    let result = outcome.clone();
    let theme = spec.theme;

    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(true);
        cx.set_quit_mode(QuitMode::Explicit);
        let bounds = Bounds::centered(None, window_size, cx);
        let controller = app.clone();
        let init = result.clone();
        let window = match cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("YCoding Desktop".into()),
                    ..Default::default()
                }),
                ..scene_window(bounds)
            },
            move |window, cx| {
                cx.new(|cx| {
                    window.resize(window_size);
                    match Desktop::new_window(controller, layout_path, None, window, cx) {
                        Ok(mut desktop) => {
                            desktop.appearance = presentation::Presentation {
                                theme: theme.as_str(),
                                animations: false,
                                ..Default::default()
                            };
                            desktop.companion.state.open = false;
                            desktop.apply_theme(cx);
                            Root(Some(desktop))
                        }
                        Err(error) => {
                            *init.borrow_mut() = Err(error);
                            Root(None)
                        }
                    }
                })
            },
        ) {
            Ok(window) => window,
            Err(error) => {
                app.shutdown();
                *result.borrow_mut() = Err(format!("open offscreen window: {error}"));
                cx.quit();
                return;
            }
        };

        cx.spawn(async move |cx| {
            let deadline = Instant::now() + spec.timeout;
            let mut active_session = spec.session_id.clone();
            let mut step_outcomes = Vec::new();
            let (backend_info, mut run_error) = match verify_non_activating(window, cx, "open") {
                Err(error) => (None, Some(error)),
                Ok(_) => match wait_for_connection(window, cx, deadline).await {
                    Ok(mut info) => {
                        let run_ctx = RunContext {
                            spec: &spec,
                            output: &output,
                            deadline,
                        };
                        let mut first_error = None;
                        for &step in &spec.steps {
                            let outcome = run_step(
                                step,
                                &run_ctx,
                                &mut info,
                                &mut active_session,
                                window,
                                cx,
                            )
                            .await;
                            let failed = outcome.status == "failed";
                            if failed && first_error.is_none() {
                                first_error = outcome.error.clone();
                            }
                            step_outcomes.push(outcome);
                            if failed {
                                break;
                            }
                        }
                        (Some(info), first_error)
                    }
                    Err(error) => (None, Some(error)),
                },
            };

            let activation = sample_activation_guard(window, cx);
            if !activation.passed() && run_error.is_none() {
                run_error = Some(format!(
                    "Desktop took focus during real-backend journey: window_active={}, activation_requests={}",
                    activation.window_active, activation.activation_requests
                ));
            }

            let report = build_result_json(
                &spec,
                backend_info.as_ref(),
                active_session.as_deref(),
                &step_outcomes,
                activation,
                run_error.as_deref(),
            );
            let write_result = serde_json::to_string_pretty(&report)
                .map_err(|error| error.to_string())
                .and_then(|json| {
                    fs::write(output.join("result.json"), json).map_err(|error| error.to_string())
                });

            app.shutdown();
            *result.borrow_mut() = match (run_error, write_result) {
                (Some(error), _) => Err(error),
                (None, Err(error)) => Err(format!("write result.json: {error}")),
                (None, Ok(())) => Ok(()),
            };
            cx.update(|cx| cx.quit());
        })
        .detach();
    });

    outcome.replace(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ycoding-real-backend-test-{label}-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validates_loopback_origins_and_rejects_remote_or_credential_urls() {
        for valid in [
            "http://127.0.0.1:4123",
            "http://localhost:4123",
            "http://[::1]:4123",
        ] {
            assert!(
                validate_loopback_origin(valid).is_ok(),
                "expected loopback origin `{valid}` to be accepted"
            );
        }
        for (invalid, forbidden_fragments) in [
            ("", &[][..]),
            (
                "https://127.0.0.1:4123",
                &["https://127.0.0.1:4123", "127.0.0.1:4123"][..],
            ),
            (
                "http://192.168.1.20:4123",
                &["http://192.168.1.20:4123", "192.168.1.20"][..],
            ),
            (
                "http://example.com:4123",
                &["http://example.com:4123", "example.com"][..],
            ),
            (
                "http://user:secret@127.0.0.1:4123",
                &[
                    "http://user:secret@127.0.0.1:4123",
                    "user:secret",
                    "secret",
                    "127.0.0.1:4123",
                ][..],
            ),
            (
                "not-a-url://admin:top-secret@internal.local:9999/api?key=abc",
                &["admin", "top-secret", "internal.local", "9999", "key=abc"][..],
            ),
            (
                "http://127.0.0.1:4123/path",
                &["http://127.0.0.1:4123/path", "/path", "127.0.0.1:4123"][..],
            ),
            (
                "http://127.0.0.1:4123?token=1",
                &["http://127.0.0.1:4123?token=1", "token=1", "127.0.0.1:4123"][..],
            ),
        ] {
            let error = validate_loopback_origin(invalid).unwrap_err();
            if !invalid.is_empty() {
                assert!(
                    !error.contains(invalid),
                    "origin validation error must not echo raw rejected origin: {error}"
                );
            }
            for fragment in forbidden_fragments {
                assert!(
                    !error.contains(fragment),
                    "origin validation error leaked `{fragment}`: {error}"
                );
            }
        }

        let project = temp_dir("redaction");
        let bad_spec = format!(
            r#"{{"version":1,"origin":"http://alice:hunter2@127.0.0.1:4123","projectDir":"{}","journey":"cross-client"}}"#,
            project.display()
        );
        let spec_error = parse_and_validate_spec(&bad_spec, None).unwrap_err();
        for forbidden in [
            "http://alice:hunter2@127.0.0.1:4123",
            "alice",
            "hunter2",
            "127.0.0.1:4123",
        ] {
            assert!(
                !spec_error.contains(forbidden),
                "spec validation error leaked `{forbidden}`: {spec_error}"
            );
        }
        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn rejects_unknown_fields_wrong_version_and_invalid_bounds() {
        let project = temp_dir("bounds");
        let base = |extra: &str| {
            format!(
                r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"cross-client"{extra}}}"#,
                project.display()
            )
        };
        assert!(parse_and_validate_spec(&base(r#","unexpected":true"#), None).is_err());
        assert!(parse_and_validate_spec(&base(r#","timeoutSecs":0"#), None).is_err());
        assert!(parse_and_validate_spec(&base(r#","timeoutSecs":301"#), None).is_err());
        assert!(parse_and_validate_spec(&base(r#","sessionId":"   ""#), None).is_err());
        assert!(parse_and_validate_spec(&base(r#","prompt":""#), None).is_err());
        assert!(parse_and_validate_spec(&base(r#","steps":[]"#), None).is_err());

        let wrong_version = format!(
            r#"{{"version":2,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"workspace"}}"#,
            project.display()
        );
        assert!(parse_and_validate_spec(&wrong_version, None).is_err());

        let relative_dir = r#"{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"relative/path","journey":"workspace"}"#;
        assert!(parse_and_validate_spec(relative_dir, None).is_err());

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn expands_prioritized_and_cross_client_steps_and_honors_cli_viewport_override() {
        let project = temp_dir("steps");
        let spec_json = format!(
            r#"{{
                "version": 1,
                "origin": "http://127.0.0.1:4123",
                "projectDir": "{}",
                "journey": "cross-client",
                "sessionId": "ses_shared_web",
                "viewport": "1280x800",
                "expectIntelligent": true
            }}"#,
            project.display()
        );
        let validated = parse_and_validate_spec(&spec_json, Some("1440x900")).unwrap();
        assert_eq!(validated.viewport, (1440, 900));
        assert_eq!(validated.session_id.as_deref(), Some("ses_shared_web"));
        assert_eq!(
            validated.steps,
            vec![
                StepId::Connect,
                StepId::Sessions,
                StepId::Focus,
                StepId::ComposerSend,
                StepId::Board,
                StepId::Timeline,
                StepId::Activity,
                StepId::Intelligent3d,
                StepId::IntelligentControls,
            ]
        );

        let subset_json = format!(
            r#"{{
                "version": 1,
                "origin": "http://127.0.0.1:4123",
                "projectDir": "{}",
                "journey": "cross-client",
                "steps": ["focus", "activity"]
            }}"#,
            project.display()
        );
        let subset = parse_and_validate_spec(&subset_json, None).unwrap();
        assert_eq!(
            subset.steps,
            vec![StepId::Connect, StepId::Focus, StepId::Activity]
        );

        let all = JourneyKind::AllGrouped.default_steps(false);
        assert!(all.contains(&StepId::Focus));
        assert!(all.contains(&StepId::Board));
        assert!(all.contains(&StepId::Timeline));
        assert!(all.contains(&StepId::Sessions));
        assert!(all.contains(&StepId::Activity));
        assert!(all.contains(&StepId::Intelligent3d));
        assert!(all.contains(&StepId::IntelligentControls));
        assert!(all.contains(&StepId::Office));

        let original_order_json = format!(
            r#"{{
                "version": 1,
                "origin": "http://127.0.0.1:4123",
                "projectDir": "{}",
                "journey": "all-grouped",
                "steps": ["connect", "focus", "usage", "changes", "review"]
            }}"#,
            project.display()
        );
        let original_order = parse_and_validate_spec(&original_order_json, None).unwrap();
        assert_eq!(
            original_order.steps,
            vec![
                StepId::Connect,
                StepId::Focus,
                StepId::Usage,
                StepId::Changes,
                StepId::Review,
            ]
        );

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn result_json_distinguishes_offscreen_real_backend_from_installed_acceptance() {
        let project = temp_dir("result");
        let spec_json = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"workspace"}}"#,
            project.display()
        );
        let validated = parse_and_validate_spec(&spec_json, None).unwrap();
        let backend = BackendInfo {
            revision: 7,
            version: "0.1.0".into(),
            pid: 4242,
            generation: 1,
        };
        let steps = vec![StepOutcome {
            id: StepId::Focus,
            status: "passed",
            duration_ms: 42,
            session_id: Some("ses_real".into()),
            screenshot: Some("focus.png".into()),
            geometry_json: Some("focus.json".into()),
            observed: json!({ "messageCount": 2 }),
            error: None,
        }];
        let report = build_result_json(
            &validated,
            Some(&backend),
            Some("ses_real"),
            &steps,
            ActivationGuard::clean(),
            None,
        );
        assert_eq!(report["schemaVersion"], 1);
        assert_eq!(report["runner"], "visual-scene-offscreen-real-backend");
        assert_eq!(report["installedWindowAcceptance"], false);
        assert_eq!(report["offscreenActivationGuard"], "passed");
        assert_eq!(report["activationRequests"], 0);
        assert_eq!(report["windowActive"], false);
        assert_eq!(report["status"], "passed");
        assert_eq!(report["connectedRevision"], 7);
        assert_eq!(report["sessionId"], "ses_real");
        assert_eq!(report["steps"][0]["screenIds"], json!(["#01"]));

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn validates_cross_client_action_fields_and_both_v3_viewports() {
        let project = temp_dir("cross-client-actions");
        for (viewport, expected) in [("1363x936", (1363, 936)), ("950x816", (950, 816))] {
            let spec_json = format!(
                r#"{{
                    "version": 1,
                    "origin": "http://127.0.0.1:4123",
                    "projectDir": "{}",
                    "journey": "cross-client",
                    "sessionId": "ses_primary",
                    "siblingSessionId": "ses_sibling",
                    "viewport": "{viewport}",
                    "prompt": "Start isolated task",
                    "steerPrompt": "Steer active task with updated priority",
                    "preservedDraft": "Keep this unsent draft intact across switch and reconnect",
                    "waitForSettle": false,
                    "requireRunningForSteer": true,
                    "verifyInterrupt": true,
                    "verifyReconnect": true,
                    "expectSiblingTranscriptContains": ["sibling-marker"],
                    "expectSiblingRunning": true
                }}"#,
                project.display()
            );
            let validated = parse_and_validate_spec(&spec_json, None).unwrap();
            assert_eq!(validated.viewport, expected);
            assert_eq!(validated.session_id.as_deref(), Some("ses_primary"));
            assert_eq!(validated.sibling_session_id.as_deref(), Some("ses_sibling"));
            assert_eq!(
                validated.steer_prompt.as_deref(),
                Some("Steer active task with updated priority")
            );
            assert_eq!(
                validated.preserved_draft.as_deref(),
                Some("Keep this unsent draft intact across switch and reconnect")
            );
            assert!(!validated.wait_for_settle);
            assert!(validated.require_running_for_steer);
            assert_eq!(
                validated.expect_sibling_transcript_contains,
                vec!["sibling-marker".to_owned()]
            );
            assert_eq!(validated.expect_sibling_running, Some(true));
            assert!(validated.steps.contains(&StepId::Steer));
            assert!(validated.steps.contains(&StepId::Interrupt));
            assert!(validated.steps.contains(&StepId::PreservedDraft));
            assert!(validated.steps.contains(&StepId::Reconnect));
            assert!(validated.steps.contains(&StepId::SiblingIsolation));
        }

        let explicit_steps = format!(
            r#"{{
                "version": 1,
                "origin": "http://127.0.0.1:4123",
                "projectDir": "{}",
                "journey": "cross-client",
                "sessionId": "ses_primary",
                "siblingSessionId": "ses_sibling",
                "steerPrompt": "Steer now",
                "preservedDraft": "Unsent draft",
                "steps": ["focus", "steer", "interrupt", "preserved-draft", "reconnect", "sibling-isolation"]
            }}"#,
            project.display()
        );
        let parsed = parse_and_validate_spec(&explicit_steps, Some("950x816")).unwrap();
        assert_eq!(parsed.viewport, (950, 816));
        assert_eq!(
            parsed.steps,
            vec![
                StepId::Connect,
                StepId::Focus,
                StepId::Steer,
                StepId::Interrupt,
                StepId::PreservedDraft,
                StepId::Reconnect,
                StepId::SiblingIsolation,
            ]
        );
        assert_eq!(StepId::Steer.as_str(), "steer");
        assert_eq!(StepId::Interrupt.as_str(), "interrupt");
        assert_eq!(StepId::PreservedDraft.as_str(), "preserved-draft");
        assert_eq!(StepId::Reconnect.as_str(), "reconnect");
        assert_eq!(StepId::SiblingIsolation.as_str(), "sibling-isolation");
        assert_eq!(StepId::Steer.screen_ids(), &["#01"]);
        assert_eq!(StepId::Interrupt.screen_ids(), &["#01"]);
        assert_eq!(StepId::PreservedDraft.screen_ids(), &["#01", "#04"]);
        assert_eq!(StepId::Reconnect.screen_ids(), &["#01"]);
        assert_eq!(StepId::SiblingIsolation.screen_ids(), &["#01", "#04"]);

        let base = |extra: &str| {
            format!(
                r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"cross-client"{extra}}}"#,
                project.display()
            )
        };
        assert!(parse_and_validate_spec(&base(r#","steerPrompt":"   ""#), None).is_err());
        assert!(parse_and_validate_spec(&base(r#","preservedDraft":""#), None).is_err());
        assert!(parse_and_validate_spec(&base(r#","siblingSessionId":"  ""#), None).is_err());
        assert!(
            parse_and_validate_spec(
                &base(r#","sessionId":"ses_same","siblingSessionId":"ses_same""#),
                None,
            )
            .is_err()
        );

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn validates_archive_vanished_undo_and_stale_answer_hold_steps() {
        let project = temp_dir("archive-and-stale");
        let spec_json = format!(
            r#"{{
                "version": 1,
                "origin": "http://127.0.0.1:4123",
                "projectDir": "{}",
                "journey": "workspace",
                "steps": ["focus", "composer-send", "session-archive-vanished-undo", "stale-answer-hold"]
            }}"#,
            project.display()
        );
        let parsed = parse_and_validate_spec(&spec_json, None).unwrap();
        assert_eq!(
            parsed.steps,
            vec![
                StepId::Connect,
                StepId::Focus,
                StepId::ComposerSend,
                StepId::SessionArchiveVanishedUndo,
                StepId::StaleAnswerHold,
            ]
        );
        assert_eq!(
            StepId::SessionArchiveVanishedUndo.as_str(),
            "session-archive-vanished-undo"
        );
        assert_eq!(StepId::SessionArchiveVanishedUndo.screen_ids(), &["#04"]);
        assert_eq!(StepId::StaleAnswerHold.as_str(), "stale-answer-hold");
        assert_eq!(StepId::StaleAnswerHold.screen_ids(), &["#18", "#19"]);

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn owned_disposable_dir_refuses_existing_paths_and_symlinks_and_cleans_up_on_drop() {
        let root = temp_dir("owned-disposable-safety");
        let preexisting_dir = root.join("existing-dir");
        fs::create_dir(&preexisting_dir).unwrap();
        let marker_in_existing = preexisting_dir.join("keep.txt");
        fs::write(&marker_in_existing, "keep").unwrap();

        let preexisting_file = root.join("existing-file");
        fs::write(&preexisting_file, "keep").unwrap();

        let err_dir = OwnedDisposableDir::create_exclusive(&root, "existing-dir")
            .err()
            .expect("must refuse preexisting dir");
        assert!(err_dir.contains("preexisting"));
        assert!(marker_in_existing.is_file());

        let err_file = OwnedDisposableDir::create_exclusive(&root, "existing-file")
            .err()
            .expect("must refuse preexisting file");
        assert!(err_file.contains("preexisting"));
        assert!(preexisting_file.is_file());

        assert!(OwnedDisposableDir::create_exclusive(&root, "../escape").is_err());
        assert!(OwnedDisposableDir::create_exclusive(&root, "nested/child").is_err());

        #[cfg(unix)]
        {
            let external_target = temp_dir("owned-disposable-symlink-target");
            let external_marker = external_target.join("untouched.txt");
            fs::write(&external_marker, "untouched").unwrap();
            let symlink_path = root.join("existing-symlink");
            std::os::unix::fs::symlink(&external_target, &symlink_path).unwrap();

            assert!(OwnedDisposableDir::create_exclusive(&root, "existing-symlink").is_err());
            assert!(external_marker.is_file());
            let _ = fs::remove_file(&symlink_path);
            let _ = fs::remove_dir_all(&external_target);
        }

        let dropped_path = {
            let owned = OwnedDisposableDir::create_exclusive(&root, "auto-drop-child").unwrap();
            assert!(owned.path().is_dir());
            owned.path().to_path_buf()
        };
        assert!(!dropped_path.exists());
        assert!(root.is_dir());

        let mut explicit =
            OwnedDisposableDir::create_exclusive(&root, "explicit-remove-child").unwrap();
        let explicit_path = explicit.path().to_path_buf();
        explicit.remove_empty().unwrap();
        assert!(!explicit_path.exists());
        assert!(root.is_dir());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_answer_revert_target_rejects_attached_sessions_and_git_repos() {
        let project = temp_dir("stale-revert-guard");
        let isolated_json = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"intelligent"}}"#,
            project.display()
        );
        let isolated = parse_and_validate_spec(&isolated_json, None).unwrap();
        assert!(validate_isolated_revert_target(&isolated).is_ok());

        let attached_json = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"intelligent","sessionId":"ses_existing"}}"#,
            project.display()
        );
        let attached = parse_and_validate_spec(&attached_json, None).unwrap();
        assert!(validate_isolated_revert_target(&attached).is_err());

        fs::create_dir(project.join(".git")).unwrap();
        assert!(validate_isolated_revert_target(&isolated).is_err());

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn activation_guard_fails_report_on_window_activation_or_requests() {
        let project = temp_dir("activation-guard");
        let spec_json = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"cross-client"}}"#,
            project.display()
        );
        let validated = parse_and_validate_spec(&spec_json, None).unwrap();

        let active_window = ActivationGuard {
            window_active: true,
            activation_requests: 0,
        };
        assert!(!active_window.passed());
        let report_active = build_result_json(&validated, None, None, &[], active_window, None);
        assert_eq!(report_active["offscreenActivationGuard"], "failed");
        assert_eq!(report_active["windowActive"], true);
        assert_eq!(report_active["status"], "failed");

        let requested = ActivationGuard {
            window_active: false,
            activation_requests: 2,
        };
        assert!(!requested.passed());
        let report_requested = build_result_json(&validated, None, None, &[], requested, None);
        assert_eq!(report_requested["offscreenActivationGuard"], "failed");
        assert_eq!(report_requested["activationRequests"], 2);
        assert_eq!(report_requested["status"], "failed");

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn cross_client_postcondition_helpers_detect_steer_admission_and_sibling_leakage() {
        let mut state = State::default();
        assert!(!steer_admitted_in_transcript(&state, "steer-token"));
        assert!(!steer_admitted_in_pending_inputs(&state, "steer-token"));
        assert!(!transcript_contains_any(&state, &["primary-secret".into()]));

        state.chat.pending_inputs = Read::Ready(crate::ui::AtRevision {
            revision: 1,
            value: vec![crate::ui::PendingInput {
                edit_revision: None,
                id: "inp_1".into(),
                text: "Please apply steer-token now".into(),
                delivery: crate::ui::PendingDelivery::Steer,
            }],
        });
        assert!(steer_admitted_in_pending_inputs(&state, "steer-token"));
        assert!(!steer_admitted_in_transcript(&state, "steer-token"));

        state.chat.transcript = Read::Ready(crate::ui::AtRevision {
            revision: 1,
            value: vec![crate::ui::Message {
                id: "msg_1".into(),
                created: 1,
                streaming: false,
                author: "You".into(),
                text: "Contains primary-secret and steer-token".into(),
                from_user: true,
                delivery: crate::ui::DeliveryStatus::Sent,
                parts: Vec::new(),
                rating: None,
            }],
        });
        assert!(steer_admitted_in_transcript(&state, "steer-token"));
        assert!(transcript_contains_any(&state, &["primary-secret".into()]));
        assert!(!transcript_contains_any(&state, &["absent-marker".into()]));
    }
}
