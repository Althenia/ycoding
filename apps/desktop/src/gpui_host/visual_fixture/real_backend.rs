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

#[path = "script.rs"]
mod script;
pub(super) use script::key as script_key;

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
    Script,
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
            Self::Script => "script",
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
            Self::Script => vec![StepId::Connect],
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
    QuickSessions,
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
    QuickSettings,
    Projects,
    Team,
    Office,
    Usage,
    TokenUsageDock,
    #[serde(rename = "intelligent-3d")]
    Intelligent3d,
    IntelligentControls,
    StaleAnswerHold,
    EditedAnswerHold,
    SessionArchiveVanishedUndo,
    Changes,
    Review,
    #[serde(skip)]
    Script(usize),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SpecStep {
    Named(StepId),
    Action(Box<script::Step>),
}

impl std::fmt::Debug for SpecStep {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Named(step) => step.fmt(formatter),
            Self::Action(step) => step.fmt(formatter),
        }
    }
}

impl StepId {
    fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Sessions => "sessions",
            Self::QuickSessions => "quick-sessions",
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
            Self::QuickSettings => "quick-settings",
            Self::Projects => "projects",
            Self::Team => "team",
            Self::Office => "office",
            Self::Usage => "usage",
            Self::TokenUsageDock => "token-usage-dock",
            Self::Intelligent3d => "intelligent-3d",
            Self::IntelligentControls => "intelligent-controls",
            Self::StaleAnswerHold => "stale-answer-hold",
            Self::EditedAnswerHold => "edited-answer-hold",
            Self::SessionArchiveVanishedUndo => "session-archive-vanished-undo",
            Self::Changes => "changes",
            Self::Review => "review",
            Self::Script(_) => "script",
        }
    }

    fn screen_ids(self) -> &'static [&'static str] {
        match self {
            Self::Connect => &[],
            Self::Sessions => &["#71"],
            Self::QuickSessions | Self::SessionArchiveVanishedUndo => &["#04"],
            Self::Focus | Self::ComposerSend | Self::Steer | Self::Interrupt | Self::Reconnect => {
                &["#01"]
            }
            Self::PreservedDraft | Self::SiblingIsolation => &["#01", "#04"],
            Self::Board => &["#02"],
            Self::Timeline => &["#03"],
            Self::Activity => &["#05"],
            Self::Settings => &["#49"],
            Self::QuickSettings => &["#06"],
            Self::Projects => &["#07"],
            Self::Team => &["#08"],
            Self::Office => &["#87"],
            Self::Usage => &["#117"],
            Self::TokenUsageDock => &["#16"],
            Self::Intelligent3d => &["#18"],
            Self::IntelligentControls => &["#19"],
            Self::StaleAnswerHold => &["#18", "#19"],
            Self::EditedAnswerHold => &["#18", "#19"],
            Self::Changes => &["#21"],
            Self::Review => &["#22"],
            Self::Script(_) => &[],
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
    meeting_id: Option<String>,
    #[serde(default)]
    meeting_title: Option<String>,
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
    require_assistant_stream_before_interrupt: bool,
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
    expect_rollout: bool,
    #[serde(default)]
    native_composer: bool,
    #[serde(default)]
    steps: Option<Vec<SpecStep>>,
}

#[derive(Debug)]
struct ValidatedJourney {
    origin: preferences::SharedOrigin,
    project_dir: String,
    journey: JourneyKind,
    session_id: Option<String>,
    sibling_session_id: Option<String>,
    meeting_id: Option<String>,
    meeting_title: Option<String>,
    viewport: (u16, u16),
    theme: ThemeKind,
    timeout: Duration,
    prompt: Option<String>,
    steer_prompt: Option<String>,
    preserved_draft: Option<String>,
    wait_for_settle: bool,
    require_running_for_steer: bool,
    require_assistant_stream_before_interrupt: bool,
    expect_transcript_contains: Vec<String>,
    expect_sibling_transcript_contains: Vec<String>,
    expect_sibling_running: Option<bool>,
    expect_intelligent: bool,
    expect_rollout: bool,
    native_composer: bool,
    steps: Vec<StepId>,
    actions: Vec<script::Step>,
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
    let meeting_id = parse_optional_non_blank(spec.meeting_id, "meetingId")?;
    let meeting_title = parse_optional_non_blank(spec.meeting_title, "meetingTitle")?;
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
    let mut actions = Vec::new();
    let supplied = spec.steps.map(|list| {
        list.into_iter()
            .map(|step| match step {
                SpecStep::Named(step) => step,
                SpecStep::Action(action) => {
                    actions.push(*action);
                    StepId::Script(actions.len() - 1)
                }
            })
            .collect::<Vec<_>>()
    });
    let mut steps = match supplied {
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
        meeting_id,
        meeting_title,
        viewport,
        theme: spec.theme.unwrap_or_default(),
        timeout: Duration::from_secs(timeout_secs),
        prompt,
        steer_prompt,
        preserved_draft,
        wait_for_settle: spec.wait_for_settle.unwrap_or(true),
        native_composer: spec.native_composer,
        require_running_for_steer: spec.require_running_for_steer,
        require_assistant_stream_before_interrupt: spec.require_assistant_stream_before_interrupt,
        expect_transcript_contains: spec.expect_transcript_contains,
        expect_sibling_transcript_contains: spec.expect_sibling_transcript_contains,
        expect_sibling_running: spec.expect_sibling_running,
        expect_intelligent: spec.expect_intelligent,
        expect_rollout: spec.expect_rollout,
        steps,
        actions,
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
            "screenIds": if self.status == "passed" && self.error.is_none() { self.id.screen_ids() } else { &[] },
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

fn journey_problem(spec: &ValidatedJourney, steps: &[StepOutcome]) -> Option<String> {
    if steps.is_empty() || steps.len() != spec.steps.len() {
        return Some(format!(
            "Expected {} steps, observed {}",
            spec.steps.len(),
            steps.len()
        ));
    }
    for (expected, actual) in spec.steps.iter().zip(steps) {
        if *expected != actual.id {
            return Some(format!(
                "Expected {}, observed {}",
                expected.as_str(),
                actual.id.as_str()
            ));
        }
        if actual.status != "passed" || actual.error.is_some() {
            return Some(format!(
                "Step {} did not complete successfully ({})",
                actual.id.as_str(),
                actual.status
            ));
        }
    }
    None
}

fn build_result_json(
    spec: &ValidatedJourney,
    backend: Option<&BackendInfo>,
    active_session: Option<&str>,
    steps: &[StepOutcome],
    activation: ActivationGuard,
    error: Option<&str>,
) -> Value {
    let incomplete = journey_problem(spec, steps);
    let error = error.or(incomplete.as_deref());
    let status = if error.is_none() && activation.passed() {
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
        "animations": false,
        "motionAcceptance": false,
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
    capture_step_named(window, cx, output, step.as_str(), step.screen_ids(), theme)
}

fn capture_step_named(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    output: &Path,
    name: &str,
    screen_ids: &'static [&'static str],
    theme: ThemeKind,
) -> Result<(String, String, Value), String> {
    draw_scene(window.into(), cx)?;
    let guard = verify_non_activating(window, cx, name)?;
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
    let png_name = format!("{name}.png");
    let json_name = format!("{name}.json");
    image
        .save(output.join(&png_name))
        .map_err(|error| format!("save {png_name}: {error}"))?;
    let manifest = json!({
        "step": name,
        "screenIds": screen_ids,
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

fn verify_quick_sessions_panel_with_meeting(
    geometry: &BTreeMap<String, [f32; 4]>,
    seeded_session_id: Option<&str>,
    expected_meeting_id: Option<&str>,
) -> Result<Value, String> {
    let visible = |rect: &[f32; 4]| rect[2] > 0. && rect[3] > 0.;
    if !geometry.get("quick-panel-sessions").is_some_and(visible) {
        return Err("expected open quick Sessions panel probe `quick-panel-sessions`".into());
    }
    let session_probe = if let Some(id) = seeded_session_id {
        let probe = format!("quick-session-{id}");
        if !geometry.get(&probe).is_some_and(visible) {
            return Err(format!(
                "expected seeded session row probe `{probe}` in #04 panel"
            ));
        }
        Some(probe)
    } else {
        None
    };
    if let Some(meeting_id) = expected_meeting_id {
        let exact_probe = format!("quick-meeting-{meeting_id}");
        if !geometry.get(&exact_probe).is_some_and(visible) {
            return Err(format!(
                "expected exact meeting history row probe `{exact_probe}` in #04 panel (fallback `quick-meeting-open` is insufficient)"
            ));
        }
        return Ok(json!({
            "panel": "quick-panel-sessions",
            "sessionRowProbe": session_probe,
            "meetingProbe": exact_probe,
            "meetingId": meeting_id,
            "fallbackUsed": false,
        }));
    }
    let meeting_probe = geometry
        .iter()
        .find(|(key, rect)| key.starts_with("quick-meeting-") && visible(rect))
        .map(|(key, _)| key.clone())
        .ok_or_else(|| {
            "expected Meetings section probe (`quick-meeting-*`) in open #04 panel".to_owned()
        })?;
    Ok(json!({
        "panel": "quick-panel-sessions",
        "sessionRowProbe": session_probe,
        "meetingProbe": meeting_probe,
    }))
}

fn verify_opened_meeting_history(
    expected_meeting_id: &str,
    expected_title: Option<&str>,
    view: &crate::meeting::View,
) -> Result<Value, String> {
    if let Some(issue) = view.read_issue.as_deref() {
        return Err(format!("meeting intelligence read failed: {issue}"));
    }
    if view.reading || view.busy {
        return Err(format!(
            "expected opened meeting `{expected_meeting_id}` settled, got reading={} busy={}",
            view.reading, view.busy
        ));
    }
    let selected = view.selected_recent.as_ref().ok_or_else(|| {
        format!("expected opened meeting selected_recent `{expected_meeting_id}`, got None")
    })?;
    if selected.meeting_id != expected_meeting_id {
        return Err(format!(
            "expected opened meeting selected_recent `{expected_meeting_id}`, got `{}`",
            selected.meeting_id
        ));
    }
    if selected.status != "stopped" {
        return Err(format!(
            "expected opened meeting `{expected_meeting_id}` status `stopped`, got `{}`",
            selected.status
        ));
    }
    if let Some(title) = expected_title
        && selected.title != title
    {
        return Err(format!(
            "expected opened meeting `{expected_meeting_id}` title `{title}`, got `{}`",
            selected.title
        ));
    }
    let notes = view.recent_notes.as_ref().ok_or_else(|| {
        format!("expected recent_notes for meeting `{expected_meeting_id}`, got None")
    })?;
    if notes.meeting_id != expected_meeting_id {
        return Err(format!(
            "expected recent_notes meeting_id `{expected_meeting_id}`, got `{}`",
            notes.meeting_id
        ));
    }
    Ok(json!({
        "meetingId": expected_meeting_id,
        "meetingTitle": selected.title,
        "meetingStatus": selected.status,
        "recentNotesMeetingId": notes.meeting_id,
        "reopenedFromRow": true,
        "recentHistoryVerified": true,
    }))
}

fn verify_initial_context_state(
    viewport_width: u16,
    companion_open: bool,
    usage_dock_closed: bool,
    is_context_tab: bool,
    geometry: &BTreeMap<String, [f32; 4]>,
) -> Result<Option<&'static str>, String> {
    if f64::from(viewport_width) < presentation::COMPANION_DOCK_MIN_WIDTH {
        return Ok(None);
    }
    if !companion_open || !usage_dock_closed || !is_context_tab {
        return Err(format!(
            "expected fresh >=780 Focus to open active Context tab (open={companion_open}, usage_dock_closed={usage_dock_closed}, is_context_tab={is_context_tab})"
        ));
    }
    let visible = |rect: &[f32; 4]| rect[2] > 0. && rect[3] > 0.;
    for probe in [
        "companion",
        "companion-tab-content",
        "companion-tab-Context",
    ] {
        if !geometry.get(probe).is_some_and(visible) {
            return Err(format!(
                "expected registered scene probe `{probe}` on fresh >=780 Focus"
            ));
        }
    }
    Ok(Some("companion-tab-Context"))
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

fn snapshot_geometry() -> BTreeMap<String, [f32; 4]> {
    GEOMETRY.with(|geometry| geometry.borrow().clone().unwrap_or_default())
}

fn rect_within_bounds(rect: [f32; 4], container: [f32; 4], pad: f32) -> bool {
    if rect[2] <= 0. || rect[3] <= 0. || container[2] <= 0. || container[3] <= 0. {
        return false;
    }
    rect[0] >= container[0] - 1.
        && rect[0] + rect[2] <= container[0] + container[2] + 1.
        && rect[1] >= container[1] + pad
        && rect[1] + rect[3] <= container[1] + container[3] - pad
}

fn slider_click_point(rect: [f32; 4], fraction: f32) -> Result<[f32; 2], String> {
    if rect[2] <= 0. || rect[3] <= 0. {
        return Err(format!("invalid slider bounds: {rect:?}"));
    }
    if !fraction.is_finite() || !(0. ..=1.).contains(&fraction) {
        return Err(format!("slider fraction out of range: {fraction}"));
    }
    let inner = (rect[2] - 16.).max(0.);
    Ok([rect[0] + 8. + inner * fraction, rect[1] + rect[3] / 2.])
}

fn collect_probe_values(
    geometry: &BTreeMap<String, [f32; 4]>,
    prefix: &str,
) -> BTreeMap<String, String> {
    geometry
        .keys()
        .filter_map(|key| {
            let rest = key.strip_prefix(prefix)?;
            let (name, value) = rest.split_once('=')?;
            Some((name.to_owned(), value.to_owned()))
        })
        .collect()
}

fn block_key_for_control(
    control_probe: &str,
    geometry: &BTreeMap<String, [f32; 4]>,
) -> Result<String, String> {
    let rest = control_probe
        .strip_prefix("slider-")
        .or_else(|| control_probe.strip_prefix("option-"))
        .or_else(|| control_probe.strip_prefix("control-"))
        .or_else(|| control_probe.strip_prefix("rollout-"))
        .ok_or_else(|| format!("unrecognized control probe: {control_probe}"))?;
    geometry
        .keys()
        .filter_map(|key| key.strip_prefix("intelligent-"))
        .filter(|candidate| rest.starts_with(&format!("{candidate}-")))
        .max_by_key(|candidate| candidate.len())
        .map(str::to_owned)
        .ok_or_else(|| format!("no `intelligent-<key>` probe matches `{control_probe}`"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ControlDeltaEvidence {
    block_key: String,
    is_rollout: bool,
    input_changes: Vec<(String, String, String)>,
    readout_changes: Vec<(String, String, String)>,
    after_readouts: BTreeMap<String, String>,
}

fn parse_leading_i64(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    let num: String = trimmed
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '-' || *ch == '.')
        .collect();
    let parsed = num.parse::<f64>().ok()?;
    parsed.is_finite().then_some(parsed.round() as i64)
}

fn parse_rendered_rollout_days(
    geometry: &BTreeMap<String, [f32; 4]>,
    block_key: &str,
) -> Result<(Vec<i64>, Vec<i64>), String> {
    let day_prefix = format!("rollout-day-{block_key}-");
    let mut entries: Vec<(i64, i64, i64)> = Vec::new();
    for key in geometry.keys() {
        let Some(rest) = key.strip_prefix(&day_prefix) else {
            continue;
        };
        let Some((day_str, label)) = rest.split_once('=') else {
            continue;
        };
        let day = day_str
            .parse::<i64>()
            .map_err(|_| format!("invalid rollout day key `{key}`"))?;
        let expected_head = format!("Day {day}: ");
        let body = label
            .strip_prefix(&expected_head)
            .ok_or_else(|| format!("rollout label `{label}` does not match `{expected_head}`"))?;
        let (daily_str, tail) = body
            .split_once(" invitations, ")
            .ok_or_else(|| format!("rollout label `{label}` missing ` invitations, `"))?;
        let total_str = tail
            .strip_suffix(" total")
            .ok_or_else(|| format!("rollout label `{label}` missing ` total` suffix"))?;
        let daily = daily_str
            .parse::<i64>()
            .map_err(|_| format!("invalid daily count in rollout label `{label}`"))?;
        let total = total_str
            .parse::<i64>()
            .map_err(|_| format!("invalid total count in rollout label `{label}`"))?;
        entries.push((day, daily, total));
    }
    if entries.is_empty() {
        return Err(format!(
            "no rendered `rollout-day-{block_key}-<day>=Day <day>: ...` probes found"
        ));
    }
    entries.sort_unstable_by_key(|(day, _, _)| *day);
    let expected_days: Vec<i64> = (1..=entries.len() as i64).collect();
    let actual_days: Vec<i64> = entries.iter().map(|(day, _, _)| *day).collect();
    if actual_days != expected_days {
        return Err(format!(
            "rollout rendered days for `{block_key}` not contiguous: expected {expected_days:?}, got {actual_days:?}"
        ));
    }
    let daily = entries.iter().map(|(_, d, _)| *d).collect();
    let cumulative = entries.iter().map(|(_, _, t)| *t).collect();
    Ok((daily, cumulative))
}

fn verify_control_delta(
    before: &BTreeMap<String, [f32; 4]>,
    after: &BTreeMap<String, [f32; 4]>,
    control_probe: &str,
) -> Result<ControlDeltaEvidence, String> {
    let block_key = block_key_for_control(control_probe, before)?;
    let is_rollout = after.contains_key(&format!("rollout-panel-{block_key}"))
        || before.contains_key(&format!("rollout-panel-{block_key}"));
    let value_prefix = format!("value-{block_key}-");
    let readout_prefix = format!("readout-{block_key}-");
    let before_inputs = collect_probe_values(before, &value_prefix);
    let after_inputs = collect_probe_values(after, &value_prefix);
    let before_readouts = collect_probe_values(before, &readout_prefix);
    let after_readouts = collect_probe_values(after, &readout_prefix);

    let input_changes: Vec<(String, String, String)> = after_inputs
        .iter()
        .filter_map(|(name, after_val)| {
            let before_val = before_inputs.get(name)?;
            (before_val != after_val).then(|| (name.clone(), before_val.clone(), after_val.clone()))
        })
        .collect();
    if input_changes.is_empty() {
        return Err(format!(
            "control click on `{control_probe}` was a no-op: no `value-{block_key}-*` changed"
        ));
    }

    let readout_changes: Vec<(String, String, String)> = after_readouts
        .iter()
        .filter_map(|(name, after_val)| {
            let before_val = before_readouts.get(name)?;
            (before_val != after_val).then(|| (name.clone(), before_val.clone(), after_val.clone()))
        })
        .collect();
    if readout_changes.is_empty() && !is_rollout {
        return Err(format!(
            "control click on `{control_probe}` changed input(s) but no `readout-{block_key}-*` changed"
        ));
    }

    Ok(ControlDeltaEvidence {
        block_key,
        is_rollout,
        input_changes,
        readout_changes,
        after_readouts,
    })
}

fn summary_tokens(summary: &str) -> Vec<&str> {
    summary.split(" · ").map(str::trim).collect()
}

fn parse_timeline_saved_key<'a>(key: &'a str, block_key: &str) -> Option<(u64, &'a str)> {
    let prefix = format!("timeline-saved-{block_key}-");
    let rest = key.strip_prefix(&prefix)?;
    let (number_str, summary) = rest.split_once('=')?;
    if number_str.is_empty() || !number_str.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = number_str.parse::<u64>().ok()?;
    Some((number, summary))
}

fn verify_timeline_live_matches(
    geometry: &BTreeMap<String, [f32; 4]>,
    expected_readouts: &BTreeMap<String, String>,
    block_key: &str,
) -> Result<usize, String> {
    if expected_readouts.is_empty() {
        return Err("Timeline live check requested with no expected readouts".into());
    }
    let live_prefix = format!("timeline-live-{block_key}=");
    let summaries: Vec<&str> = geometry
        .keys()
        .filter_map(|key| key.strip_prefix(&live_prefix))
        .collect();
    if summaries.len() != 1 {
        return Err(format!(
            "Timeline expected exactly 1 `timeline-live-{block_key}=*` probe, found {}",
            summaries.len()
        ));
    }
    let tokens = summary_tokens(summaries[0]);
    let mut matched = 0;
    for (node, expected) in expected_readouts {
        if tokens.contains(&expected.as_str()) {
            matched += 1;
        } else {
            return Err(format!(
                "Timeline live tokens {tokens:?} for `{block_key}` do not contain exact `{node}={expected}`"
            ));
        }
    }
    Ok(matched)
}

fn verify_timeline_saved_matches(
    geometry: &BTreeMap<String, [f32; 4]>,
    expected_readouts: &BTreeMap<String, String>,
    block_key: &str,
    saved_number: u64,
) -> Result<usize, String> {
    if expected_readouts.is_empty() {
        return Err("Timeline saved check requested with no expected readouts".into());
    }
    let summaries: Vec<&str> = geometry
        .keys()
        .filter_map(|key| {
            let (number, summary) = parse_timeline_saved_key(key, block_key)?;
            (number == saved_number).then_some(summary)
        })
        .collect();
    if summaries.len() != 1 {
        return Err(format!(
            "Timeline expected exactly 1 `timeline-saved-{block_key}-{saved_number}=*` probe, found {}",
            summaries.len()
        ));
    }
    let tokens = summary_tokens(summaries[0]);
    let mut matched = 0;
    for (node, expected) in expected_readouts {
        if tokens.contains(&expected.as_str()) {
            matched += 1;
        } else {
            return Err(format!(
                "Timeline saved #{saved_number} tokens {tokens:?} for `{block_key}` do not contain exact `{node}={expected}`"
            ));
        }
    }
    Ok(matched)
}

fn verify_board_readouts_match(
    geometry: &BTreeMap<String, [f32; 4]>,
    expected_readouts: &BTreeMap<String, String>,
    block_key: &str,
) -> Result<usize, String> {
    if expected_readouts.is_empty() {
        return Err("Board check requested with no expected readouts".into());
    }
    let readout_prefix = format!("readout-{block_key}-");
    let shown = collect_probe_values(geometry, &readout_prefix);
    let mut matched = 0;
    for (node, expected) in expected_readouts {
        let actual = shown
            .get(node)
            .ok_or_else(|| format!("Board missing `readout-{block_key}-{node}=*` probe"))?;
        if actual != expected {
            return Err(format!(
                "Board readout `{node}` mismatch: expected `{expected}`, got `{actual}`"
            ));
        }
        matched += 1;
    }
    Ok(matched)
}

fn parse_focus_saved_numbers(
    geometry: &BTreeMap<String, [f32; 4]>,
    block_key: &str,
) -> std::collections::BTreeSet<u64> {
    let prefix = format!("saved-{block_key}-");
    geometry
        .keys()
        .filter_map(|key| {
            let rest = key.strip_prefix(&prefix)?;
            if rest.is_empty() || !rest.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            rest.parse::<u64>().ok()
        })
        .collect()
}

fn require_single_new_saved(
    before: &std::collections::BTreeSet<u64>,
    after: &std::collections::BTreeSet<u64>,
    block_key: &str,
) -> Result<u64, String> {
    let created: Vec<u64> = after.difference(before).copied().collect();
    if created.len() != 1 {
        return Err(format!(
            "Save for `{block_key}` expected exactly 1 new `saved-{block_key}-<n>` entry, found {} ({created:?})",
            created.len()
        ));
    }
    Ok(created[0])
}

fn select_target_control_probe(
    geometry: &BTreeMap<String, [f32; 4]>,
    expect_rollout: bool,
) -> Result<Option<String>, String> {
    let rollout_keys: Vec<&str> = geometry
        .keys()
        .filter_map(|key| key.strip_prefix("rollout-panel-"))
        .collect();
    let visible = |rect: &[f32; 4]| rect[2] > 0. && rect[3] > 0.;

    if !rollout_keys.is_empty() {
        let mut preferred: Vec<&String> = geometry
            .iter()
            .filter(|(key, rect)| {
                visible(rect)
                    && rollout_keys
                        .iter()
                        .any(|rk| key.starts_with(&format!("slider-{rk}-")))
            })
            .map(|(key, _)| key)
            .collect();
        preferred.sort_by_key(|key| {
            let is_people = key.contains("people") || key.contains("audience");
            let is_days = key.contains("day");
            (!is_people, !is_days, key.as_str())
        });
        if let Some(key) = preferred.first() {
            return Ok(Some((*key).clone()));
        }
        if expect_rollout {
            return Err(format!(
                "rollout panel(s) {rollout_keys:?} present but no visible rollout `slider-<key>-*` probe found"
            ));
        }
    } else if expect_rollout {
        return Err("expected rollout panel (`rollout-panel-*`) for #19, found none".into());
    }

    for prefix in ["slider-", "option-", "control-"] {
        if let Some((key, _)) = geometry
            .iter()
            .find(|(key, rect)| key.starts_with(prefix) && visible(rect))
        {
            return Ok(Some(key.clone()));
        }
    }
    Ok(None)
}

fn finalize_expected_controls(
    mut delta: ControlDeltaEvidence,
    after_restore_focus: Option<&BTreeMap<String, [f32; 4]>>,
) -> Option<ControlDeltaEvidence> {
    if let Some(restored) = after_restore_focus {
        delta.after_readouts =
            collect_probe_values(restored, &format!("readout-{}-", delta.block_key));
    }
    (!delta.after_readouts.is_empty()).then_some(delta)
}

struct RoundtripSnapshots<'a> {
    before_save_timeline: &'a BTreeMap<String, [f32; 4]>,
    after_save_timeline: &'a BTreeMap<String, [f32; 4]>,
    after_mutate_focus: &'a BTreeMap<String, [f32; 4]>,
    after_mutate_timeline: &'a BTreeMap<String, [f32; 4]>,
    after_restore_focus: &'a BTreeMap<String, [f32; 4]>,
}

fn verify_save_restore_roundtrip(
    snaps: RoundtripSnapshots<'_>,
    block_key: &str,
    probe_kind: &str,
    expected_saved: &BTreeMap<String, String>,
    expected_mutated: &BTreeMap<String, String>,
) -> Result<u64, String> {
    let before_save_timeline = snaps.before_save_timeline;
    let after_save_timeline = snaps.after_save_timeline;
    let after_mutate_focus = snaps.after_mutate_focus;
    let after_mutate_timeline = snaps.after_mutate_timeline;
    let after_restore_focus = snaps.after_restore_focus;
    if expected_saved.is_empty() || expected_mutated.is_empty() {
        return Err(
            "save/restore verification requires nonempty expected saved and mutated values".into(),
        );
    }
    if expected_saved == expected_mutated {
        return Err(
            "save/restore verification requires mutated live values distinct from saved values"
                .into(),
        );
    }
    let before_numbers: std::collections::BTreeSet<u64> = before_save_timeline
        .keys()
        .filter_map(|key| parse_timeline_saved_key(key, block_key).map(|(n, _)| n))
        .collect();
    let new_numbers: Vec<u64> = after_save_timeline
        .keys()
        .filter_map(|key| parse_timeline_saved_key(key, block_key).map(|(n, _)| n))
        .filter(|number| !before_numbers.contains(number))
        .collect();
    if new_numbers.len() != 1 {
        return Err(format!(
            "Save for `{block_key}` expected exactly 1 new `timeline-saved-{block_key}-<n>` entry, found {}",
            new_numbers.len()
        ));
    }
    let saved_number = new_numbers[0];
    verify_timeline_saved_matches(after_save_timeline, expected_saved, block_key, saved_number)?;

    let prefix = format!("{probe_kind}{block_key}-");
    let mutated_live = collect_probe_values(after_mutate_focus, &prefix);
    for (node, expected) in expected_mutated {
        let actual = mutated_live
            .get(node)
            .ok_or_else(|| format!("after mutate missing `{prefix}{node}=*` probe"))?;
        if actual != expected {
            return Err(format!(
                "after mutate live `{node}` mismatch: expected `{expected}`, got `{actual}`"
            ));
        }
    }
    verify_timeline_saved_matches(
        after_mutate_timeline,
        expected_saved,
        block_key,
        saved_number,
    )?;

    let restored_live = collect_probe_values(after_restore_focus, &prefix);
    for (node, expected) in expected_saved {
        let actual = restored_live
            .get(node)
            .ok_or_else(|| format!("after restore missing `{prefix}{node}=*` probe"))?;
        if actual != expected {
            return Err(format!(
                "after restore live `{node}` mismatch: expected `{expected}`, got `{actual}`"
            ));
        }
    }
    Ok(saved_number)
}

async fn dismiss_overlays(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    window
        .update(cx, |root, window, cx| {
            let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
            if desktop.companion.state.open || desktop.companion.usage_dock.is_some() {
                desktop.handle(Action::Companion(companion::Action::Close), window, cx);
            }
            if desktop.quick_panel.is_some() {
                desktop.quick_panel = None;
                cx.refresh_windows();
            }
            Ok::<_, String>(())
        })
        .map_err(|error| error.to_string())??;
    settle_frames(window, cx, 2).await;
    Ok(())
}

async fn scroll_and_click_probe(
    probe_id: &str,
    viewport: (u16, u16),
    slider_fraction: Option<f32>,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<([f32; 4], [f32; 2]), String> {
    let mut visible_rect = None;
    for _ in 0..4 {
        let found = window
            .update(cx, |root, _, _| {
                let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                super::intelligent::visible(desktop, probe_id)
            })
            .map_err(|error| error.to_string())??;
        if let Some(rect) = found {
            visible_rect = Some(rect);
            break;
        }
        settle_frames(window, cx, 2).await;
    }
    let rect = visible_rect
        .ok_or_else(|| format!("probe `{probe_id}` could not be scrolled into visible bounds"))?;
    let viewport_rect = [0., 0., f32::from(viewport.0), f32::from(viewport.1)];
    if !rect_within_bounds(rect, viewport_rect, 0.) {
        return Err(format!(
            "probe `{probe_id}` bounds {rect:?} lie outside viewport {viewport_rect:?}"
        ));
    }
    if let Some(scroll_rect) = find_probe_exact("transcript-scroll")
        && !rect_within_bounds(rect, scroll_rect, 8.)
    {
        return Err(format!(
            "probe `{probe_id}` bounds {rect:?} lie outside transcript-scroll {scroll_rect:?}"
        ));
    }
    let point = if let Some(fraction) = slider_fraction {
        slider_click_point(rect, fraction)?
    } else {
        [rect[0] + rect[2] / 2., rect[1] + rect[3] / 2.]
    };
    cx.update_window(window.into(), |_, window, cx| {
        click_at(window, cx, point[0], point[1]);
    })
    .map_err(|error| error.to_string())?;
    settle_frames(window, cx, 3).await;
    Ok((rect, point))
}

fn expected_rollout_distribution(people: i64, days: i64) -> Result<Vec<i64>, String> {
    if !(10..=500).contains(&people) || people % 10 != 0 {
        return Err(format!("rollout people {people} outside 10..=500 step 10"));
    }
    if !(1..=14).contains(&days) {
        return Err(format!("rollout days {days} outside 1..=14"));
    }
    let base = people / days;
    let remainder = people % days;
    Ok((0..days)
        .map(|day| if day < remainder { base + 1 } else { base })
        .collect())
}

fn verify_rollout_distribution(
    people: i64,
    days: i64,
    actual_daily: &[i64],
    actual_cumulative: &[i64],
) -> Result<(), String> {
    let expected = expected_rollout_distribution(people, days)?;
    if actual_daily != expected.as_slice() {
        return Err(format!(
            "rollout {people}/{days} daily mismatch: expected {expected:?}, got {actual_daily:?}"
        ));
    }
    let mut expected_cum = Vec::with_capacity(expected.len());
    let mut running = 0i64;
    for count in &expected {
        running += *count;
        expected_cum.push(running);
    }
    if actual_cumulative != expected_cum.as_slice() {
        return Err(format!(
            "rollout {people}/{days} cumulative mismatch: expected {expected_cum:?}, got {actual_cumulative:?}"
        ));
    }
    if actual_cumulative.last().copied() != Some(people) {
        return Err(format!(
            "rollout {people}/{days} final cumulative total mismatch: expected {people}, got {:?}",
            actual_cumulative.last()
        ));
    }
    Ok(())
}

struct SteerTarget<'a> {
    block_key: &'a str,
    input_id: &'a str,
    target: i64,
    bounds: (i64, i64),
    step_size: i64,
}

async fn steer_input_to_value(
    steer: SteerTarget<'_>,
    viewport: (u16, u16),
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    let block_key = steer.block_key;
    let input_id = steer.input_id;
    let target = steer.target;
    let (min, max) = steer.bounds;
    let step_size = steer.step_size;
    let value_prefix = format!("value-{block_key}-");
    for _ in 0..80 {
        let current = collect_probe_values(&snapshot_geometry(), &value_prefix)
            .get(input_id)
            .and_then(|val| parse_leading_i64(val))
            .ok_or_else(|| format!("missing rendered `value-{block_key}-{input_id}=*` probe"))?;
        if current == target {
            return Ok(());
        }
        let delta = (target - current).abs();
        if delta > step_size * 2 && max > min {
            let fraction = ((target - min) as f32 / (max - min) as f32).clamp(0., 1.);
            let slider = format!("slider-{block_key}-{input_id}");
            let _ = scroll_and_click_probe(&slider, viewport, Some(fraction), window, cx).await?;
        } else {
            let direction = if current < target { "more" } else { "less" };
            let btn = format!("{direction}-{block_key}-{input_id}");
            let _ = scroll_and_click_probe(&btn, viewport, None, window, cx).await?;
        }
    }
    Err(format!(
        "failed to steer `{block_key}` input `{input_id}` to {target} within bounded steps"
    ))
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

const EDITED_ANSWER_DRAFT_TEXT: &str = "Hold edited-ref draft 05c.";

fn find_streaming_r1_block(messages: &[crate::ui::Message]) -> Option<(String, String, u32)> {
    messages.iter().rev().find_map(|msg| {
        if msg.from_user || !msg.streaming {
            return None;
        }
        let mut has_r2_or_newer = false;
        let mut r1_block: Option<String> = None;
        for run in crate::view::transcript_blocks(msg, Default::default()) {
            if let crate::view::TranscriptBlock::Text { text, .. } = run {
                let compiled = ycoding_client::atelier::compile(&text);
                for block in compiled.blocks {
                    if block.revision >= 2 {
                        has_r2_or_newer = true;
                    } else if block.revision == 1
                        && block
                            .spec
                            .scene
                            .as_ref()
                            .is_some_and(|scene| !scene.parts.is_empty())
                        && r1_block.is_none()
                    {
                        r1_block = Some(block.id);
                    }
                }
            }
        }
        if has_r2_or_newer {
            return None;
        }
        r1_block.map(|block_id| (msg.id.clone(), block_id, 1))
    })
}

fn find_settled_patched_block(
    messages: &[crate::ui::Message],
    assistant_msg_id: &str,
    block_id: &str,
) -> Option<u32> {
    let msg = messages
        .iter()
        .find(|msg| !msg.from_user && !msg.streaming && msg.id == assistant_msg_id)?;
    crate::view::transcript_blocks(msg, Default::default())
        .into_iter()
        .find_map(|run| {
            let crate::view::TranscriptBlock::Text { text, .. } = run else {
                return None;
            };
            let compiled = ycoding_client::atelier::compile(&text);
            compiled
                .block(block_id)
                .filter(|block| block.revision >= 2)
                .map(|block| block.revision)
        })
}

pub(super) async fn settle_frames(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    frames: usize,
) {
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

pub(super) async fn wait_for_probes(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    deadline: Instant,
    label: &str,
    probe_ids: &[&str],
) -> Result<BTreeMap<String, [f32; 4]>, String> {
    loop {
        window
            .update(cx, |root, window, cx| {
                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                desktop.refresh(window, cx);
                desktop.update_inputs();
                window.refresh();
                Ok::<_, String>(())
            })
            .map_err(|error| error.to_string())??;
        draw_scene(window.into(), cx)?;
        let snapshot = snapshot_geometry();
        if probe_ids.iter().all(|probe_id| {
            snapshot
                .get(*probe_id)
                .is_some_and(|rect| rect[2] > 0. && rect[3] > 0.)
        }) {
            return Ok(snapshot);
        }
        if Instant::now() >= deadline {
            let missing = probe_ids
                .iter()
                .copied()
                .filter(|probe_id| {
                    !snapshot
                        .get(*probe_id)
                        .is_some_and(|rect| rect[2] > 0. && rect[3] > 0.)
                })
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "timed out waiting for {label} (missing: {missing})"
            ));
        }
        cx.background_executor().timer(POLL_INTERVAL).await;
    }
}

async fn wait_unclipped_quick_control(
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
    deadline: Instant,
    label: &str,
    probe: &str,
) -> Result<[f32; 4], String> {
    let frame = wait_for_probes(
        window,
        cx,
        deadline,
        label,
        &["quick-panel-sessions", probe],
    )
    .await?;
    let panel_rect = frame
        .get("quick-panel-sessions")
        .copied()
        .ok_or_else(|| "missing `quick-panel-sessions` in drawn frame".to_owned())?;
    let rect = frame
        .get(probe)
        .copied()
        .ok_or_else(|| format!("missing `{probe}` in drawn frame"))?;
    let viewport = window
        .update(cx, |_, window, _| {
            let vp = window.viewport_size();
            Ok::<_, String>([f32::from(vp.width), f32::from(vp.height)])
        })
        .map_err(|error| error.to_string())??;
    if !rect_within_bounds(rect, panel_rect, 0.)
        || !rect_within_bounds(rect, [0., 0., viewport[0], viewport[1]], 0.)
    {
        return Err(format!(
            "{label} `{probe}` is clipped (rect={rect:?}, panel={panel_rect:?}, viewport={viewport:?})"
        ));
    }
    Ok(rect)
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

#[derive(Clone, Debug, Eq, PartialEq)]
struct PartialSnapshot {
    session_id: String,
    message_id: String,
    text: String,
}

fn composer_action_label(action: crate::view::ComposerAction) -> &'static str {
    match action {
        crate::view::ComposerAction::Send => "send",
        crate::view::ComposerAction::Stop => "stop",
    }
}

fn text_digest(text: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn latest_nonempty_assistant_message(
    state: &State,
    session_id: Option<&str>,
    require_streaming: bool,
) -> Option<PartialSnapshot> {
    let selected = state.chat.selected_session.as_deref()?;
    if selected.is_empty() || session_id.is_some_and(|id| selected != id) {
        return None;
    }
    let Read::Ready(messages) = &state.chat.transcript else {
        return None;
    };
    let message = messages.value.iter().rev().find(|message| {
        !message.from_user
            && (!require_streaming || message.streaming)
            && !message.text.trim().is_empty()
    })?;
    Some(PartialSnapshot {
        session_id: selected.to_owned(),
        message_id: message.id.clone(),
        text: message.text.clone(),
    })
}

fn partial_retained_matches(state: &State, expected: &PartialSnapshot, exact: bool) -> bool {
    if state.chat.selected_session.as_deref() != Some(expected.session_id.as_str()) {
        return false;
    }
    let Read::Ready(messages) = &state.chat.transcript else {
        return false;
    };
    let Some(message) = messages
        .value
        .iter()
        .find(|message| message.id == expected.message_id && !message.from_user)
    else {
        return false;
    };
    if message.text.trim().is_empty() {
        return false;
    }
    if exact {
        !message.streaming && message.text == expected.text
    } else {
        message.text.starts_with(expected.text.as_str())
    }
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

struct StepState<'a> {
    backend: &'a mut BackendInfo,
    active_session: &'a mut Option<String>,
    retained_partial: &'a mut Option<PartialSnapshot>,
    expected_controls: &'a mut Option<ControlDeltaEvidence>,
    first_use_focus_eligible: &'a mut bool,
}

async fn run_step(
    step: StepId,
    ctx: &RunContext<'_>,
    state: StepState<'_>,
    window: gpui::WindowHandle<Root>,
    cx: &mut gpui::AsyncApp,
) -> StepOutcome {
    let spec = ctx.spec;
    let output = ctx.output;
    let deadline = ctx.deadline;
    let backend = state.backend;
    let active_session = state.active_session;
    let retained_partial = state.retained_partial;
    let expected_controls = state.expected_controls;
    let first_use_focus_eligible = state.first_use_focus_eligible;
    let started = Instant::now();
    let result: Result<(&'static str, Value, CapturePlan), String> = async {
        match step {
            StepId::Script(index) => {
                let action = spec.actions.get(index).ok_or("missing script step")?;
                let named = format!("{action:?}");
                let (action, window) = script::resolve(action, window, cx, deadline).await?;
                let context = script::Context {
                    origin: spec.origin.url(),
                    project_dir: &spec.project_dir,
                    output,
                    deadline,
                };
                let (mut evidence, picture) = script::run(action, &context, window, cx).await?;
                evidence["step"] = json!(named);
                if matches!(action, script::Step::Reconnect) {
                    *backend = wait_for_connection(window, cx, deadline).await?;
                }
                verify_non_activating(window, cx, "script")?;
                let capture = match picture {
                    Some(name) => {
                        let (png, geometry, info) =
                            capture_step_named(window, cx, output, &name, &[], spec.theme)?;
                        CapturePlan::Captured(png, geometry, info)
                    }
                    None => CapturePlan::None,
                };
                Ok(("passed", evidence, capture))
            }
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
            StepId::QuickSessions => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.open_screen_destination(4, window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "Quick Sessions panel (#04) open",
                    |desktop, _, _| {
                        Ok(desktop.quick_panel
                            == Some(super::shell::quick_panel::Kind::Sessions))
                    },
                )
                .await?;
                if let Some(expected_id) = spec.meeting_id.as_deref() {
                    wait_until(
                        window,
                        cx,
                        deadline,
                        "Seeded meeting history row loaded in #04 panel",
                        |desktop, _, _| {
                            let history = &desktop.state.meeting;
                            Ok(history.current(desktop.state.connection.revision())
                                && history
                                    .recents
                                    .iter()
                                    .any(|item| item.meeting_id == expected_id))
                        },
                    )
                    .await?;
                }
                settle_frames(window, cx, 3).await;
                let geo = snapshot_geometry();
                let mut observed = verify_quick_sessions_panel_with_meeting(
                    &geo,
                    active_session.as_deref(),
                    spec.meeting_id.as_deref(),
                )?;
                if let Some(expected_id) = spec.meeting_id.as_deref() {
                    let row_probe = format!("quick-meeting-{expected_id}");
                    let panel_frame = wait_for_probes(
                        window,
                        cx,
                        deadline,
                        &format!("visible meeting history row `{row_probe}` in #04 panel"),
                        &["quick-panel-sessions", row_probe.as_str()],
                    )
                    .await?;
                    let panel_rect = panel_frame
                        .get("quick-panel-sessions")
                        .copied()
                        .ok_or_else(|| "missing `quick-panel-sessions` in drawn frame".to_owned())?;
                    let row_rect = panel_frame
                        .get(&row_probe)
                        .copied()
                        .ok_or_else(|| format!("missing `{row_probe}` in drawn frame"))?;
                    let main_viewport = window
                        .update(cx, |_, window, _| {
                            let vp = window.viewport_size();
                            Ok::<_, String>([f32::from(vp.width), f32::from(vp.height)])
                        })
                        .map_err(|error| error.to_string())??;
                    if !rect_within_bounds(row_rect, panel_rect, 0.)
                        || !rect_within_bounds(
                            row_rect,
                            [0., 0., main_viewport[0], main_viewport[1]],
                            0.,
                        )
                    {
                        return Err(format!(
                            "meeting row `{row_probe}` is clipped (row={row_rect:?}, panel={panel_rect:?}, viewport={main_viewport:?})"
                        ));
                    }
                    let (panel_png, panel_geo, panel_capture) =
                        capture_step(window, cx, output, StepId::QuickSessions, spec.theme)?;
                    cx.update_window(window.into(), |_, window, cx| {
                        click_at(
                            window,
                            cx,
                            row_rect[0] + row_rect[2] / 2.,
                            row_rect[1] + row_rect[3] / 2.,
                        );
                    })
                    .map_err(|error| error.to_string())?;
                    wait_until(
                        window,
                        cx,
                        deadline,
                        "Meeting window routed from clicked quick-meeting row",
                        |desktop, window, _| {
                            Ok(desktop
                                .meeting_window
                                .is_some_and(|handle| {
                                    gpui::AnyWindowHandle::from(handle) != window.window_handle()
                                }))
                        },
                    )
                    .await?;
                    let meeting_window = window
                        .update(cx, |root, window, _| {
                            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                            let handle = desktop
                                .meeting_window
                                .ok_or_else(|| "reopened Meeting window handle missing".to_owned())?;
                            if gpui::AnyWindowHandle::from(handle) == window.window_handle() {
                                return Err(
                                    "reopened Meeting window did not route to a separate window"
                                        .to_owned(),
                                );
                            }
                            Ok::<_, String>(handle)
                        })
                        .map_err(|error| error.to_string())??;
                    let ref_size = size(
                        px(f32::from(spec.viewport.0)),
                        px(f32::from(spec.viewport.1)),
                    );
                    meeting_window
                        .update(cx, |_, window, _| {
                            window.resize(ref_size);
                            Ok::<_, String>(())
                        })
                        .map_err(|error| error.to_string())??;
                    wait_until(
                        meeting_window,
                        cx,
                        deadline,
                        "Reopened meeting history settled (selected_recent + recent_notes)",
                        |desktop, _, _| {
                            let view = &desktop.state.meeting;
                            if let Some(issue) = view.read_issue.as_deref() {
                                return Err(format!("meeting intelligence read failed: {issue}"));
                            }
                            let selected_ok = view
                                .selected_recent
                                .as_ref()
                                .is_some_and(|item| item.meeting_id == expected_id);
                            let notes_ok = view
                                .recent_notes
                                .as_ref()
                                .is_some_and(|notes| notes.meeting_id == expected_id);
                            Ok(selected_ok && notes_ok && !view.reading && !view.busy)
                        },
                    )
                    .await?;
                    let history_check = meeting_window
                        .update(cx, |root, _, _| {
                            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                            let expected_title = spec
                                .meeting_title
                                .as_deref()
                                .ok_or("meetingTitle required for exact title verification")?;
                            verify_opened_meeting_history(
                                expected_id,
                                Some(expected_title),
                                &desktop.state.meeting,
                            )
                        })
                        .map_err(|error| error.to_string())??;
                    let recap_frame = wait_for_probes(
                        meeting_window,
                        cx,
                        deadline,
                        "Reopened meeting recap probes",
                        &[
                            "meeting-recap-summary",
                            "meeting-recap-tab-transcript",
                            "meeting-recap-tab-bookmarks",
                        ],
                    )
                    .await?;
                    for forbidden in [
                        "meeting-recap-quiet",
                        "meeting-recap-interrupted",
                        "meeting-open-recap",
                    ] {
                        if recap_frame
                            .get(forbidden)
                            .is_some_and(|rect| rect[2] > 0. && rect[3] > 0.)
                        {
                            return Err(format!(
                                "Reopened meeting recap check failed: forbidden `{forbidden}` mounted"
                            ));
                        }
                    }
                    let actual_vp = meeting_window
                        .update(cx, |_, window, _| {
                            let vp = window.viewport_size();
                            Ok::<_, String>([f32::from(vp.width), f32::from(vp.height)])
                        })
                        .map_err(|error| error.to_string())??;
                    let expected_vp = [f32::from(spec.viewport.0), f32::from(spec.viewport.1)];
                    if (actual_vp[0] - expected_vp[0]).abs() > 0.5
                        || (actual_vp[1] - expected_vp[1]).abs() > 0.5
                    {
                        return Err(format!(
                            "reopened Meeting window viewport {actual_vp:?} != reference {expected_vp:?}"
                        ));
                    }
                    let (reopened_png, reopened_geo, reopened_capture) = capture_step_named(
                        meeting_window,
                        cx,
                        output,
                        "quick-sessions-reopened",
                        &["#27"],
                        spec.theme,
                    )?;
                    if let (Some(dst), Some(src)) =
                        (observed.as_object_mut(), history_check.as_object())
                    {
                        for (key, value) in src {
                            dst.insert(key.clone(), value.clone());
                        }
                        dst.insert("clickedProbe".into(), json!(row_probe));
                        dst.insert("routedToMeetingWindow".into(), json!(true));
                        dst.insert("recapProbesVerified".into(), json!(true));
                        dst.insert("referenceViewport".into(), json!(expected_vp));
                        dst.insert("reopenedScreenshot".into(), json!(reopened_png));
                        dst.insert("reopenedGeometryJson".into(), json!(reopened_geo));
                        dst.insert("reopenedScreenIds".into(), json!(["#27"]));
                        dst.insert("reopenedCapture".into(), reopened_capture);
                    }
                    return Ok((
                        "passed",
                        observed,
                        CapturePlan::Captured(panel_png, panel_geo, panel_capture),
                    ));
                }
                Ok(("passed", observed, CapturePlan::After))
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
                settle_frames(window, cx, 2).await;
                let initial_context_probe = if *first_use_focus_eligible {
                    *first_use_focus_eligible = false;
                    let (open, usage_dock_closed, is_context_tab) = window
                        .update(cx, |root, _, _| {
                            let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                            Ok::<_, String>((
                                desktop.companion.state.open,
                                desktop.companion.usage_dock.is_none(),
                                desktop.companion.state.tab == model::Tab::Context,
                            ))
                        })
                        .map_err(|error| error.to_string())??;
                    let geo = snapshot_geometry();
                    verify_initial_context_state(
                        spec.viewport.0,
                        open,
                        usage_dock_closed,
                        is_context_tab,
                        &geo,
                    )?
                } else {
                    None
                };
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
                        "initialContextProbe": initial_context_probe,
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
                let (sid, after_count, composer_cleared, running_after_send, action_after_send) =
                    window
                        .update(cx, |root, _, _| {
                            let desktop = root.0.as_ref()?;
                            let count = match &desktop.state.chat.transcript {
                                Read::Ready(messages) => messages.value.len(),
                                _ => 0,
                            };
                            let cleared = desktop.draft.text().is_empty()
                                && desktop.composer.text().is_empty();
                            let running = session_is_running(
                                &desktop.state,
                                desktop.state.chat.selected_session.as_deref(),
                            );
                            let action =
                                composer_action_label(desktop.draft.action(&desktop.state));
                            Some((
                                desktop.state.chat.selected_session.clone(),
                                count,
                                cleared,
                                running,
                                action,
                            ))
                        })
                        .map_err(|error| error.to_string())?
                        .unwrap_or((None, before_count, false, false, "send"));
                if !spec.wait_for_settle && !composer_cleared {
                    return Err("composer did not clear after send".into());
                }
                if sid.is_some() {
                    *active_session = sid;
                }
                Ok((
                    "passed",
                    json!({
                        "messagesBefore": before_count,
                        "messagesAfter": after_count,
                        "waitedForSettle": spec.wait_for_settle,
                        "composerCleared": composer_cleared,
                        "runningAfterSend": running_after_send,
                        "composerActionAfterSend": action_after_send,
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
                let (
                    was_running,
                    before_count,
                    before_pending,
                    empty_action_before,
                    steer_action,
                ) = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        let running =
                            session_is_running(&desktop.state, active_session.as_deref());
                        let empty_before = desktop.draft.action(&desktop.state);
                        if running
                            && desktop.draft.text().trim().is_empty()
                            && empty_before != crate::view::ComposerAction::Stop
                        {
                            return Err(
                                "empty composer action did not report Stop while session was running before steer"
                                    .into(),
                            );
                        }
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
                        let steer_action = desktop.draft.action(&desktop.state);
                        if steer_action != crate::view::ComposerAction::Send {
                            return Err(
                                "composer action did not enter Send mode for steer input".into(),
                            );
                        }
                        desktop.handle(Action::Compose, window, cx);
                        Ok::<_, String>((
                            running,
                            count,
                            pending,
                            composer_action_label(empty_before),
                            composer_action_label(steer_action),
                        ))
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
                    empty_action_after,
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
                            composer_action_label(desktop.draft.action(&desktop.state)),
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
                        "emptyComposerActionBeforeSteer": empty_action_before,
                        "steerComposerAction": steer_action,
                        "emptyComposerActionAfterSteer": empty_action_after,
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
                if spec.require_assistant_stream_before_interrupt {
                    wait_until(
                        window,
                        cx,
                        deadline,
                        "nonempty assistant stream before interrupt",
                        |desktop, _, _| {
                            Ok(session_is_running(&desktop.state, target.as_deref())
                                && latest_nonempty_assistant_message(
                                    &desktop.state,
                                    target.as_deref(),
                                    true,
                                )
                                .is_some())
                        },
                    )
                    .await?;
                }
                let (
                    control,
                    draft_before,
                    empty_action_before,
                    pre_interrupt_partial,
                    stream_was_active,
                ) = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        let draft_before = desktop.draft.text().to_owned();
                        let empty_action = desktop.draft.action(&desktop.state);
                        let streaming_partial = latest_nonempty_assistant_message(
                            &desktop.state,
                            target.as_deref(),
                            true,
                        );
                        let stream_active = streaming_partial.is_some();
                        let partial = streaming_partial.or_else(|| {
                            latest_nonempty_assistant_message(
                                &desktop.state,
                                target.as_deref(),
                                false,
                            )
                        });
                        if spec.require_assistant_stream_before_interrupt && !stream_active {
                            return Err(
                                "expected nonempty streaming assistant message before interrupt"
                                    .into(),
                            );
                        }
                        if draft_before.trim().is_empty()
                            && empty_action != crate::view::ComposerAction::Stop
                        {
                            return Err(
                                "empty composer action did not report Stop while session was running before interrupt"
                                    .into(),
                            );
                        }
                        let control = if draft_before.trim().is_empty() {
                            desktop.handle(Action::Compose, window, cx);
                            "composer-stop"
                        } else {
                            desktop.handle(Action::InterruptSession, window, cx);
                            "interrupt-session"
                        };
                        Ok::<_, String>((
                            control,
                            draft_before,
                            composer_action_label(empty_action),
                            partial,
                            stream_active,
                        ))
                    })
                    .map_err(|error| error.to_string())??;
                let settled_watch = pre_interrupt_partial.clone();
                wait_until(
                    window,
                    cx,
                    deadline,
                    "running session to stop after interrupt",
                    |desktop, _, _| {
                        if session_is_running(&desktop.state, target.as_deref()) {
                            return Ok(false);
                        }
                        let Some(expected) = settled_watch.as_ref() else {
                            return Ok(true);
                        };
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return Ok(false);
                        };
                        Ok(messages
                            .value
                            .iter()
                            .find(|message| {
                                message.id == expected.message_id && !message.from_user
                            })
                            .is_some_and(|message| !message.streaming))
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;
                let (draft_preserved, settled_partial, partial_retained) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let draft_ok = desktop.draft.text() == draft_before;
                        let Some(pre) = pre_interrupt_partial.as_ref() else {
                            return Ok::<_, String>((draft_ok, None, None));
                        };
                        let retained = partial_retained_matches(&desktop.state, pre, false);
                        let settled = if let Read::Ready(messages) = &desktop.state.chat.transcript
                        {
                            messages
                                .value
                                .iter()
                                .find(|message| {
                                    message.id == pre.message_id
                                        && !message.from_user
                                        && !message.streaming
                                        && !message.text.trim().is_empty()
                                })
                                .map(|message| PartialSnapshot {
                                    session_id: pre.session_id.clone(),
                                    message_id: message.id.clone(),
                                    text: message.text.clone(),
                                })
                        } else {
                            None
                        };
                        Ok::<_, String>((draft_ok, settled, Some(retained)))
                    })
                    .map_err(|error| error.to_string())??;
                if !draft_preserved {
                    return Err("interrupt modified existing composer draft".into());
                }
                if partial_retained == Some(false) {
                    return Err(
                        "assistant partial output was not retained after interrupt".into(),
                    );
                }
                if spec.require_assistant_stream_before_interrupt && settled_partial.is_none() {
                    return Err(
                        "settled nonempty assistant partial missing after interrupt".into(),
                    );
                }
                let partial_before_chars = pre_interrupt_partial
                    .as_ref()
                    .map(|partial| partial.text.chars().count());
                let partial_after_chars = settled_partial
                    .as_ref()
                    .map(|partial| partial.text.chars().count());
                let partial_after_digest = settled_partial
                    .as_ref()
                    .map(|partial| text_digest(&partial.text));
                let partial_message_id = settled_partial
                    .as_ref()
                    .or(pre_interrupt_partial.as_ref())
                    .map(|partial| partial.message_id.clone());
                if settled_partial.is_some() {
                    *retained_partial = settled_partial;
                }
                verify_non_activating(window, cx, "interrupt")?;
                Ok((
                    "passed",
                    json!({
                        "control": control,
                        "emptyComposerActionBeforeInterrupt": empty_action_before,
                        "runningBefore": true,
                        "runningAfter": false,
                        "draftPreserved": true,
                        "assistantStreamBeforeInterrupt": stream_was_active,
                        "assistantMessageId": partial_message_id,
                        "partialCharsBeforeInterrupt": partial_before_chars,
                        "partialCharsAfterInterrupt": partial_after_chars,
                        "partialDigestAfterInterrupt": partial_after_digest,
                        "partialRetainedAfterInterrupt": partial_retained,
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
                let expected_partial = retained_partial.clone();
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
                                )
                                && expected_partial.as_ref().is_none_or(|expected| {
                                    partial_retained_matches(&desktop.state, expected, true)
                                }))
                        },
                    )
                    .await?;
                }
                settle_frames(window, cx, 2).await;
                let (draft_preserved, partial_retained, reconnect_digest) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let draft_ok = before_draft.is_empty()
                            || (desktop.draft.text() == before_draft
                                && desktop.composer.text() == before_draft);
                        let Some(expected) = expected_partial.as_ref() else {
                            return Ok::<_, String>((draft_ok, None, None));
                        };
                        let matches = partial_retained_matches(&desktop.state, expected, true);
                        let digest = if let Read::Ready(messages) = &desktop.state.chat.transcript
                        {
                            messages
                                .value
                                .iter()
                                .find(|message| {
                                    message.id == expected.message_id && !message.from_user
                                })
                                .map(|message| text_digest(&message.text))
                        } else {
                            None
                        };
                        Ok::<_, String>((draft_ok, Some(matches), digest))
                    })
                    .map_err(|error| error.to_string())??;
                if !draft_preserved {
                    return Err("composer draft was lost across reconnect".into());
                }
                if partial_retained == Some(false) {
                    return Err(
                        "assistant partial output was not retained identically across reconnect"
                            .into(),
                    );
                }
                let expected_digest = expected_partial
                    .as_ref()
                    .map(|partial| text_digest(&partial.text));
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
                        "partialRetainedAfterReconnect": partial_retained,
                        "partialMessageId": expected_partial.as_ref().map(|p| p.message_id.clone()),
                        "partialCharsAfterReconnect": expected_partial.as_ref().map(|p| p.text.chars().count()),
                        "partialDigestAfterReconnect": reconnect_digest,
                        "partialDigestMatches": expected_digest.as_ref().map(|expected| reconnect_digest.as_ref() == Some(expected)),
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
                let matched_live_readouts = if let Some(expected) = expected_controls.as_ref() {
                    Some(verify_board_readouts_match(
                        &snapshot_geometry(),
                        &expected.after_readouts,
                        &expected.block_key,
                    )?)
                } else {
                    None
                };
                Ok((
                    "passed",
                    json!({
                        "atelierView": "Board",
                        "matchedLiveReadouts": matched_live_readouts,
                    }),
                    CapturePlan::After,
                ))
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
                let matched_live_readouts = if let Some(expected) = expected_controls.as_ref() {
                    Some(verify_timeline_live_matches(
                        &snapshot_geometry(),
                        &expected.after_readouts,
                        &expected.block_key,
                    )?)
                } else {
                    None
                };
                Ok((
                    "passed",
                    json!({
                        "atelierView": "Timeline",
                        "matchedLiveReadouts": matched_live_readouts,
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::Activity => {
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        if desktop.companion.usage_dock.is_some() {
                            desktop.companion.usage_dock = None;
                            cx.refresh_windows();
                        }
                        if desktop.quick_panel.is_some() {
                            desktop.quick_panel = None;
                            cx.refresh_windows();
                        }
                        if desktop.state.page != Page::Chat {
                            desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        }
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 2).await;
                let focus_rect = find_probe_exact("atelier-view-Focus").ok_or_else(|| {
                    "expected live public control probe `atelier-view-Focus` before opening Activity"
                        .to_owned()
                })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(
                        window,
                        cx,
                        focus_rect[0] + focus_rect[2] / 2.,
                        focus_rect[1] + focus_rect[3] / 2.,
                    );
                })
                .map_err(|error| error.to_string())?;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "Focus backdrop active before Activity",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Chat
                            && desktop.atelier_view == AtelierView::Focus)
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;
                if find_probe_exact("companion-tab-Activity").is_none() {
                    let bell_rect = find_probe_exact("atelier-bell").ok_or_else(|| {
                        "expected live public control probe `atelier-bell` to open companion inspector"
                            .to_owned()
                    })?;
                    cx.update_window(window.into(), |_, window, cx| {
                        click_at(
                            window,
                            cx,
                            bell_rect[0] + bell_rect[2] / 2.,
                            bell_rect[1] + bell_rect[3] / 2.,
                        );
                    })
                    .map_err(|error| error.to_string())?;
                    wait_until(
                        window,
                        cx,
                        deadline,
                        "companion-tab-Activity visible after opening inspector",
                        |_, _, _| Ok(find_probe_exact("companion-tab-Activity").is_some()),
                    )
                    .await?;
                }
                let activity_tab = find_probe_exact("companion-tab-Activity").ok_or_else(|| {
                    "expected live public control probe `companion-tab-Activity` in companion tabs"
                        .to_owned()
                })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(
                        window,
                        cx,
                        activity_tab[0] + activity_tab[2] / 2.,
                        activity_tab[1] + activity_tab[3] / 2.,
                    );
                })
                .map_err(|error| error.to_string())?;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "Activity companion tab open over Focus backdrop",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Chat
                            && desktop.atelier_view == AtelierView::Focus
                            && desktop.quick_panel.is_none()
                            && desktop.companion.usage_dock.is_none()
                            && desktop.companion.state.open
                            && desktop.companion.state.tab == model::Tab::Activity)
                    },
                )
                .await?;
                let session_id = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        Ok::<_, String>(
                            desktop
                                .state
                                .chat
                                .session
                                .as_ref()
                                .map(|session| session.id.clone()),
                        )
                    })
                    .map_err(|error| error.to_string())??;
                if let Some(expected) = spec.session_id.as_deref()
                    && session_id.as_deref() != Some(expected)
                {
                    return Err(format!(
                        "Activity expected session `{expected}`, found `{}`",
                        session_id.as_deref().unwrap_or("<none>")
                    ));
                }
                let has_session = session_id.is_some();
                let required_probes: &[&str] = if has_session {
                    &[
                        "companion-tab-Activity",
                        "companion-activity-heading",
                        "companion-tab-content",
                        "activity-recent",
                        "activity-background",
                    ]
                } else {
                    &[
                        "companion-tab-Activity",
                        "companion-tab-content",
                        "companion-activity-empty",
                    ]
                };
                let frame_geometry = wait_for_probes(
                    window,
                    cx,
                    deadline,
                    if has_session {
                        "Activity active-session probes"
                    } else {
                        "Activity empty-state probes"
                    },
                    required_probes,
                )
                .await?;
                if frame_geometry
                    .get("empty-timeline-view")
                    .is_some_and(|rect| rect[2] > 0. && rect[3] > 0.)
                {
                    return Err(
                        "Activity backdrop identity check failed: `empty-timeline-view` still mounted"
                            .into(),
                    );
                }
                Ok((
                    "passed",
                    json!({
                        "companionTab": "Activity",
                        "atelierView": "Focus",
                        "hasSession": has_session,
                        "emptyStateVerified": !has_session,
                        "emptyStateText": (!has_session).then_some(model::Tab::Activity.new_chat_text()),
                        "probeIdentityVerified": true,
                        "timelineBackdropAbsent": true,
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::Settings => {
                dismiss_overlays(window, cx).await?;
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
            StepId::QuickSettings => {
                dismiss_overlays(window, cx).await?;
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        if desktop.state.page != Page::Chat {
                            desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        }
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 2).await;
                if let Some(focus_rect) = find_probe_exact("atelier-view-Focus") {
                    cx.update_window(window.into(), |_, window, cx| {
                        click_at(
                            window,
                            cx,
                            focus_rect[0] + focus_rect[2] / 2.,
                            focus_rect[1] + focus_rect[3] / 2.,
                        );
                    })
                    .map_err(|error| error.to_string())?;
                    settle_frames(window, cx, 2).await;
                }
                let trigger = find_probe_exact("top-settings").ok_or_else(|| {
                    "expected live public control probe `top-settings` (screen_id=6) in main header"
                        .to_owned()
                })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(
                        window,
                        cx,
                        trigger[0] + trigger[2] / 2.,
                        trigger[1] + trigger[3] / 2.,
                    );
                })
                .map_err(|error| error.to_string())?;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "#06 Quick settings panel open over Focus",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Chat
                            && desktop.atelier_view == AtelierView::Focus
                            && desktop.quick_panel
                                == Some(crate::gpui_host::shell::quick_panel::Kind::Settings))
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;
                for required in [
                    "quick-panel-settings",
                    "quick-all-settings",
                    "quick-switch-autonomy",
                    "quick-switch-sandbox",
                ] {
                    if find_probe_exact(required).is_none() {
                        return Err(format!(
                            "#06 QuickSettings probe identity check failed: missing `{required}`"
                        ));
                    }
                }
                for forbidden in ["settings-index", "settings-appearance"] {
                    if find_probe_exact(forbidden).is_some() {
                        return Err(format!(
                            "#06 QuickSettings surface isolation failed: full-page #49 probe `{forbidden}` is mounted"
                        ));
                    }
                }
                Ok((
                    "passed",
                    json!({
                        "surface": "quick-panel-settings",
                        "atelierView": "Focus",
                        "probeIdentityVerified": true,
                        "fullSettingsAbsent": true,
                    }),
                    CapturePlan::After,
                ))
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
                        desktop.handle(Action::OpenScreen(8), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(window, cx, deadline, "Team page ready", |desktop, _, _| {
                    if desktop.state.page == Page::Team && matches!(desktop.state.team, Read::Failed(_)) {
                        return Err("Team read failed".into());
                    }
                    Ok(!desktop.office_store.is_rendering() && crate::team::current(&desktop.state).is_some())
                })
                .await?;
                settle_frames(window, cx, 2).await;
                wait_for_probes(window, cx, deadline, "Team tree", &["team-lead-open"]).await?;
                Ok(("passed", json!({ "page": "Team", "view": "tree", "probe": "team-lead-open" }), CapturePlan::After))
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
                dismiss_overlays(window, cx).await?;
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
            StepId::TokenUsageDock => {
                dismiss_overlays(window, cx).await?;
                window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        if desktop.state.page != Page::Chat {
                            desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        }
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 2).await;
                if let Some(focus_rect) = find_probe_exact("atelier-view-Focus") {
                    cx.update_window(window.into(), |_, window, cx| {
                        click_at(
                            window,
                            cx,
                            focus_rect[0] + focus_rect[2] / 2.,
                            focus_rect[1] + focus_rect[3] / 2.,
                        );
                    })
                    .map_err(|error| error.to_string())?;
                    settle_frames(window, cx, 2).await;
                }
                let trigger = find_probe_exact("ops-nav-usage").ok_or_else(|| {
                    "expected live public control probe `ops-nav-usage` (screen_id=16) in ops nav"
                        .to_owned()
                })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(
                        window,
                        cx,
                        trigger[0] + trigger[2] / 2.,
                        trigger[1] + trigger[3] / 2.,
                    );
                })
                .map_err(|error| error.to_string())?;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "#16 Token usage dock open over Focus",
                    |desktop, _, _| {
                        Ok(desktop.state.page == Page::Chat
                            && desktop.atelier_view == AtelierView::Focus
                            && desktop.companion.state.open
                            && desktop.companion.usage_dock.is_some()
                            && !matches!(desktop.state.usage, Read::Loading))
                    },
                )
                .await?;
                settle_frames(window, cx, 2).await;
                for required in [
                    "usage-dock-range-7d",
                    "usage-dock-range-4w",
                    "usage-dock-metric-tokens",
                    "usage-dock-metric-cost",
                    "usage-dock-all-reports",
                    "usage-dock-context-link",
                ] {
                    if find_probe_exact(required).is_none() {
                        return Err(format!(
                            "#16 TokenUsageDock probe identity check failed: missing `{required}`"
                        ));
                    }
                }
                if find_probe_exact("usage-Overview").is_some() {
                    return Err(
                        "#16 TokenUsageDock surface isolation failed: full-page #117 probe `usage-Overview` is mounted"
                            .into(),
                    );
                }
                Ok((
                    "passed",
                    json!({
                        "surface": "usage-dock",
                        "atelierView": "Focus",
                        "probeIdentityVerified": true,
                        "fullUsagePageAbsent": true,
                    }),
                    CapturePlan::After,
                ))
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
                let initial_geo = snapshot_geometry();
                let expect_rollout = spec.expect_rollout;
                if let Some(probe_id) = select_target_control_probe(&initial_geo, expect_rollout)? {
                    let block_key = block_key_for_control(&probe_id, &initial_geo)?;
                    let is_rollout_block =
                        initial_geo.contains_key(&format!("rollout-panel-{block_key}"));
                    if is_rollout_block && !probe_id.starts_with("slider-") {
                        return Err(format!(
                            "rollout block `{block_key}` requires a `slider-` control probe, selected `{probe_id}`"
                        ));
                    }
                    let save_probe = format!("save-{block_key}");
                    let had_save = initial_geo.contains_key(&save_probe);
                    if is_rollout_block && !had_save {
                        return Err(format!(
                            "rollout block `{block_key}` missing expected `{save_probe}` probe for #19 save/restore"
                        ));
                    }

                    let (
                        before_save_timeline,
                        after_save_timeline,
                        saved_number,
                        saved_probe_kind,
                        expected_saved,
                    ) = if had_save {
                        let readouts =
                            collect_probe_values(&initial_geo, &format!("readout-{block_key}-"));
                        let (probe_kind, saved_vals) = if !readouts.is_empty() {
                            ("readout-", readouts)
                        } else {
                            (
                                "value-",
                                collect_probe_values(&initial_geo, &format!("value-{block_key}-")),
                            )
                        };
                        if saved_vals.is_empty() {
                            return Err(format!(
                                "block `{block_key}` has `{save_probe}` but no rendered `{probe_kind}{block_key}-*` probes"
                            ));
                        }
                        window
                            .update(cx, |root, window, cx| {
                                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                                desktop.handle(
                                    Action::AtelierView(AtelierView::Timeline),
                                    window,
                                    cx,
                                );
                                Ok::<_, String>(())
                            })
                            .map_err(|error| error.to_string())??;
                        settle_frames(window, cx, 2).await;
                        let before_tl = snapshot_geometry();
                        window
                            .update(cx, |root, window, cx| {
                                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                                desktop.handle(
                                    Action::AtelierView(AtelierView::Focus),
                                    window,
                                    cx,
                                );
                                Ok::<_, String>(())
                            })
                            .map_err(|error| error.to_string())??;
                        settle_frames(window, cx, 2).await;
                        let before_focus_saved =
                            parse_focus_saved_numbers(&snapshot_geometry(), &block_key);
                        let _ = scroll_and_click_probe(
                            &save_probe,
                            spec.viewport,
                            None,
                            window,
                            cx,
                        )
                        .await?;
                        let mut persisted_saved = None;
                        for _ in 0..8 {
                            let after_focus_saved =
                                parse_focus_saved_numbers(&snapshot_geometry(), &block_key);
                            if after_focus_saved != before_focus_saved {
                                persisted_saved = Some(require_single_new_saved(
                                    &before_focus_saved,
                                    &after_focus_saved,
                                    &block_key,
                                )?);
                                break;
                            }
                            settle_frames(window, cx, 2).await;
                        }
                        let created = persisted_saved.ok_or_else(|| {
                            format!(
                                "Save click on `{save_probe}` did not persist a new `saved-{block_key}-<n>` probe"
                            )
                        })?;
                        window
                            .update(cx, |root, window, cx| {
                                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                                desktop.handle(
                                    Action::AtelierView(AtelierView::Timeline),
                                    window,
                                    cx,
                                );
                                Ok::<_, String>(())
                            })
                            .map_err(|error| error.to_string())??;
                        settle_frames(window, cx, 2).await;
                        let mut after_save_tl = snapshot_geometry();
                        let saved_tl_prefix = format!("timeline-saved-{block_key}-{created}=");
                        for _ in 0..6 {
                            if after_save_tl
                                .keys()
                                .any(|key| key.starts_with(&saved_tl_prefix))
                            {
                                break;
                            }
                            settle_frames(window, cx, 2).await;
                            after_save_tl = snapshot_geometry();
                        }
                        if !after_save_tl
                            .keys()
                            .any(|key| key.starts_with(&saved_tl_prefix))
                        {
                            return Err(format!(
                                "persisted Save for `{block_key}` missing `{saved_tl_prefix}*` on Timeline before mutation"
                            ));
                        }
                        window
                            .update(cx, |root, window, cx| {
                                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                                desktop.handle(
                                    Action::AtelierView(AtelierView::Focus),
                                    window,
                                    cx,
                                );
                                Ok::<_, String>(())
                            })
                            .map_err(|error| error.to_string())??;
                        settle_frames(window, cx, 2).await;
                        (
                            Some(before_tl),
                            Some(after_save_tl),
                            Some(created),
                            Some(probe_kind),
                            Some(saved_vals),
                        )
                    } else {
                        (None, None, None, None, None)
                    };

                    let before_geo = snapshot_geometry();
                    let slider_fraction = probe_id.starts_with("slider-").then_some(0.75);
                    let (rect, [target_x, target_y]) = scroll_and_click_probe(
                        &probe_id,
                        spec.viewport,
                        slider_fraction,
                        window,
                        cx,
                    )
                    .await?;
                    let after_geo = snapshot_geometry();
                    let delta = verify_control_delta(&before_geo, &after_geo, &probe_id)?;

                    let mut rollout_verified = None;
                    if delta.is_rollout {
                        let inputs =
                            collect_probe_values(&after_geo, &format!("value-{block_key}-"));
                        let people_id = inputs
                            .keys()
                            .find(|id| id.contains("people") || id.contains("audience"))
                            .cloned();
                        let days_id = inputs.keys().find(|id| id.contains("day")).cloned();
                        let (Some(people_id), Some(days_id)) = (people_id, days_id) else {
                            return Err(format!(
                                "rollout block `{block_key}` missing rendered people/days input probes"
                            ));
                        };
                        let mut pair_reports = Vec::new();
                        for (people, days) in [(50_i64, 7_i64), (10, 3), (10, 14), (500, 1)] {
                            steer_input_to_value(
                                SteerTarget {
                                    block_key: &block_key,
                                    input_id: &people_id,
                                    target: people,
                                    bounds: (10, 500),
                                    step_size: 10,
                                },
                                spec.viewport,
                                window,
                                cx,
                            )
                            .await?;
                            steer_input_to_value(
                                SteerTarget {
                                    block_key: &block_key,
                                    input_id: &days_id,
                                    target: days,
                                    bounds: (1, 14),
                                    step_size: 1,
                                },
                                spec.viewport,
                                window,
                                cx,
                            )
                            .await?;
                            let (daily, cumulative) =
                                parse_rendered_rollout_days(&snapshot_geometry(), &block_key)?;
                            verify_rollout_distribution(people, days, &daily, &cumulative)?;
                            pair_reports.push(json!({
                                "people": people,
                                "days": days,
                                "daily": daily,
                                "cumulative": cumulative,
                            }));
                        }
                        rollout_verified = Some(json!(pair_reports));
                    }

                    let mut save_restore_verified = None;
                    let mut final_restored_focus = None;
                    if let (
                        Some(before_tl),
                        Some(after_save_tl),
                        Some(saved_num),
                        Some(probe_kind),
                        Some(expected_saved_vals),
                    ) = (
                        before_save_timeline,
                        after_save_timeline,
                        saved_number,
                        saved_probe_kind,
                        expected_saved,
                    ) {
                        let after_mutate_focus = snapshot_geometry();
                        let expected_mutated_vals = collect_probe_values(
                            &after_mutate_focus,
                            &format!("{probe_kind}{block_key}-"),
                        );
                        window
                            .update(cx, |root, window, cx| {
                                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                                desktop.handle(
                                    Action::AtelierView(AtelierView::Timeline),
                                    window,
                                    cx,
                                );
                                Ok::<_, String>(())
                            })
                            .map_err(|error| error.to_string())??;
                        settle_frames(window, cx, 2).await;
                        let after_mutate_tl = snapshot_geometry();
                        window
                            .update(cx, |root, window, cx| {
                                let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                                desktop.handle(
                                    Action::AtelierView(AtelierView::Focus),
                                    window,
                                    cx,
                                );
                                Ok::<_, String>(())
                            })
                            .map_err(|error| error.to_string())??;
                        settle_frames(window, cx, 2).await;
                        let restore_probe = format!("restore-saved-{block_key}-{saved_num}");
                        if !snapshot_geometry().contains_key(&restore_probe) {
                            return Err(format!(
                                "expected emitted restore probe `{restore_probe}` in Focus before restore click"
                            ));
                        }
                        let _ = scroll_and_click_probe(
                            &restore_probe,
                            spec.viewport,
                            None,
                            window,
                            cx,
                        )
                        .await?;
                        let mut after_restore_focus = snapshot_geometry();
                        let prefix = format!("{probe_kind}{block_key}-");
                        for _ in 0..6 {
                            if collect_probe_values(&after_restore_focus, &prefix)
                                == expected_saved_vals
                            {
                                break;
                            }
                            settle_frames(window, cx, 2).await;
                            after_restore_focus = snapshot_geometry();
                        }
                        let verified_num = verify_save_restore_roundtrip(
                            RoundtripSnapshots {
                                before_save_timeline: &before_tl,
                                after_save_timeline: &after_save_tl,
                                after_mutate_focus: &after_mutate_focus,
                                after_mutate_timeline: &after_mutate_tl,
                                after_restore_focus: &after_restore_focus,
                            },
                            &block_key,
                            probe_kind,
                            &expected_saved_vals,
                            &expected_mutated_vals,
                        )?;
                        final_restored_focus = Some(after_restore_focus);
                        save_restore_verified = Some(json!({
                            "savedNumber": verified_num,
                            "probeKind": probe_kind,
                            "restoreProbe": restore_probe,
                            "liveDistinctFromSaved": true,
                        }));
                    }

                    let input_changes: Vec<Value> = delta
                        .input_changes
                        .iter()
                        .map(|(name, before, after)| json!({ "name": name, "before": before, "after": after }))
                        .collect();
                    let readout_changes: Vec<Value> = delta
                        .readout_changes
                        .iter()
                        .map(|(name, before, after)| json!({ "name": name, "before": before, "after": after }))
                        .collect();
                    *expected_controls =
                        finalize_expected_controls(delta, final_restored_focus.as_ref());
                    Ok((
                        "passed",
                        json!({
                            "controlProbe": probe_id,
                            "controlBounds": rect,
                            "clicked": [target_x, target_y],
                            "inputChanges": input_changes,
                            "readoutChanges": readout_changes,
                            "rolloutVerified": rollout_verified,
                            "saveRestoreVerified": save_restore_verified,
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
                let archive_probe = format!("quick-session-archive-{target_id}");
                let [ax, ay, aw, ah] = wait_unclipped_quick_control(
                    window,
                    cx,
                    deadline,
                    &format!("native archive control `{archive_probe}` in Sessions panel"),
                    &archive_probe,
                )
                .await?;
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

                let restore_probe = format!("quick-session-restore-{target_id}");
                let [rx, ry, rw, rh] = wait_unclipped_quick_control(
                    window,
                    cx,
                    deadline,
                    &format!("native Undo/restore control `{restore_probe}` after archive"),
                    &restore_probe,
                )
                .await?;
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

                let reopen_probe = format!("quick-session-{target_id}");
                let [ox, oy, ow, oh] = wait_unclipped_quick_control(
                    window,
                    cx,
                    deadline,
                    &format!("native session row `{reopen_probe}` after Undo"),
                    &reopen_probe,
                )
                .await?;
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

                let (before_msg_ids, before_pending_ids) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let msg_ids = match &desktop.state.chat.transcript {
                            Read::Ready(messages) => messages
                                .value
                                .iter()
                                .map(|msg| msg.id.clone())
                                .collect::<Vec<_>>(),
                            _ => {
                                return Err(
                                    "transcript not ready before blocked send on removed answer"
                                        .to_owned(),
                                );
                            }
                        };
                        let pending_ids = match &desktop.state.chat.pending_inputs {
                            Read::Ready(pending) => pending
                                .value
                                .iter()
                                .map(|item| item.id.clone())
                                .collect::<Vec<_>>(),
                            _ => {
                                return Err(
                                    "pending_inputs not ready before blocked send on removed answer"
                                        .to_owned(),
                                );
                            }
                        };
                        Ok::<_, String>((msg_ids, pending_ids))
                    })
                    .map_err(|error| error.to_string())??;

                let (
                    notice,
                    draft_kept,
                    composer_kept,
                    outbox_empty,
                    after_msg_ids,
                    after_pending_ids,
                    draft_in_transcript,
                    draft_in_pending,
                ) = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Compose, window, cx);
                        let (msg_ids, in_transcript) = match &desktop.state.chat.transcript {
                            Read::Ready(messages) => (
                                messages
                                    .value
                                    .iter()
                                    .map(|msg| msg.id.clone())
                                    .collect::<Vec<_>>(),
                                messages
                                    .value
                                    .iter()
                                    .any(|msg| msg.text.contains(follow_up_text)),
                            ),
                            _ => {
                                return Err(
                                    "transcript not ready after blocked send on removed answer"
                                        .to_owned(),
                                );
                            }
                        };
                        let (pending_ids, in_pending) = match &desktop.state.chat.pending_inputs {
                            Read::Ready(pending) => (
                                pending
                                    .value
                                    .iter()
                                    .map(|item| item.id.clone())
                                    .collect::<Vec<_>>(),
                                pending
                                    .value
                                    .iter()
                                    .any(|item| item.text.contains(follow_up_text)),
                            ),
                            _ => {
                                return Err(
                                    "pending_inputs not ready after blocked send on removed answer"
                                        .to_owned(),
                                );
                            }
                        };
                        Ok::<_, String>((
                            desktop.notice.clone(),
                            desktop.draft.text() == follow_up_text,
                            desktop.composer.text() == follow_up_text,
                            desktop.state.chat.outbox.is_empty(),
                            msg_ids,
                            pending_ids,
                            in_transcript,
                            in_pending,
                        ))
                    })
                    .map_err(|error| error.to_string())??;
                let zero_admission = after_msg_ids == before_msg_ids
                    && after_pending_ids == before_pending_ids
                    && after_pending_ids.is_empty()
                    && !draft_in_transcript
                    && !draft_in_pending;
                if notice.as_deref() != Some(crate::view::STALE_ANSWER)
                    || !draft_kept
                    || !composer_kept
                    || !outbox_empty
                    || !zero_admission
                {
                    return Err(format!(
                        "stale-answer hold failed: notice={notice:?}, draft_kept={draft_kept}, composer_kept={composer_kept}, outbox_empty={outbox_empty}, zero_admission={zero_admission}"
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
                        "draftText": follow_up_text,
                        "draftHeld": draft_kept && composer_kept,
                        "outboundEmpty": outbox_empty,
                        "messageIdsBeforeSend": before_msg_ids,
                        "messageIdsAfterSend": after_msg_ids,
                        "pendingIdsBeforeSend": before_pending_ids,
                        "pendingIdsAfterSend": after_pending_ids,
                        "zeroAdmissionInClientState": zero_admission,
                    }),
                    CapturePlan::After,
                ))
            }
            StepId::EditedAnswerHold => {
                validate_isolated_revert_target(spec)?;
                let session_id = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Intent(Intent::Show(Page::Chat)), window, cx);
                        desktop.handle(Action::AtelierView(AtelierView::Focus), window, cx);
                        desktop
                            .state
                            .chat
                            .selected_session
                            .clone()
                            .ok_or("no active Session selected for edited-answer-hold".to_owned())
                    })
                    .map_err(|error| error.to_string())??;

                wait_until(
                    window,
                    cx,
                    deadline,
                    "real streaming r1 ycoding-ui block before patch",
                    |desktop, _, _| {
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return Ok(false);
                        };
                        Ok(find_streaming_r1_block(&messages.value).is_some())
                    },
                )
                .await?;

                let (user_msg_id, assistant_msg_id, block_id, r1_revision) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return Err("transcript not ready for edited-answer-hold".to_owned());
                        };
                        if messages.value.len() != 2 {
                            return Err(format!(
                                "edited-answer-hold requires an isolated single-turn newly created session (found {} messages)",
                                messages.value.len()
                            ));
                        }
                        let user_msg = messages
                            .value
                            .iter()
                            .rev()
                            .find(|msg| msg.from_user)
                            .ok_or("no user message in transcript for edited-answer-hold")?;
                        let (asst_id, block_id, rev) = find_streaming_r1_block(&messages.value)
                            .ok_or("expected streaming r1 ycoding-ui block before attaching draft")?;
                        Ok::<_, String>((user_msg.id.clone(), asst_id, block_id, rev))
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 2).await;

                let (part_probe, [px_x, px_y, px_w, px_h]) = find_probe_by_prefix(&["part-"])
                    .ok_or_else(|| {
                        "expected live streaming r1 ycoding-ui part probe (`part-*`) to attach draft"
                            .to_owned()
                    })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(window, cx, px_x + px_w / 2., px_y + px_h / 2.);
                })
                .map_err(|error| error.to_string())?;
                settle_frames(window, cx, 2).await;

                let (ask_btn_probe, [ax, ay, aw, ah]) = find_probe_by_prefix(&["ask-part-"])
                    .ok_or_else(|| {
                        "expected native `ask-part-*` control after selecting streaming r1 part"
                            .to_owned()
                    })?;
                cx.update_window(window.into(), |_, window, cx| {
                    click_at(window, cx, ax + aw / 2., ay + ah / 2.);
                })
                .map_err(|error| error.to_string())?;
                settle_frames(window, cx, 2).await;

                window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.composer.set_text(EDITED_ANSWER_DRAFT_TEXT);
                        desktop.read_composer();
                        desktop.update_inputs();
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 2).await;

                let (ask_chip_probe, _) = find_probe_by_prefix(&["ask-chip-"]).ok_or_else(|| {
                    "expected native `ask-chip-*` in composer after clicking ask-part on r1"
                        .to_owned()
                })?;
                if find_probe_by_prefix(&["ask-detached"]).is_some() {
                    return Err("ask chip unexpectedly detached before r2 patch".into());
                }

                let attached_targets = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return Err("transcript not ready while confirming r1 attachment".to_owned());
                        };
                        let exact_streaming_r1 = find_streaming_r1_block(&messages.value)
                            .is_some_and(|(id, blk, rev)| {
                                id == assistant_msg_id && blk == block_id && rev == r1_revision
                            });
                        if !exact_streaming_r1 {
                            return Err(
                                "draft attachment did not occur while exact r1 block was still streaming"
                                    .into(),
                            );
                        }
                        let store = crate::gpui_view::intelligent::store(&desktop.transcript_ui);
                        let targets = store
                            .answer_targets(&desktop.state)
                            .ok_or("unable to resolve attached answer targets at r1")?;
                        if targets.is_empty() {
                            return Err("expected at least one attached answer target at r1".into());
                        }
                        if targets.iter().any(|target| {
                            target.key.message != assistant_msg_id
                                || target.key.block != block_id
                                || target.revision != r1_revision
                        }) {
                            return Err(format!(
                                "expected attached answer targets bound to {assistant_msg_id}/{block_id} r{r1_revision}, found {targets:?}"
                            ));
                        }
                        if targets.iter().any(|target| {
                            crate::view::answer_target_state(&desktop.state, &session_id, target)
                                != crate::view::AnswerTargetState::Current
                        }) {
                            return Err("attached r1 answer target was not Current before patch".into());
                        }
                        if desktop.draft.text() != EDITED_ANSWER_DRAFT_TEXT {
                            return Err("draft did not match expected edited-ref text at r1".into());
                        }
                        Ok::<_, String>(targets)
                    })
                    .map_err(|error| error.to_string())??;

                wait_until(
                    window,
                    cx,
                    deadline,
                    "settled patched r2 ycoding-ui block",
                    |desktop, _, _| {
                        if !desktop.state.chat.outbox.is_empty() {
                            return Ok(false);
                        }
                        if session_is_running(&desktop.state, Some(&session_id)) {
                            return Ok(false);
                        }
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return Ok(false);
                        };
                        Ok(find_settled_patched_block(
                            &messages.value,
                            &assistant_msg_id,
                            &block_id,
                        )
                        .is_some())
                    },
                )
                .await?;
                settle_frames(window, cx, 3).await;

                let (r2_revision, before_msg_ids, before_pending_ids) = window
                    .update(cx, |root, _, _| {
                        let desktop = root.0.as_ref().ok_or("Desktop root missing")?;
                        let Read::Ready(messages) = &desktop.state.chat.transcript else {
                            return Err("transcript not ready after r2 patch".to_owned());
                        };
                        let r2_rev = find_settled_patched_block(
                            &messages.value,
                            &assistant_msg_id,
                            &block_id,
                        )
                        .ok_or("patched r2 block missing after settle")?;
                        if attached_targets.iter().any(|target| {
                            crate::view::answer_target_state(&desktop.state, &session_id, target)
                                != crate::view::AnswerTargetState::Changed
                        }) {
                            return Err(
                                "attached r1 answer target did not transition to Changed after r2 patch"
                                    .into(),
                            );
                        }
                        let msg_ids = messages
                            .value
                            .iter()
                            .map(|msg| msg.id.clone())
                            .collect::<Vec<_>>();
                        let pending_ids = match &desktop.state.chat.pending_inputs {
                            Read::Ready(pending) => pending
                                .value
                                .iter()
                                .map(|item| item.id.clone())
                                .collect::<Vec<_>>(),
                            _ => {
                                return Err(
                                    "pending_inputs not ready after r2 patch".to_owned(),
                                );
                            }
                        };
                        Ok::<_, String>((r2_rev, msg_ids, pending_ids))
                    })
                    .map_err(|error| error.to_string())??;

                if find_probe_by_prefix(&["ask-detached"]).is_none()
                    || find_probe_by_prefix(&["ask-detached-changed"]).is_none()
                {
                    return Err(
                        "expected `ask-detached` and `ask-detached-changed` probes after r2 patch"
                            .into(),
                    );
                }
                let (stale_chip_probe, _) = find_probe_by_prefix(&["ask-stale-"]).ok_or_else(|| {
                    "expected `ask-stale-*` probe on detached chip after r2 patch".to_owned()
                })?;

                let (
                    notice,
                    draft_kept,
                    composer_kept,
                    outbox_empty,
                    after_msg_ids,
                    after_pending_ids,
                    draft_in_transcript,
                    draft_in_pending,
                ) = window
                    .update(cx, |root, window, cx| {
                        let desktop = root.0.as_mut().ok_or("Desktop root missing")?;
                        desktop.handle(Action::Compose, window, cx);
                        let (msg_ids, in_transcript) = match &desktop.state.chat.transcript {
                            Read::Ready(messages) => (
                                messages
                                    .value
                                    .iter()
                                    .map(|msg| msg.id.clone())
                                    .collect::<Vec<_>>(),
                                messages
                                    .value
                                    .iter()
                                    .any(|msg| msg.text.contains(EDITED_ANSWER_DRAFT_TEXT)),
                            ),
                            _ => {
                                return Err(
                                    "transcript not ready after blocked send on edited answer"
                                        .to_owned(),
                                );
                            }
                        };
                        let (pending_ids, in_pending) = match &desktop.state.chat.pending_inputs {
                            Read::Ready(pending) => (
                                pending
                                    .value
                                    .iter()
                                    .map(|item| item.id.clone())
                                    .collect::<Vec<_>>(),
                                pending
                                    .value
                                    .iter()
                                    .any(|item| item.text.contains(EDITED_ANSWER_DRAFT_TEXT)),
                            ),
                            _ => {
                                return Err(
                                    "pending_inputs not ready after blocked send on edited answer"
                                        .to_owned(),
                                );
                            }
                        };
                        Ok::<_, String>((
                            desktop.notice.clone(),
                            desktop.draft.text() == EDITED_ANSWER_DRAFT_TEXT,
                            desktop.composer.text() == EDITED_ANSWER_DRAFT_TEXT,
                            desktop.state.chat.outbox.is_empty(),
                            msg_ids,
                            pending_ids,
                            in_transcript,
                            in_pending,
                        ))
                    })
                    .map_err(|error| error.to_string())??;
                settle_frames(window, cx, 2).await;

                let zero_admission = after_msg_ids == before_msg_ids
                    && after_pending_ids == before_pending_ids
                    && after_pending_ids.is_empty()
                    && !draft_in_transcript
                    && !draft_in_pending;
                if notice.as_deref() != Some(crate::view::STALE_ANSWER)
                    || !draft_kept
                    || !composer_kept
                    || !outbox_empty
                    || !zero_admission
                {
                    return Err(format!(
                        "edited-answer-hold failed: notice={notice:?}, draft_kept={draft_kept}, composer_kept={composer_kept}, outbox_empty={outbox_empty}, zero_admission={zero_admission}"
                    ));
                }

                Ok((
                    "passed",
                    json!({
                        "sessionId": session_id,
                        "userMessageId": user_msg_id,
                        "assistantMessageId": assistant_msg_id,
                        "blockId": block_id,
                        "r1Revision": r1_revision,
                        "r2Revision": r2_revision,
                        "r1StreamingObserved": true,
                        "r1AttachedBeforeR2": true,
                        "partProbe": part_probe,
                        "askButtonProbe": ask_btn_probe,
                        "askChipProbe": ask_chip_probe,
                        "detachedChangedProbe": "ask-detached-changed",
                        "staleChipProbe": stale_chip_probe,
                        "staleNotice": notice,
                        "draftText": EDITED_ANSWER_DRAFT_TEXT,
                        "draftHeld": draft_kept && composer_kept,
                        "outboundEmpty": outbox_empty,
                        "messageIdsBeforeSend": before_msg_ids,
                        "messageIdsAfterSend": after_msg_ids,
                        "pendingIdsBeforeSend": before_pending_ids,
                        "pendingIdsAfterSend": after_pending_ids,
                        "zeroAdmissionInClientState": zero_admission,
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
                        desktop.handle(Action::OpenScreen(22), window, cx);
                        Ok::<_, String>(())
                    })
                    .map_err(|error| error.to_string())??;
                wait_until(
                    window,
                    cx,
                    deadline,
                    "Review changes for the current Session",
                    |desktop, _, _| {
                        if matches!(desktop.state.chat.captured_origins, Read::Failed(_)) {
                            return Err("Could not read captured changes for review".into());
                        }
                        Ok(desktop.state.page == Page::Chat
                            && desktop.inspector_open()
                            && desktop.visible_companion_tab() == model::Tab::Changes
                            && desktop.files_panel.review
                            && desktop.files_panel.active == Some(crate::files::Screen::CompareRevisions)
                            && crate::captured_origin::current(&desktop.state).is_some_and(|data| {
                                model::Owner::current(&desktop.state).as_ref() == Some(&data.owner)
                            }))
                    },
                )
                .await?;
                wait_for_probes(window, cx, deadline, "Review changes", &["screen-22-file-review"]).await?;
                Ok(("passed", json!({ "companionTab": "Changes", "surface": "screen-22-file-review" }), CapturePlan::After))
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
    let native_composer = spec.native_composer;

    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(!native_composer);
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
                    match Desktop::new(controller, layout_path, window, cx) {
                        Ok(mut desktop) => {
                            desktop.appearance = presentation::Presentation {
                                theme: theme.as_str(),
                                animations: false,
                                ..Default::default()
                            };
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
            let mut retained_partial = None;
            let mut expected_controls = None;
            let mut first_use_focus_eligible = true;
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
                            if step != StepId::Connect && step != StepId::Focus {
                                first_use_focus_eligible = false;
                            }
                            let outcome = run_step(
                                step,
                                &run_ctx,
                                StepState {
                                    backend: &mut info,
                                    active_session: &mut active_session,
                                    retained_partial: &mut retained_partial,
                                    expected_controls: &mut expected_controls,
                                    first_use_focus_eligible: &mut first_use_focus_eligible,
                                },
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

            run_error = run_error.or_else(|| journey_problem(&spec, &step_outcomes));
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
    fn revamp_team_step_never_claims_unopened_views_and_skips_are_not_passes() {
        assert_eq!(StepId::Team.screen_ids(), &["#08"]);
        let project = temp_dir("partial-report");
        let spec = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"workspace","steps":["connect","focus"]}}"#,
            project.display()
        );
        let spec = parse_and_validate_spec(&spec, None).unwrap();
        let mut steps = vec![StepOutcome {
            id: StepId::Connect,
            status: "passed",
            duration_ms: 1,
            session_id: None,
            screenshot: None,
            geometry_json: None,
            observed: json!({}),
            error: None,
        }];
        let report = |steps: &[StepOutcome]| {
            build_result_json(&spec, None, None, steps, ActivationGuard::clean(), None)
        };
        assert_ne!(report(&[])["status"], "passed");
        assert_ne!(report(&steps)["status"], "passed");
        steps.push(StepOutcome {
            id: StepId::Focus,
            status: "skipped",
            duration_ms: 0,
            session_id: None,
            screenshot: None,
            geometry_json: None,
            observed: json!({}),
            error: None,
        });
        assert_ne!(report(&steps)["status"], "passed");
        assert_eq!(report(&steps)["steps"][1]["screenIds"], json!([]));
        assert!(
            report(&steps)["error"]
                .as_str()
                .unwrap()
                .contains("skipped")
        );
        steps[1].status = "passed";
        steps[1].error = Some("unverified".into());
        assert_ne!(report(&steps)["status"], "passed");
        steps[1].error = None;
        assert_eq!(report(&steps)["status"], "passed");
        steps.swap(0, 1);
        assert_ne!(report(&steps)["status"], "passed");
        fs::remove_dir_all(&project).unwrap();
    }

    #[test]
    fn result_json_distinguishes_offscreen_real_backend_from_installed_acceptance() {
        let project = temp_dir("result");
        let spec_json = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"workspace","steps":["connect","focus"]}}"#,
            project.display()
        );
        let validated = parse_and_validate_spec(&spec_json, None).unwrap();
        let backend = BackendInfo {
            revision: 7,
            version: "0.1.0".into(),
            pid: 4242,
            generation: 1,
        };
        let steps = vec![
            StepOutcome {
                id: StepId::Connect,
                status: "passed",
                duration_ms: 1,
                session_id: None,
                screenshot: None,
                geometry_json: None,
                observed: json!({}),
                error: None,
            },
            StepOutcome {
                id: StepId::Focus,
                status: "passed",
                duration_ms: 42,
                session_id: Some("ses_real".into()),
                screenshot: Some("focus.png".into()),
                geometry_json: Some("focus.json".into()),
                observed: json!({ "messageCount": 2 }),
                error: None,
            },
        ];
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
        assert_eq!(report["steps"][0]["screenIds"], json!([]));
        assert_eq!(report["steps"][1]["screenIds"], json!(["#01"]));

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn sessions_maps_to_71_quick_sessions_to_04_and_reports_animations_off_distinct_from_motion() {
        assert_eq!(StepId::Sessions.screen_ids(), &["#71"]);
        assert_eq!(StepId::QuickSessions.screen_ids(), &["#04"]);
        assert_eq!(StepId::SessionArchiveVanishedUndo.screen_ids(), &["#04"]);

        let project = temp_dir("screen-ids-r109");
        let spec_json = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"workspace","steps":["sessions","quick-sessions","session-archive-vanished-undo"]}}"#,
            project.display()
        );
        let validated = parse_and_validate_spec(&spec_json, None).unwrap();
        let steps = vec![
            StepOutcome {
                id: StepId::Sessions,
                status: "passed",
                duration_ms: 1,
                session_id: None,
                screenshot: None,
                geometry_json: None,
                observed: json!({}),
                error: None,
            },
            StepOutcome {
                id: StepId::QuickSessions,
                status: "passed",
                duration_ms: 1,
                session_id: None,
                screenshot: None,
                geometry_json: None,
                observed: json!({}),
                error: None,
            },
            StepOutcome {
                id: StepId::SessionArchiveVanishedUndo,
                status: "passed",
                duration_ms: 1,
                session_id: None,
                screenshot: None,
                geometry_json: None,
                observed: json!({}),
                error: None,
            },
        ];
        let report = build_result_json(
            &validated,
            None,
            None,
            &steps,
            ActivationGuard::clean(),
            None,
        );
        assert_eq!(report["animations"], false);
        assert_eq!(report["motionAcceptance"], false);
        assert_eq!(report["steps"][0]["screenIds"], json!(["#71"]));
        assert_eq!(report["steps"][1]["screenIds"], json!(["#04"]));
        assert_eq!(report["steps"][2]["screenIds"], json!(["#04"]));
        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn verify_quick_sessions_panel_checks_panel_row_and_meetings_section() {
        let mut geo = BTreeMap::new();
        assert!(verify_quick_sessions_panel_with_meeting(&geo, Some("ses_1"), None).is_err());

        geo.insert("quick-panel-sessions".into(), [0., 0., 320., 480.]);
        assert!(verify_quick_sessions_panel_with_meeting(&geo, Some("ses_1"), None).is_err());

        geo.insert("quick-session-ses_1".into(), [10., 40., 280., 36.]);
        assert!(verify_quick_sessions_panel_with_meeting(&geo, Some("ses_1"), None).is_err());

        geo.insert("quick-meeting-open".into(), [10., 120., 280., 36.]);
        let ok = verify_quick_sessions_panel_with_meeting(&geo, Some("ses_1"), None).unwrap();
        assert_eq!(ok["panel"], "quick-panel-sessions");
        assert_eq!(ok["sessionRowProbe"], "quick-session-ses_1");
        assert_eq!(ok["meetingProbe"], "quick-meeting-open");
    }

    #[test]
    fn verify_quick_sessions_panel_requires_exact_meeting_id_not_fallback() {
        let mut geo = BTreeMap::new();
        geo.insert("quick-panel-sessions".into(), [0., 0., 320., 480.]);
        geo.insert("quick-session-ses_1".into(), [10., 40., 280., 36.]);
        geo.insert("quick-meeting-open".into(), [10., 120., 280., 36.]);

        assert!(
            verify_quick_sessions_panel_with_meeting(&geo, Some("ses_1"), Some("meet_expected"))
                .is_err()
        );

        geo.insert("quick-meeting-meet_other".into(), [10., 160., 280., 36.]);
        assert!(
            verify_quick_sessions_panel_with_meeting(&geo, Some("ses_1"), Some("meet_expected"))
                .is_err()
        );

        geo.insert("quick-meeting-meet_expected".into(), [10., 200., 280., 36.]);
        let ok =
            verify_quick_sessions_panel_with_meeting(&geo, Some("ses_1"), Some("meet_expected"))
                .unwrap();
        assert_eq!(ok["meetingProbe"], "quick-meeting-meet_expected");
        assert_eq!(ok["meetingId"], "meet_expected");
        assert_eq!(ok["fallbackUsed"], false);
    }

    #[test]
    fn verify_opened_meeting_history_requires_matching_recent_and_notes_not_room() {
        let matching_recent = crate::meeting::Recent {
            meeting_id: "meet_1".into(),
            session_id: Some("ses_m1".into()),
            title: "Local private meeting history".into(),
            status: "stopped".into(),
            updated_at: "2026-12-21T00:00:00Z".into(),
            created_at: "2026-12-21T00:00:00Z".into(),
            elapsed_ms: Some(10),
        };
        let matching_notes = Arc::new(crate::meeting::Notes {
            meeting_id: "meet_1".into(),
            ..Default::default()
        });
        let wrong_notes = Arc::new(crate::meeting::Notes {
            meeting_id: "meet_other".into(),
            ..Default::default()
        });

        let missing_recent = crate::meeting::View {
            recent_notes: Some(matching_notes.clone()),
            ..Default::default()
        };
        assert!(
            verify_opened_meeting_history(
                "meet_1",
                Some("Local private meeting history"),
                &missing_recent,
            )
            .is_err()
        );

        let missing_notes = crate::meeting::View {
            selected_recent: Some(matching_recent.clone()),
            ..Default::default()
        };
        assert!(
            verify_opened_meeting_history(
                "meet_1",
                Some("Local private meeting history"),
                &missing_notes,
            )
            .is_err()
        );

        let mismatched_notes = crate::meeting::View {
            selected_recent: Some(matching_recent.clone()),
            recent_notes: Some(wrong_notes),
            ..Default::default()
        };
        assert!(
            verify_opened_meeting_history(
                "meet_1",
                Some("Local private meeting history"),
                &mismatched_notes,
            )
            .is_err()
        );

        let read_failed = crate::meeting::View {
            selected_recent: Some(matching_recent.clone()),
            recent_notes: Some(matching_notes.clone()),
            read_issue: Some("unavailable".into()),
            ..Default::default()
        };
        assert!(
            verify_opened_meeting_history(
                "meet_1",
                Some("Local private meeting history"),
                &read_failed,
            )
            .is_err()
        );

        let busy_view = crate::meeting::View {
            selected_recent: Some(matching_recent.clone()),
            recent_notes: Some(matching_notes.clone()),
            busy: true,
            ..Default::default()
        };
        assert!(
            verify_opened_meeting_history(
                "meet_1",
                Some("Local private meeting history"),
                &busy_view,
            )
            .is_err()
        );

        let active_status = crate::meeting::View {
            selected_recent: Some(crate::meeting::Recent {
                status: "active".into(),
                ..matching_recent.clone()
            }),
            recent_notes: Some(matching_notes.clone()),
            ..Default::default()
        };
        assert!(
            verify_opened_meeting_history(
                "meet_1",
                Some("Local private meeting history"),
                &active_status,
            )
            .is_err()
        );

        let wrong_title = crate::meeting::View {
            selected_recent: Some(crate::meeting::Recent {
                title: "Wrong title".into(),
                ..matching_recent.clone()
            }),
            recent_notes: Some(matching_notes.clone()),
            ..Default::default()
        };
        assert!(
            verify_opened_meeting_history(
                "meet_1",
                Some("Local private meeting history"),
                &wrong_title,
            )
            .is_err()
        );

        let ok_view = crate::meeting::View {
            selected_recent: Some(matching_recent),
            recent_notes: Some(matching_notes),
            ..Default::default()
        };
        let ok = verify_opened_meeting_history(
            "meet_1",
            Some("Local private meeting history"),
            &ok_view,
        )
        .unwrap();
        assert_eq!(ok["meetingId"], "meet_1");
        assert_eq!(ok["meetingTitle"], "Local private meeting history");
        assert_eq!(ok["meetingStatus"], "stopped");
        assert_eq!(ok["recentNotesMeetingId"], "meet_1");
        assert_eq!(ok["recentHistoryVerified"], true);
        assert_eq!(ok["reopenedFromRow"], true);
        assert!(ok.get("roomMatched").is_none());
    }

    #[test]
    fn parse_spec_accepts_optional_meeting_id_and_title_and_rejects_blank() {
        let project =
            std::env::temp_dir().join(format!("ycoding-meeting-spec-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&project);
        fs::create_dir_all(&project).unwrap();
        let valid_json = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"workspace","meetingId":"meet_1","meetingTitle":"Local private meeting history","steps":["quick-sessions"]}}"#,
            project.display()
        );
        let validated = parse_and_validate_spec(&valid_json, None).unwrap();
        assert_eq!(validated.meeting_id.as_deref(), Some("meet_1"));
        assert_eq!(
            validated.meeting_title.as_deref(),
            Some("Local private meeting history")
        );

        let blank_json = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"workspace","meetingId":"   ","steps":["quick-sessions"]}}"#,
            project.display()
        );
        assert!(parse_and_validate_spec(&blank_json, None).is_err());
        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn verify_initial_context_state_enforces_active_context_on_fresh_wide_focus() {
        let empty = BTreeMap::new();
        assert_eq!(
            verify_initial_context_state(779, false, false, false, &empty).unwrap(),
            None
        );

        let mut probes = BTreeMap::new();
        probes.insert("companion-tab-Context".into(), [900., 40., 64., 32.]);
        assert!(verify_initial_context_state(780, true, true, false, &probes).is_err());
        assert!(verify_initial_context_state(780, false, true, true, &probes).is_err());
        assert!(verify_initial_context_state(780, true, false, true, &probes).is_err());
        assert!(verify_initial_context_state(780, true, true, true, &probes).is_err());

        probes.insert("companion".into(), [900., 0., 440., 900.]);
        assert!(verify_initial_context_state(780, true, true, true, &probes).is_err());

        probes.insert("companion-tab-content".into(), [900., 40., 440., 860.]);
        assert_eq!(
            verify_initial_context_state(780, true, true, true, &probes).unwrap(),
            Some("companion-tab-Context")
        );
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
                "steps": ["focus", "composer-send", "session-archive-vanished-undo", "stale-answer-hold", "edited-answer-hold"]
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
                StepId::EditedAnswerHold,
            ]
        );
        assert_eq!(
            StepId::SessionArchiveVanishedUndo.as_str(),
            "session-archive-vanished-undo"
        );
        assert_eq!(StepId::SessionArchiveVanishedUndo.screen_ids(), &["#04"]);
        assert_eq!(StepId::StaleAnswerHold.as_str(), "stale-answer-hold");
        assert_eq!(StepId::StaleAnswerHold.screen_ids(), &["#18", "#19"]);
        assert_eq!(StepId::EditedAnswerHold.as_str(), "edited-answer-hold");
        assert_eq!(StepId::EditedAnswerHold.screen_ids(), &["#18", "#19"]);

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn edited_answer_block_helpers_distinguish_streaming_r1_from_settled_r2() {
        let create_text = "```ycoding-ui\n{\"v\":2,\"op\":\"create\",\"id\":\"gear-box\",\"kind\":\"assembly\",\"title\":\"Gear Box\",\"fallback\":\"A single-part gearbox assembly.\",\"views\":[{\"id\":\"main\",\"type\":\"scene\"}],\"scene\":{\"units\":\"mm\",\"parts\":[{\"id\":\"housing\",\"label\":\"Housing\",\"shape\":{\"type\":\"box\",\"size\":[10,10,10]},\"position\":[0,0,0]}]}}\n```";
        let patch_text = format!(
            "{create_text}\n\n```ycoding-ui\n{{\"v\":2,\"op\":\"patch\",\"id\":\"gear-box\",\"base\":1,\"title\":\"Gear Box Cap\",\"scene\":{{\"parts\":[{{\"id\":\"housing\",\"label\":\"Housing\",\"shape\":{{\"type\":\"box\",\"size\":[10,10,10]}},\"position\":[0,0,0]}},{{\"id\":\"cap\",\"label\":\"Cap\",\"shape\":{{\"type\":\"cylinder\",\"radius\":5,\"height\":2}},\"position\":[0,0,6]}}]}}}}\n```"
        );
        let make_msg = |text: &str, streaming: bool| crate::ui::Message {
            id: "msg_asst".into(),
            created: 1,
            streaming,
            author: "Assistant".into(),
            text: text.into(),
            from_user: false,
            delivery: crate::ui::DeliveryStatus::Sent,
            parts: Vec::new(),
            rating: None,
        };

        assert_eq!(
            find_streaming_r1_block(&[make_msg(create_text, true)]),
            Some(("msg_asst".into(), "gear-box".into(), 1))
        );
        assert_eq!(
            find_streaming_r1_block(&[make_msg(create_text, false)]),
            None
        );
        assert_eq!(
            find_streaming_r1_block(&[make_msg(&patch_text, true)]),
            None
        );
        assert_eq!(
            find_settled_patched_block(&[make_msg(&patch_text, true)], "msg_asst", "gear-box"),
            None
        );
        assert_eq!(
            find_settled_patched_block(&[make_msg(&patch_text, false)], "msg_asst", "gear-box"),
            Some(2)
        );
        assert_eq!(
            find_settled_patched_block(&[make_msg(create_text, false)], "msg_asst", "gear-box"),
            None
        );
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

    #[test]
    fn validates_require_assistant_stream_before_interrupt_and_composer_action_labels() {
        let project = temp_dir("stream-before-interrupt");
        let default_json = format!(
            r#"{{"version":1,"origin":"http://127.0.0.1:4123","projectDir":"{}","journey":"workspace"}}"#,
            project.display()
        );
        let default_spec = parse_and_validate_spec(&default_json, None).unwrap();
        assert!(!default_spec.require_assistant_stream_before_interrupt);

        let strict_json = format!(
            r#"{{
                "version": 1,
                "origin": "http://127.0.0.1:4123",
                "projectDir": "{}",
                "journey": "workspace",
                "prompt": "Explain drivetrain",
                "steerPrompt": "Focus on indexing",
                "waitForSettle": false,
                "requireRunningForSteer": true,
                "requireAssistantStreamBeforeInterrupt": true,
                "verifyInterrupt": true,
                "verifyReconnect": true,
                "steps": ["connect", "focus", "composer-send", "steer", "interrupt", "reconnect"]
            }}"#,
            project.display()
        );
        let strict_spec = parse_and_validate_spec(&strict_json, None).unwrap();
        assert!(strict_spec.require_assistant_stream_before_interrupt);
        assert_eq!(
            strict_spec.steps,
            vec![
                StepId::Connect,
                StepId::Focus,
                StepId::ComposerSend,
                StepId::Steer,
                StepId::Interrupt,
                StepId::Reconnect,
            ]
        );
        assert_eq!(
            composer_action_label(crate::view::ComposerAction::Stop),
            "stop"
        );
        assert_eq!(
            composer_action_label(crate::view::ComposerAction::Send),
            "send"
        );
        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn detects_nonempty_assistant_stream_and_retains_same_partial_across_interrupt_and_reconnect() {
        let mut state = State::default();
        state.chat.selected_session = Some("ses_primary".into());
        assert!(latest_nonempty_assistant_message(&state, Some("ses_primary"), true).is_none());

        state.chat.transcript = Read::Ready(crate::ui::AtRevision {
            revision: 1,
            value: vec![
                crate::ui::Message {
                    id: "msg_user".into(),
                    created: 1,
                    streaming: true,
                    author: "You".into(),
                    text: "Prompt text".into(),
                    from_user: true,
                    delivery: crate::ui::DeliveryStatus::Sent,
                    parts: Vec::new(),
                    rating: None,
                },
                crate::ui::Message {
                    id: "msg_empty".into(),
                    created: 2,
                    streaming: true,
                    author: "Assistant".into(),
                    text: "   \n  ".into(),
                    from_user: false,
                    delivery: crate::ui::DeliveryStatus::Sent,
                    parts: Vec::new(),
                    rating: None,
                },
            ],
        });
        assert!(latest_nonempty_assistant_message(&state, Some("ses_primary"), true).is_none());
        assert!(latest_nonempty_assistant_message(&state, Some("ses_primary"), false).is_none());

        state.chat.transcript = Read::Ready(crate::ui::AtRevision {
            revision: 2,
            value: vec![
                crate::ui::Message {
                    id: "msg_user".into(),
                    created: 1,
                    streaming: false,
                    author: "You".into(),
                    text: "Prompt text".into(),
                    from_user: true,
                    delivery: crate::ui::DeliveryStatus::Sent,
                    parts: Vec::new(),
                    rating: None,
                },
                crate::ui::Message {
                    id: "msg_asst_1".into(),
                    created: 2,
                    streaming: true,
                    author: "Assistant".into(),
                    text: "Part 1: drivetrain".into(),
                    from_user: false,
                    delivery: crate::ui::DeliveryStatus::Sent,
                    parts: Vec::new(),
                    rating: None,
                },
            ],
        });
        assert!(latest_nonempty_assistant_message(&state, Some("ses_other"), true).is_none());
        let pre = latest_nonempty_assistant_message(&state, Some("ses_primary"), true)
            .expect("streaming");
        assert_eq!(pre.session_id, "ses_primary");
        assert_eq!(pre.message_id, "msg_asst_1");
        assert_eq!(pre.text, "Part 1: drivetrain");

        state.chat.transcript = Read::Ready(crate::ui::AtRevision {
            revision: 3,
            value: vec![crate::ui::Message {
                id: "msg_asst_1".into(),
                created: 2,
                streaming: false,
                author: "Assistant".into(),
                text: "Part 1: drivetrain and tension".into(),
                from_user: false,
                delivery: crate::ui::DeliveryStatus::Sent,
                parts: Vec::new(),
                rating: None,
            }],
        });
        assert!(latest_nonempty_assistant_message(&state, Some("ses_primary"), true).is_none());
        assert!(partial_retained_matches(&state, &pre, false));
        assert!(!partial_retained_matches(&state, &pre, true));

        let settled =
            latest_nonempty_assistant_message(&state, Some("ses_primary"), false).expect("settled");
        assert_eq!(settled.message_id, "msg_asst_1");
        assert_eq!(settled.text, "Part 1: drivetrain and tension");
        assert!(partial_retained_matches(&state, &settled, true));
        assert_eq!(text_digest(&settled.text), text_digest(&settled.text));
        assert_ne!(text_digest(&settled.text), text_digest(&pre.text));
        assert!(!text_digest(&settled.text).contains("drivetrain"));

        state.chat.transcript = Read::Ready(crate::ui::AtRevision {
            revision: 4,
            value: vec![crate::ui::Message {
                id: "msg_asst_1".into(),
                created: 2,
                streaming: true,
                author: "Assistant".into(),
                text: "Part 1: drivetrain and tension".into(),
                from_user: false,
                delivery: crate::ui::DeliveryStatus::Sent,
                parts: Vec::new(),
                rating: None,
            }],
        });
        assert!(!partial_retained_matches(&state, &settled, true));

        state.chat.transcript = Read::Ready(crate::ui::AtRevision {
            revision: 5,
            value: vec![crate::ui::Message {
                id: "msg_asst_2".into(),
                created: 2,
                streaming: false,
                author: "Assistant".into(),
                text: "Part 1: drivetrain and tension".into(),
                from_user: false,
                delivery: crate::ui::DeliveryStatus::Sent,
                parts: Vec::new(),
                rating: None,
            }],
        });
        assert!(!partial_retained_matches(&state, &settled, false));
        assert!(!partial_retained_matches(&state, &settled, true));

        state.chat.transcript = Read::Ready(crate::ui::AtRevision {
            revision: 6,
            value: vec![crate::ui::Message {
                id: "msg_asst_1".into(),
                created: 2,
                streaming: false,
                author: "Assistant".into(),
                text: "Different output".into(),
                from_user: false,
                delivery: crate::ui::DeliveryStatus::Sent,
                parts: Vec::new(),
                rating: None,
            }],
        });
        assert!(!partial_retained_matches(&state, &settled, false));
        assert!(!partial_retained_matches(&state, &settled, true));

        state.chat.selected_session = Some("ses_other".into());
        state.chat.transcript = Read::Ready(crate::ui::AtRevision {
            revision: 7,
            value: vec![crate::ui::Message {
                id: "msg_asst_1".into(),
                created: 2,
                streaming: false,
                author: "Assistant".into(),
                text: "Part 1: drivetrain and tension".into(),
                from_user: false,
                delivery: crate::ui::DeliveryStatus::Sent,
                parts: Vec::new(),
                rating: None,
            }],
        });
        assert!(!partial_retained_matches(&state, &settled, true));
    }

    #[test]
    fn rect_within_bounds_rejects_r86_offscreen_slider() {
        let viewport = [0., 0., 1363., 936.];
        let scroll = [221.5, 124., 920., 649.];
        let offscreen_slider = [299.5, 987., 715., 26.];
        let visible_slider = [299.5, 500., 715., 26.];
        assert!(!rect_within_bounds(offscreen_slider, viewport, 0.));
        assert!(!rect_within_bounds(offscreen_slider, scroll, 8.));
        assert!(rect_within_bounds(visible_slider, viewport, 0.));
        assert!(rect_within_bounds(visible_slider, scroll, 8.));
    }

    #[test]
    fn slider_click_point_uses_track_inset_and_rejects_invalid_inputs() {
        let rect = [299.5, 500., 715., 26.];
        assert_eq!(slider_click_point(rect, 0.).unwrap(), [307.5, 513.]);
        assert_eq!(slider_click_point(rect, 1.).unwrap(), [1006.5, 513.]);
        assert!(slider_click_point([0., 0., 0., 26.], 0.5).is_err());
        assert!(slider_click_point(rect, 1.2).is_err());
        assert!(slider_click_point(rect, f32::NAN).is_err());
    }

    #[test]
    fn verify_control_delta_rejects_noop_and_requires_input_and_readout_change() {
        let probe = "slider-msg_1-bike-wheel-speed";
        let mut before = BTreeMap::new();
        before.insert("intelligent-msg_1-bike".into(), [0., 0., 848., 835.]);
        before.insert(
            "value-msg_1-bike-wheel-speed=15 rpm".into(),
            [0., 0., 10., 10.],
        );
        before.insert(
            "readout-msg_1-bike-speed=30.00 rpm".into(),
            [0., 0., 10., 10.],
        );

        assert!(verify_control_delta(&before, &before, probe).is_err());

        let mut input_only = BTreeMap::new();
        input_only.insert(
            "value-msg_1-bike-wheel-speed=45 rpm".into(),
            [0., 0., 10., 10.],
        );
        input_only.insert(
            "readout-msg_1-bike-speed=30.00 rpm".into(),
            [0., 0., 10., 10.],
        );
        assert!(verify_control_delta(&before, &input_only, probe).is_err());

        let mut both_changed = BTreeMap::new();
        both_changed.insert(
            "value-msg_1-bike-wheel-speed=45 rpm".into(),
            [0., 0., 10., 10.],
        );
        both_changed.insert(
            "readout-msg_1-bike-speed=90.00 rpm".into(),
            [0., 0., 10., 10.],
        );
        let delta = verify_control_delta(&before, &both_changed, probe).unwrap();
        assert_eq!(delta.block_key, "msg_1-bike");
        assert_eq!(delta.input_changes.len(), 1);
        assert_eq!(delta.readout_changes.len(), 1);
        assert_eq!(
            delta.after_readouts.get("speed").map(String::as_str),
            Some("90.00 rpm")
        );
    }

    #[test]
    fn verify_board_and_timeline_live_reject_substring_and_identity_mismatches() {
        let mut expected_five = BTreeMap::new();
        expected_five.insert("per-day".into(), "5".into());

        let mut board_ok = BTreeMap::new();
        board_ok.insert("readout-msg_1-rollout-per-day=5".into(), [0., 0., 10., 10.]);
        assert_eq!(
            verify_board_readouts_match(&board_ok, &expected_five, "msg_1-rollout").unwrap(),
            1
        );

        let mut board_wrong_value = BTreeMap::new();
        board_wrong_value.insert(
            "readout-msg_1-rollout-per-day=15".into(),
            [0., 0., 10., 10.],
        );
        assert!(
            verify_board_readouts_match(&board_wrong_value, &expected_five, "msg_1-rollout")
                .is_err()
        );

        let mut board_wrong_key = BTreeMap::new();
        board_wrong_key.insert("readout-msg_2-rollout-per-day=5".into(), [0., 0., 10., 10.]);
        assert!(
            verify_board_readouts_match(&board_wrong_key, &expected_five, "msg_1-rollout").is_err()
        );

        let mut timeline_substring = BTreeMap::new();
        timeline_substring.insert(
            "timeline-live-msg_1-rollout=15 · 7".into(),
            [0., 0., 10., 10.],
        );
        assert!(
            verify_timeline_live_matches(&timeline_substring, &expected_five, "msg_1-rollout")
                .is_err()
        );

        let mut timeline_exact = BTreeMap::new();
        timeline_exact.insert(
            "timeline-live-msg_1-rollout=5 · 7".into(),
            [0., 0., 10., 10.],
        );
        assert_eq!(
            verify_timeline_live_matches(&timeline_exact, &expected_five, "msg_1-rollout").unwrap(),
            1
        );
    }

    #[test]
    fn verify_timeline_saved_rejects_live_wrong_revision_and_prefix_collision() {
        let mut expected = BTreeMap::new();
        expected.insert("earliest".into(), "8".into());

        let mut live_only = BTreeMap::new();
        live_only.insert(
            "timeline-live-msg_1-rollout=8 · 7".into(),
            [0., 0., 10., 10.],
        );
        assert!(verify_timeline_saved_matches(&live_only, &expected, "msg_1-rollout", 1).is_err());

        let mut wrong_rev = BTreeMap::new();
        wrong_rev.insert(
            "timeline-saved-msg_1-rollout-2=8 · 7".into(),
            [0., 0., 10., 10.],
        );
        assert!(verify_timeline_saved_matches(&wrong_rev, &expected, "msg_1-rollout", 1).is_err());

        let mut prefix_collision = BTreeMap::new();
        prefix_collision.insert(
            "timeline-saved-msg_1-rollout-extra-1=8 · 7".into(),
            [0., 0., 10., 10.],
        );
        assert!(
            verify_timeline_saved_matches(&prefix_collision, &expected, "msg_1-rollout", 1)
                .is_err()
        );

        let mut substring_only = BTreeMap::new();
        substring_only.insert(
            "timeline-saved-msg_1-rollout-1=18 · 7".into(),
            [0., 0., 10., 10.],
        );
        assert!(
            verify_timeline_saved_matches(&substring_only, &expected, "msg_1-rollout", 1).is_err()
        );

        let mut saved_ok = BTreeMap::new();
        saved_ok.insert(
            "timeline-saved-msg_1-rollout-1=8 · 7".into(),
            [0., 0., 10., 10.],
        );
        assert_eq!(
            verify_timeline_saved_matches(&saved_ok, &expected, "msg_1-rollout", 1).unwrap(),
            1
        );
    }

    #[test]
    fn verify_save_restore_roundtrip_requires_new_saved_distinct_live_and_restore() {
        let mut saved_vals = BTreeMap::new();
        saved_vals.insert("earliest".into(), "8".into());
        let mut mutated_vals = BTreeMap::new();
        mutated_vals.insert("earliest".into(), "4".into());

        let before_tl = BTreeMap::new();
        let mut after_tl = BTreeMap::new();
        after_tl.insert(
            "timeline-saved-msg_1-rollout-1=8 · 7".into(),
            [0., 0., 10., 10.],
        );
        let mut after_mutate_focus = BTreeMap::new();
        after_mutate_focus.insert(
            "readout-msg_1-rollout-earliest=4".into(),
            [0., 0., 10., 10.],
        );
        let mut after_restore_focus = BTreeMap::new();
        after_restore_focus.insert(
            "readout-msg_1-rollout-earliest=8".into(),
            [0., 0., 10., 10.],
        );

        assert_eq!(
            verify_save_restore_roundtrip(
                RoundtripSnapshots {
                    before_save_timeline: &before_tl,
                    after_save_timeline: &after_tl,
                    after_mutate_focus: &after_mutate_focus,
                    after_mutate_timeline: &after_tl,
                    after_restore_focus: &after_restore_focus,
                },
                "msg_1-rollout",
                "readout-",
                &saved_vals,
                &mutated_vals,
            )
            .unwrap(),
            1
        );
        assert!(
            verify_save_restore_roundtrip(
                RoundtripSnapshots {
                    before_save_timeline: &before_tl,
                    after_save_timeline: &before_tl,
                    after_mutate_focus: &after_mutate_focus,
                    after_mutate_timeline: &after_tl,
                    after_restore_focus: &after_restore_focus,
                },
                "msg_1-rollout",
                "readout-",
                &saved_vals,
                &mutated_vals,
            )
            .is_err()
        );
        assert!(
            verify_save_restore_roundtrip(
                RoundtripSnapshots {
                    before_save_timeline: &before_tl,
                    after_save_timeline: &after_tl,
                    after_mutate_focus: &after_restore_focus,
                    after_mutate_timeline: &after_tl,
                    after_restore_focus: &after_restore_focus,
                },
                "msg_1-rollout",
                "readout-",
                &saved_vals,
                &mutated_vals,
            )
            .is_err()
        );
        assert!(
            verify_save_restore_roundtrip(
                RoundtripSnapshots {
                    before_save_timeline: &before_tl,
                    after_save_timeline: &after_tl,
                    after_mutate_focus: &after_mutate_focus,
                    after_mutate_timeline: &after_tl,
                    after_restore_focus: &after_mutate_focus,
                },
                "msg_1-rollout",
                "readout-",
                &saved_vals,
                &mutated_vals,
            )
            .is_err()
        );
    }

    #[test]
    fn rollout_distribution_oracle_parses_rendered_labels_and_rejects_bad_outputs() {
        assert_eq!(
            expected_rollout_distribution(50, 7).unwrap(),
            vec![8, 7, 7, 7, 7, 7, 7]
        );
        assert_eq!(expected_rollout_distribution(10, 3).unwrap(), vec![4, 3, 3]);
        assert_eq!(
            expected_rollout_distribution(10, 14).unwrap(),
            vec![1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0]
        );
        assert_eq!(expected_rollout_distribution(500, 1).unwrap(), vec![500]);

        let mut geo = BTreeMap::new();
        for (idx, (d, t)) in [(4, 4), (3, 7), (3, 10)].iter().enumerate() {
            let day = idx + 1;
            geo.insert(
                format!("rollout-day-msg_1-rollout-{day}=Day {day}: {d} invitations, {t} total"),
                [0., 0., 10., 10.],
            );
        }
        let (daily, cumulative) = parse_rendered_rollout_days(&geo, "msg_1-rollout").unwrap();
        assert_eq!(daily, vec![4, 3, 3]);
        assert_eq!(cumulative, vec![4, 7, 10]);
        assert!(verify_rollout_distribution(10, 3, &daily, &cumulative).is_ok());

        assert!(
            verify_rollout_distribution(
                50,
                7,
                &[7, 7, 7, 7, 7, 7, 8],
                &[7, 14, 21, 28, 35, 42, 50],
            )
            .is_err()
        );
        assert!(verify_rollout_distribution(10, 3, &[4, 3, 3], &[4, 7, 9]).is_err());
        assert!(expected_rollout_distribution(15, 3).is_err());
        assert!(expected_rollout_distribution(0, 7).is_err());
        assert!(expected_rollout_distribution(50, 0).is_err());
        assert!(expected_rollout_distribution(50, 15).is_err());

        geo.remove("rollout-day-msg_1-rollout-2=Day 2: 3 invitations, 7 total");
        assert!(parse_rendered_rollout_days(&geo, "msg_1-rollout").is_err());
    }

    #[test]
    fn validates_exact_surface_steps_for_05_06_16_and_remapped_49_117() {
        let dir = temp_dir("exact-05-06-16");
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let raw = serde_json::json!({
            "version": 1,
            "origin": "http://127.0.0.1:4199",
            "projectDir": project,
            "journey": "all-grouped",
            "viewport": "950x816",
            "theme": "dark",
            "steps": ["connect", "focus", "timeline", "activity", "quick-settings", "token-usage-dock"]
        })
        .to_string();
        let spec = parse_and_validate_spec(&raw, None).expect("spec should validate");
        assert_eq!(
            spec.steps,
            vec![
                StepId::Connect,
                StepId::Focus,
                StepId::Timeline,
                StepId::Activity,
                StepId::QuickSettings,
                StepId::TokenUsageDock,
            ]
        );
        assert_eq!(StepId::QuickSettings.as_str(), "quick-settings");
        assert_eq!(StepId::QuickSettings.screen_ids(), &["#06"]);
        assert_eq!(StepId::TokenUsageDock.as_str(), "token-usage-dock");
        assert_eq!(StepId::TokenUsageDock.screen_ids(), &["#16"]);
        assert_eq!(StepId::Settings.screen_ids(), &["#49"]);
        assert_eq!(StepId::Usage.screen_ids(), &["#117"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn require_single_new_saved_rejects_missing_and_multiple() {
        let mut before = std::collections::BTreeSet::new();
        before.insert(1);
        assert!(require_single_new_saved(&before, &before, "msg_19-beta").is_err());

        let mut two = before.clone();
        two.insert(2);
        two.insert(3);
        assert!(require_single_new_saved(&before, &two, "msg_19-beta").is_err());

        let mut one = before.clone();
        one.insert(2);
        assert_eq!(
            require_single_new_saved(&before, &one, "msg_19-beta").unwrap(),
            2
        );
    }

    #[test]
    fn select_target_control_probe_prefers_rollout_slider_and_allows_nonrollout_05b() {
        let mut geo = BTreeMap::new();
        geo.insert("option-msg_a-mode-fast".into(), [0., 0., 10., 10.]);
        geo.insert("slider-msg_a-other".into(), [0., 0., 10., 10.]);
        geo.insert("rollout-panel-msg_19-beta".into(), [0., 0., 10., 10.]);
        geo.insert("slider-msg_19-beta-days".into(), [0., 0., 10., 10.]);
        geo.insert("slider-msg_19-beta-people".into(), [0., 0., 10., 10.]);
        assert_eq!(
            select_target_control_probe(&geo, true).unwrap().as_deref(),
            Some("slider-msg_19-beta-people")
        );

        let mut no_rollout_slider = BTreeMap::new();
        no_rollout_slider.insert("option-msg_a-mode-fast".into(), [0., 0., 10., 10.]);
        no_rollout_slider.insert("rollout-panel-msg_19-beta".into(), [0., 0., 10., 10.]);
        assert!(select_target_control_probe(&no_rollout_slider, true).is_err());

        let mut nonrollout = BTreeMap::new();
        nonrollout.insert("option-msg_05b-mode-fast".into(), [0., 0., 10., 10.]);
        assert_eq!(
            select_target_control_probe(&nonrollout, false)
                .unwrap()
                .as_deref(),
            Some("option-msg_05b-mode-fast")
        );
    }

    #[test]
    fn verify_save_restore_roundtrip_checks_separate_after_save_and_after_mutate_timeline() {
        let mut saved_vals = BTreeMap::new();
        saved_vals.insert("earliest".into(), "8".into());
        let mut mutated_vals = BTreeMap::new();
        mutated_vals.insert("earliest".into(), "4".into());

        let before_tl = BTreeMap::new();
        let mut after_save_tl = BTreeMap::new();
        after_save_tl.insert(
            "timeline-saved-msg_19-rollout-1=8 · 7".into(),
            [0., 0., 10., 10.],
        );
        let mut after_mutate_tl_bad = BTreeMap::new();
        after_mutate_tl_bad.insert(
            "timeline-saved-msg_19-rollout-1=4 · 7".into(),
            [0., 0., 10., 10.],
        );
        let mut after_mutate_focus = BTreeMap::new();
        after_mutate_focus.insert(
            "readout-msg_19-rollout-earliest=4".into(),
            [0., 0., 10., 10.],
        );
        let mut after_restore_focus = BTreeMap::new();
        after_restore_focus.insert(
            "readout-msg_19-rollout-earliest=8".into(),
            [0., 0., 10., 10.],
        );

        assert!(
            verify_save_restore_roundtrip(
                RoundtripSnapshots {
                    before_save_timeline: &before_tl,
                    after_save_timeline: &before_tl,
                    after_mutate_focus: &after_mutate_focus,
                    after_mutate_timeline: &after_save_tl,
                    after_restore_focus: &after_restore_focus,
                },
                "msg_19-rollout",
                "readout-",
                &saved_vals,
                &mutated_vals,
            )
            .is_err()
        );
        assert!(
            verify_save_restore_roundtrip(
                RoundtripSnapshots {
                    before_save_timeline: &before_tl,
                    after_save_timeline: &after_save_tl,
                    after_mutate_focus: &after_mutate_focus,
                    after_mutate_timeline: &after_mutate_tl_bad,
                    after_restore_focus: &after_restore_focus,
                },
                "msg_19-rollout",
                "readout-",
                &saved_vals,
                &mutated_vals,
            )
            .is_err()
        );
    }

    #[test]
    fn finalize_expected_controls_uses_restored_readouts_not_mutated_delta() {
        let mut mutated = BTreeMap::new();
        mutated.insert("earliest".into(), "4".into());
        let delta = ControlDeltaEvidence {
            block_key: "msg_19-rollout".into(),
            is_rollout: true,
            input_changes: vec![],
            readout_changes: vec![],
            after_readouts: mutated,
        };
        let mut restored_geo = BTreeMap::new();
        restored_geo.insert(
            "readout-msg_19-rollout-earliest=8".into(),
            [0., 0., 10., 10.],
        );
        let final_expected = finalize_expected_controls(delta, Some(&restored_geo)).unwrap();
        assert_eq!(
            final_expected
                .after_readouts
                .get("earliest")
                .map(String::as_str),
            Some("8")
        );
    }

    #[test]
    fn expect_rollout_spec_rejects_wrong_block_even_with_valid_nonrollout_controls() {
        let dir = temp_dir("expect-rollout-spec");
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();

        let rollout_raw = serde_json::json!({
            "version": 1,
            "origin": "http://127.0.0.1:4199",
            "projectDir": project,
            "journey": "all-grouped",
            "viewport": "950x816",
            "theme": "dark",
            "expectIntelligent": true,
            "expectRollout": true,
            "steps": ["connect", "focus", "intelligent-controls"]
        })
        .to_string();
        let rollout_spec =
            parse_and_validate_spec(&rollout_raw, None).expect("rollout spec should validate");
        assert!(rollout_spec.expect_rollout);

        let mut bike_only_geo = BTreeMap::new();
        bike_only_geo.insert("intelligent-msg_18-pure-bike".into(), [0., 0., 10., 10.]);
        bike_only_geo.insert("slider-msg_18-pure-bike-gears".into(), [0., 0., 10., 10.]);
        assert!(select_target_control_probe(&bike_only_geo, rollout_spec.expect_rollout).is_err());

        let general_raw = serde_json::json!({
            "version": 1,
            "origin": "http://127.0.0.1:4199",
            "projectDir": project,
            "journey": "all-grouped",
            "viewport": "950x816",
            "theme": "dark",
            "expectIntelligent": true,
            "steps": ["connect", "focus", "intelligent-controls"]
        })
        .to_string();
        let general_spec =
            parse_and_validate_spec(&general_raw, None).expect("general spec should validate");
        assert!(!general_spec.expect_rollout);
        assert_eq!(
            select_target_control_probe(&bike_only_geo, general_spec.expect_rollout)
                .unwrap()
                .as_deref(),
            Some("slider-msg_18-pure-bike-gears")
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
