use std::path::Path;

use crate::keyboard::{self, Change, Modifier, Overrides};
use crate::presentation::{Presentation, PresentationChange};

const UNSAVED: &str = "Shortcuts apply to this window but could not be saved.";

fn stored(file: &Path, key: &str) -> Result<Option<String>, ()> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    match ycoding_jsonc::parse(text.trim_start_matches('\u{feff}')).map_err(|_| ())? {
        ycoding_schema::JsonValue::Object(object) => {
            Ok(object.get(&key.into()).map(ycoding_schema::stringify_json))
        }
        _ => Err(()),
    }
}

pub fn load_shortcuts(file: &Path) -> Overrides {
    keyboard::parse_overrides(stored(file, "keybindings").ok().flatten().as_deref())
}

pub fn load_presentation(file: &Path) -> (Presentation, Option<&'static str>) {
    let value = stored(file, "presentation").and_then(|value| {
        value
            .map(|raw| {
                if raw.len() > 4096 {
                    return Err(());
                }
                serde_json::from_str::<serde_json::Value>(&raw)
                    .map_err(|_| ())
                    .and_then(|value| {
                        if value.is_object() {
                            Ok(value)
                        } else {
                            Err(())
                        }
                    })
            })
            .transpose()
    });
    match value {
        Ok(value) => (Presentation::parse(value.as_ref()), None),
        Err(()) => (
            Presentation::default(),
            Some("The saved display preferences could not be read."),
        ),
    }
}

pub fn save_presentation(
    file: &Path,
    current: Presentation,
    change: PresentationChange,
) -> (Presentation, Option<&'static str>) {
    let next = change.apply(current);
    let saved = ycoding_schema::parse_json(&next.to_json().to_string())
        .map_err(|error| error.to_string())
        .and_then(|value| ycoding_jsonc::edit_file(file, &[(vec!["presentation".into()], value)]));
    (next, saved.err().map(|_| change.unsaved()))
}

pub fn load_stashes(file: &Path) -> Vec<crate::stash::Stash> {
    let value = stored(file, "stashes")
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    crate::stash::parse(value.as_ref())
}

pub fn save_stashes(file: &Path, entries: &[crate::stash::Stash]) -> Result<(), String> {
    let value = ycoding_schema::parse_json(&crate::stash::to_json(entries).to_string())
        .map_err(|error| error.to_string())?;
    ycoding_jsonc::edit_file(file, &[(vec!["stashes".into()], value)]).map(drop)
}

pub fn save_shortcut(
    file: &Path,
    current: &Overrides,
    action: &str,
    change: Change,
) -> Result<(Overrides, Option<&'static str>), String> {
    let next = keyboard::apply_binding(current, action, change)?;
    let stored = serde_json::Value::Object(
        next.iter()
            .map(|(action, binding)| {
                let value = binding.as_ref().map_or(serde_json::Value::Null, |binding| {
                    serde_json::json!({"key": binding.key, "modifier": modifier(binding.modifier)})
                });
                ((*action).to_owned(), value)
            })
            .collect(),
    );
    let saved = ycoding_schema::parse_json(&stored.to_string())
        .map_err(|error| error.to_string())
        .and_then(|value| ycoding_jsonc::edit_file(file, &[(vec!["keybindings".into()], value)]));
    Ok((next, saved.err().map(|_| UNSAVED)))
}

fn modifier(value: Modifier) -> &'static str {
    match value {
        Modifier::Primary => "primary",
        Modifier::PrimaryShift => "primary-shift",
        Modifier::Control => "control",
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::{load_presentation, load_shortcuts, save_presentation, save_shortcut};
    use crate::keyboard::{Binding, Change, Modifier};
    use crate::presentation::{Grouping, Presentation, PresentationChange};
    use std::{fs, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str, text: Option<&str>) -> Self {
            let directory = std::env::temp_dir().join(format!(
                "ycoding-desktop-settings-{name}-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&directory);
            fs::create_dir_all(&directory).unwrap();
            if let Some(text) = text {
                fs::write(directory.join("settings.json"), text).unwrap();
            }
            Self(directory)
        }

        fn file(&self) -> PathBuf {
            self.0.join("settings.json")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn bind(key: &str, modifier: Modifier) -> Change {
        Change::Bind(Binding {
            key: key.into(),
            modifier,
        })
    }

    #[test]
    fn saved_jsonc_overrides_load_and_invalid_entries_are_dropped() {
        let fixture = Fixture::new(
            "load",
            Some(
                "{\n  // mine\n  \"keybindings\": {\n    \"new\": { \"key\": \"Y\", \"modifier\": \"primary-shift\" },\n    \"palette\": null,\n    \"unknown\": null,\n  },\n}\n",
            ),
        );
        let overrides = load_shortcuts(&fixture.file());
        assert_eq!(
            overrides.get("new"),
            Some(&Some(Binding {
                key: "Y".into(),
                modifier: Modifier::PrimaryShift
            }))
        );
        assert_eq!(overrides.get("palette"), Some(&None));
        assert_eq!(overrides.len(), 2);
        for text in [None, Some("not json"), Some("{\"keybindings\": []}")] {
            assert!(load_shortcuts(&Fixture::new("empty", text).file()).is_empty());
        }
    }

    #[test]
    fn saving_a_shortcut_keeps_comments_and_reset_removes_it() {
        let fixture = Fixture::new(
            "save",
            Some("{\n  // Desktop settings\n  \"keybindings\": {},\n}\n"),
        );
        let file = fixture.file();
        let (overrides, notice) = save_shortcut(
            &file,
            &load_shortcuts(&file),
            "new",
            bind("Y", Modifier::PrimaryShift),
        )
        .unwrap();
        assert_eq!(notice, None);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "{\n  // Desktop settings\n  \"keybindings\": {\"new\":{\"key\":\"Y\",\"modifier\":\"primary-shift\"}},\n}\n"
        );
        assert_eq!(load_shortcuts(&file), overrides);
        let (overrides, _) = save_shortcut(&file, &overrides, "palette", Change::Unbind).unwrap();
        let (overrides, _) = save_shortcut(&file, &overrides, "new", Change::Reset).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "{\n  // Desktop settings\n  \"keybindings\": {\"palette\":null},\n}\n"
        );
        assert_eq!(load_shortcuts(&file), overrides);
    }

    #[test]
    fn a_rejected_change_writes_nothing_and_a_failed_save_still_applies() {
        let fixture = Fixture::new("reject", None);
        let file = fixture.file();
        assert_eq!(
            save_shortcut(&file, &Default::default(), "missing", Change::Unbind).unwrap_err(),
            "\"missing\" is not a Desktop command."
        );
        assert!(!file.exists());
        fs::write(&file, "{ broken").unwrap();
        let (overrides, notice) =
            save_shortcut(&file, &Default::default(), "palette", Change::Unbind).unwrap();
        assert_eq!(overrides.get("palette"), Some(&None));
        assert_eq!(
            notice,
            Some("Shortcuts apply to this window but could not be saved.")
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ broken");
    }

    #[test]
    fn presentation_saves_in_place_and_reloads() {
        let fixture = Fixture::new(
            "presentation",
            Some("{\n  // Desktop settings\n  \"keybindings\": {},\n}\n"),
        );
        let file = fixture.file();
        assert_eq!(load_presentation(&file), (Presentation::default(), None));
        let (next, notice) = save_presentation(
            &file,
            load_presentation(&file).0,
            PresentationChange::Theme("onedark-pro"),
        );
        assert_eq!(notice, None);
        let (next, _) = save_presentation(
            &file,
            next,
            PresentationChange::Grouping(Grouping::Separate),
        );
        let (next, notice) = save_presentation(&file, next, PresentationChange::Animations(false));
        assert_eq!(notice, None);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("{\n  // Desktop settings\n  \"keybindings\": {},"));
        assert!(text.contains("\"presentation\""));
        assert_eq!(load_presentation(&file), (next, None));
        assert!(!next.animations);
        assert_eq!(next.theme, "onedark-pro");
        assert_eq!(next.grouping, Grouping::Separate);
    }

    #[test]
    fn saved_session_display_controls_feed_projection_and_companion_launch() {
        use crate::{
            presentation::CompanionLaunch,
            ui::{Message, MessagePart},
            view::{TranscriptBlock, transcript_blocks},
        };

        let fixture = Fixture::new("session-display", None);
        let file = fixture.file();
        let message = Message {
            id: "msg_synthetic".into(),
            created: 1,
            streaming: false,
            author: "Build".into(),
            text: String::new(),
            from_user: false,
            delivery: crate::ui::DeliveryStatus::Sent,
            parts: vec![
                MessagePart::Reasoning("Synthetic thought".into()),
                MessagePart::Tool {
                    id: "call_first".into(),
                    name: "first".into(),
                    status: "completed".into(),
                    input: "{}".into(),
                    content: vec![],
                    executed: None,
                    time: crate::ui::ToolTime::default(),
                    structured: None,
                    result: None,
                    error: None,
                },
                MessagePart::Tool {
                    id: "call_second".into(),
                    name: "second".into(),
                    status: "completed".into(),
                    input: "{}".into(),
                    content: vec![],
                    executed: None,
                    time: crate::ui::ToolTime::default(),
                    structured: None,
                    result: None,
                    error: None,
                },
            ],
            rating: None,
        };
        let (mut state, notice) = load_presentation(&file);
        assert!(notice.is_none());
        assert!(!state.thinking);
        assert!(matches!(
            &transcript_blocks(&message, state)[..],
            [
                TranscriptBlock::Reasoning { .. },
                TranscriptBlock::Tools { .. }
            ]
        ));

        for choice in [
            PresentationChange::Thinking(true),
            PresentationChange::Grouping(Grouping::Separate),
            PresentationChange::CompanionLaunch(CompanionLaunch::Hide),
        ] {
            let (next, notice) = save_presentation(&file, state, choice);
            assert!(notice.is_none());
            state = next;
        }

        let (loaded, notice) = load_presentation(&file);
        assert!(notice.is_none());
        assert_eq!(loaded, state);
        assert!(loaded.thinking);
        assert!(!loaded.startup_companion_open(1440.));
        assert!(matches!(
            &transcript_blocks(&message, loaded)[..],
            [
                TranscriptBlock::Reasoning { text, .. },
                TranscriptBlock::Tools { .. },
                TranscriptBlock::Tools { .. },
            ] if text == "Synthetic thought"
        ));
        let (opened, notice) =
            save_presentation(&file, loaded, PresentationChange::Companion(true));
        assert!(notice.is_none());
        assert_eq!(load_presentation(&file), (opened, None));
        assert!(opened.startup_companion_open(780.));
        assert!(!opened.startup_companion_open(779.));
        let (closed, notice) =
            save_presentation(&file, opened, PresentationChange::Companion(false));
        assert!(notice.is_none());
        assert_eq!(load_presentation(&file), (closed, None));
        assert_eq!(closed, loaded);

        fs::write(&file, "{ broken").unwrap();
        let (window_state, notice) =
            save_presentation(&file, closed, PresentationChange::Thinking(false));
        assert!(!window_state.thinking);
        assert_eq!(notice, Some(PresentationChange::Thinking(false).unsaved()));
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ broken");
    }

    #[test]
    fn unreadable_presentation_defaults_and_a_failed_save_still_applies() {
        let fixture = Fixture::new("presentation-broken", Some("{ broken"));
        let file = fixture.file();
        assert_eq!(
            load_presentation(&file),
            (
                Presentation::default(),
                Some("The saved display preferences could not be read.")
            )
        );
        let (next, notice) = save_presentation(
            &file,
            Presentation::default(),
            PresentationChange::Animations(false),
        );
        assert!(!next.animations);
        assert_eq!(
            notice,
            Some("Motion changed for this window; the preference could not be saved.")
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ broken");
        fs::write(
            &file,
            "{\"presentation\": {\"theme\": \"dark\", \"thinking\": \"show\"}}",
        )
        .unwrap();
        let (loaded, notice) = load_presentation(&file);
        assert_eq!(notice, None);
        assert_eq!(loaded.theme, "dark");
        assert!(loaded.thinking);
    }

    #[test]
    fn stashes_save_beside_other_settings() {
        use crate::stash::{Stash, push};
        let fixture = Fixture::new(
            "stashes",
            Some("{\n  // mine\n  \"presentation\": {\"theme\": \"dark\"},\n}\n"),
        );
        let file = fixture.file();
        assert!(super::load_stashes(&file).is_empty());
        let entries = push(
            &[],
            Stash {
                id: "a".into(),
                text: "draft".into(),
                directory: Some("/srv".into()),
                created_at: 3,
                pastes: Vec::new(),
                picks: Vec::new(),
            },
        );
        super::save_stashes(&file, &entries).unwrap();
        assert_eq!(super::load_stashes(&file), entries);
        assert_eq!(load_presentation(&file).0.theme, "dark");
        assert!(fs::read_to_string(&file).unwrap().contains("// mine"));
        fs::write(&file, "{ broken").unwrap();
        assert!(super::save_stashes(&file, &entries).is_err());
    }
}

use crate::{
    ui::{
        AgentSettings, AtRevision, Autonomy, AutonomyModes, BackendSettings, BackendSettingsChange,
        ExecutionMode, IntegrationSwitches, KeepAwake, LatencySample, ModelSource, Read,
        SavedPermission, SessionDefaults,
    },
    workspace::{
        INVALID_DATA, Lease, Source, Workspace, WorkspaceError, array, field, location_request,
        machine, not_confirmed, not_sent, optional_text, text,
    },
};
use serde_json::{Value, json};

const NOTICE_VERSION: u8 = 1;
const TELEMETRY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const SETTINGS_CHANGED: &str =
    "The settings change could not be confirmed. Refresh settings before retrying.";

fn awake(value: &Value) -> Result<KeepAwake, WorkspaceError> {
    let state = text(value, "state")?;
    if !matches!(state, "on" | "off" | "unsupported" | "error") {
        return Err(INVALID_DATA);
    }
    let manual = value["manual"].as_bool().or(match state {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    });
    Ok(KeepAwake {
        state: state.into(),
        manual,
        defer_hold: value["deferHold"].as_bool(),
        message: value["message"]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned),
    })
}

fn consent(value: &Value) -> Result<Option<bool>, WorkspaceError> {
    if value["noticeVersion"].as_f64() != Some(f64::from(NOTICE_VERSION)) {
        return Err(INVALID_DATA);
    }
    if value.get("consent").is_none_or(Value::is_null) {
        return Ok(None);
    }
    let consent = &value["consent"];
    if consent["noticeVersion"].as_f64() != Some(f64::from(NOTICE_VERSION)) {
        return Err(INVALID_DATA);
    }
    consent["enabled"].as_bool().map(Some).ok_or(INVALID_DATA)
}

fn latency(value: &Value) -> Result<Vec<LatencySample>, WorkspaceError> {
    array(field(value, "data")?)?
        .iter()
        .take(10)
        .map(|entry| {
            let sample = field(entry, "sample")?;
            Ok(LatencySample {
                kind: text(sample, "kind")?.into(),
                duration_ms: sample["durationMs"].as_f64().filter(|value| *value >= 0.0),
            })
        })
        .collect()
}

fn saved(value: &Value) -> Result<Vec<SavedPermission>, WorkspaceError> {
    array(value)?
        .iter()
        .map(|row| {
            Ok(SavedPermission {
                id: text(row, "id")?.into(),
                action: text(row, "action")?.into(),
                resource: text(row, "resource")?.into(),
            })
        })
        .collect()
}

fn local_source(source: &ModelSource) -> Source {
    match source {
        ModelSource::Directory(directory) => Source::Directory(directory.clone()),
        ModelSource::Session(id) => Source::Session(id.clone()),
    }
}

async fn read_saved_permissions(
    workspace: &Workspace,
    lease: &Lease,
    source: &ModelSource,
) -> Result<(ycoding_protocol::v5::scope::Target, Vec<SavedPermission>), WorkspaceError> {
    let (directory, placement) = workspace
        .read_source_at(lease, &local_source(source))
        .await?;
    let (scope, location) = location_request(&directory, placement.as_deref());
    let mut project = None;
    if let Some(placement) = placement {
        let response = workspace
            .read(
                lease,
                "location.get",
                scope.clone(),
                json!({"query":location}),
            )
            .await?;
        let info = field(&response, "data")?;
        if text(info, "directory")? != directory
            || optional_text(info, "workspaceID")?.as_deref() != Some(placement.as_str())
        {
            return Err(INVALID_DATA);
        }
        let id = text(field(info, "project")?, "id")?;
        if id.is_empty() {
            return Err(INVALID_DATA);
        }
        project = Some(id.to_owned());
    }
    let query = project
        .as_ref()
        .map_or_else(|| json!({}), |id| json!({"projectID":id}));
    let response = workspace
        .read(
            lease,
            "permission.saved.list",
            scope.clone(),
            json!({"query":query}),
        )
        .await?;
    let rows = field(&response, "data")?;
    if let Some(project) = &project {
        for row in array(rows)? {
            if text(row, "projectID")? != project {
                return Err(INVALID_DATA);
            }
        }
    }
    Ok((scope, saved(rows)?))
}

fn read<T>(result: Result<T, WorkspaceError>) -> Read<T> {
    match result {
        Ok(value) => Read::Ready(value),
        Err(error) => Read::Failed(error.to_string()),
    }
}

pub(crate) async fn backend(
    workspace: &Workspace,
    revision: u64,
    source: ModelSource,
) -> Result<AtRevision<BackendSettings>, WorkspaceError> {
    let lease = workspace.lease(Some(revision), false)?;
    let permissions = async {
        read_saved_permissions(workspace, &lease, &source)
            .await
            .map(|(_, rules)| rules)
    };
    let timed_keep_awake = async {
        let sent = std::time::Instant::now();
        let reply = workspace
            .read(&lease, "keepAwake.get", machine(), json!({}))
            .await;
        let elapsed = u64::try_from(sent.elapsed().as_millis()).unwrap_or(u64::MAX);
        let round_trip = reply.is_ok().then_some(elapsed);
        (reply, round_trip)
    };
    let (
        (keep_awake, round_trip_ms),
        quota_refresh,
        telemetry,
        saved_permissions,
        monitoring,
        integration,
        agent,
        defaults,
    ) = futures_util::join!(
        timed_keep_awake,
        crate::quota_interval::read(workspace, &lease),
        workspace.read(&lease, "telemetry.consent.get", machine(), json!({})),
        permissions,
        crate::runtime::timeout(
            TELEMETRY_READ_TIMEOUT,
            workspace.read(&lease, "monitoring.get", machine(), json!({}))
        ),
        workspace.read(&lease, "integration.switches.get", global(), json!({})),
        workspace.read(&lease, "agent.settings.get", global(), json!({})),
        workspace.read(
            &lease,
            "autonomyDefaults.get",
            machine(),
            json!({"query":{"includeExecution":true}})
        )
    );
    let keep_awake = keep_awake.and_then(|reply| awake(field(&reply, "data")?));
    let telemetry = telemetry.and_then(|reply| consent(field(&reply, "data")?));
    let samples = if matches!(telemetry, Ok(Some(true))) {
        read(
            crate::runtime::timeout(
                TELEMETRY_READ_TIMEOUT,
                workspace.read(
                    &lease,
                    "telemetry.list",
                    machine(),
                    json!({"query":{"limit":10}}),
                ),
            )
            .await
            .map_err(|_| WorkspaceError::Read("Telemetry samples could not be read."))
            .flatten()
            .and_then(|reply| latency(field(&reply, "data")?)),
        )
    } else {
        Read::Unavailable
    };
    workspace.lease(Some(revision), false)?;
    Ok(AtRevision {
        revision,
        value: BackendSettings {
            source,
            round_trip_ms,
            runtime_kind: read(
                agent
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|reply| runtime_kind(field(reply, "data")?)),
            ),
            session_defaults: read(
                defaults.and_then(|reply| session_defaults(field(&reply, "data")?)),
            ),
            agent_settings: read(agent.and_then(|reply| agent_settings(field(&reply, "data")?))),
            keep_awake: read(keep_awake),
            switches: read(integration.and_then(|reply| switches(field(&reply, "data")?))),
            quota_refresh: read(quota_refresh),
            telemetry: read(telemetry),
            samples,
            monitoring: read(
                monitoring
                    .map_err(|_| WorkspaceError::Read("Operational monitoring timed out."))
                    .and_then(|result| result)
                    .and_then(|reply| field(&reply, "data").map(ycoding_client::monitoring::lines)),
            ),
            saved_permissions: read(saved_permissions),
        },
    })
}

fn agent_settings(value: &Value) -> Result<AgentSettings, WorkspaceError> {
    Ok(AgentSettings {
        default_agent: text(value, "defaultAgent")?.into(),
        skills: value["skills"].as_bool().ok_or(INVALID_DATA)?,
        memory: value["memory"].as_bool().ok_or(INVALID_DATA)?,
    })
}

fn agent_change(change: &BackendSettingsChange) -> Value {
    match change {
        BackendSettingsChange::DefaultAgent(agent) => json!({"defaultAgent":agent}),
        BackendSettingsChange::SkillActivation(enabled) => json!({"skills":enabled}),
        BackendSettingsChange::ProjectMemory(enabled) => json!({"memory":enabled}),
        _ => json!({"defaultAgent":"god","skills":true,"memory":true}),
    }
}

fn session_defaults(value: &Value) -> Result<SessionDefaults, WorkspaceError> {
    Ok(SessionDefaults {
        modes: AutonomyModes::reported([
            text(value, "permissions")?,
            text(value, "guardrails")?,
            text(value, "answers")?,
        ])
        .ok_or(INVALID_DATA)?,
        execution: match value["execution"].as_str() {
            Some("sandboxed") => Some(ExecutionMode::Sandboxed),
            Some("full_access") => Some(ExecutionMode::FullAccess),
            _ => None,
        },
    })
}

fn default_change(change: &BackendSettingsChange) -> Value {
    match change {
        BackendSettingsChange::AutonomyDefault(on) => {
            let mode = if *on { "approve_for_me" } else { "manual" };
            json!({"permissions":mode,"guardrails":mode,"answers":mode})
        }
        BackendSettingsChange::SandboxDefault(on) => {
            json!({"execution":if *on { "sandboxed" } else { "full_access" }})
        }
        _ => json!({}),
    }
}

fn global() -> ycoding_protocol::v5::scope::Target {
    ycoding_protocol::v5::scope::Target::Global(Default::default())
}

fn runtime_kind(value: &serde_json::Value) -> Result<String, WorkspaceError> {
    value["runtime"]
        .as_str()
        .map(str::to_owned)
        .ok_or(WorkspaceError::Read("The runtime kind was not reported."))
}

fn switches(value: &serde_json::Value) -> Result<IntegrationSwitches, WorkspaceError> {
    value["plugins"]
        .as_bool()
        .zip(value["mcpServers"].as_bool())
        .map(|(plugins, mcp_servers)| IntegrationSwitches {
            plugins,
            mcp_servers,
        })
        .ok_or(WorkspaceError::Read("The switches could not be read."))
}

pub fn allows_backend_change(settings: &BackendSettings, change: &BackendSettingsChange) -> bool {
    match change {
        BackendSettingsChange::KeepAwake(enabled) => matches!(&settings.keep_awake,
            Read::Ready(awake) if matches!(awake.state.as_str(), "off" | "on") && awake.manual == Some(!enabled)),
        BackendSettingsChange::Telemetry(enabled) => matches!(settings.telemetry,
            Read::Ready(current) if current != Some(*enabled)),
        BackendSettingsChange::RemovePermission(id) => matches!(&settings.saved_permissions,
            Read::Ready(rules) if rules.iter().any(|rule| &rule.id == id)),
        BackendSettingsChange::Plugins(enabled) => matches!(settings.switches,
            Read::Ready(current) if current.plugins != *enabled),
        BackendSettingsChange::McpServers(enabled) => matches!(settings.switches,
            Read::Ready(current) if current.mcp_servers != *enabled),
        BackendSettingsChange::DefaultAgent(agent) => matches!(&settings.agent_settings,
            Read::Ready(current) if &current.default_agent != agent && !agent.is_empty()),
        BackendSettingsChange::SkillActivation(enabled) => matches!(&settings.agent_settings,
            Read::Ready(current) if current.skills != *enabled),
        BackendSettingsChange::ProjectMemory(enabled) => matches!(&settings.agent_settings,
            Read::Ready(current) if current.memory != *enabled),
        BackendSettingsChange::AgentDefaults => {
            matches!(&settings.agent_settings, Read::Ready(_))
        }
        BackendSettingsChange::AutonomyDefault(on) => matches!(&settings.session_defaults,
            Read::Ready(current)
                if current.modes.0.iter().any(|mode| *mode != Autonomy::Manual) != *on),
        BackendSettingsChange::SandboxDefault(on) => matches!(&settings.session_defaults,
            Read::Ready(current) if current.execution.is_some_and(
                |mode| (mode == ExecutionMode::Sandboxed) != *on)),
        BackendSettingsChange::QuotaRefreshInterval(seconds) => {
            crate::quota_interval::allows_local_change(
                Some(crate::ui::Mode::Own),
                &settings.quota_refresh,
                *seconds,
            )
        }
    }
}

pub(crate) async fn apply_backend_change(
    workspace: &Workspace,
    revision: u64,
    source: &ModelSource,
    change: BackendSettingsChange,
) -> Result<(), WorkspaceError> {
    let lease = workspace.lease(Some(revision), true)?;
    match change {
        BackendSettingsChange::Plugins(enabled) => {
            let result = workspace
                .mutate(
                    &lease,
                    "integration.switches.set",
                    global(),
                    json!({"payload":{"plugins":enabled}}),
                )
                .await?;
            let data = field(&result, "data").map_err(not_confirmed)?;
            if data["plugins"].as_bool() != Some(enabled) {
                return Err(WorkspaceError::NotConfirmed(SETTINGS_CHANGED));
            }
        }
        BackendSettingsChange::McpServers(enabled) => {
            let result = workspace
                .mutate(
                    &lease,
                    "integration.switches.set",
                    global(),
                    json!({"payload":{"mcpServers":enabled}}),
                )
                .await?;
            let data = field(&result, "data").map_err(not_confirmed)?;
            if data["mcpServers"].as_bool() != Some(enabled) {
                return Err(WorkspaceError::NotConfirmed(SETTINGS_CHANGED));
            }
        }
        change @ (BackendSettingsChange::DefaultAgent(_)
        | BackendSettingsChange::SkillActivation(_)
        | BackendSettingsChange::ProjectMemory(_)
        | BackendSettingsChange::AgentDefaults) => {
            let payload = agent_change(&change);
            let result = workspace
                .mutate(
                    &lease,
                    "agent.settings.set",
                    global(),
                    json!({"payload":payload}),
                )
                .await?;
            let data = field(&result, "data").map_err(not_confirmed)?;
            if agent_change(&change)
                .as_object()
                .is_none_or(|sent| sent.iter().any(|(key, value)| &data[key] != value))
            {
                return Err(WorkspaceError::NotConfirmed(SETTINGS_CHANGED));
            }
        }
        change @ (BackendSettingsChange::AutonomyDefault(_)
        | BackendSettingsChange::SandboxDefault(_)) => {
            let sent = default_change(&change);
            let mut payload = sent.clone();
            payload["includeExecution"] = json!(true);
            let result = workspace
                .mutate(
                    &lease,
                    "autonomyDefaults.set",
                    machine(),
                    json!({"payload":payload}),
                )
                .await?;
            let data = field(&result, "data").map_err(not_confirmed)?;
            if sent
                .as_object()
                .is_none_or(|sent| sent.iter().any(|(key, value)| &data[key] != value))
            {
                return Err(WorkspaceError::NotConfirmed(SETTINGS_CHANGED));
            }
        }
        BackendSettingsChange::KeepAwake(enabled) => {
            let result = workspace
                .mutate(
                    &lease,
                    "keepAwake.set",
                    machine(),
                    json!({"payload":{"enabled":enabled}}),
                )
                .await?;
            let result =
                awake(field(&result, "data").map_err(not_confirmed)?).map_err(not_confirmed)?;
            if result.state != "unsupported"
                && (!matches!(result.state.as_str(), "on" | "off")
                    || result.manual != Some(enabled))
            {
                return Err(WorkspaceError::NotConfirmed(SETTINGS_CHANGED));
            }
        }
        BackendSettingsChange::Telemetry(enabled) => {
            let result = workspace
                .mutate(
                    &lease,
                    "telemetry.consent.set",
                    machine(),
                    json!({"payload":{"enabled":enabled,"noticeVersion":NOTICE_VERSION}}),
                )
                .await?;
            let data = field(&result, "data").map_err(not_confirmed)?;
            if data["enabled"].as_bool() != Some(enabled)
                || data["noticeVersion"].as_f64() != Some(f64::from(NOTICE_VERSION))
            {
                return Err(WorkspaceError::NotConfirmed(SETTINGS_CHANGED));
            }
        }
        BackendSettingsChange::RemovePermission(id) => {
            // The operation deletes a globally unique rule ID by design. Fence it
            // against the freshly resolved Location's project before sending.
            let (scope, rules) = read_saved_permissions(workspace, &lease, source)
                .await
                .map_err(not_sent)?;
            if !rules.iter().any(|rule| rule.id == id) {
                return Err(WorkspaceError::NotSent(
                    "The saved permission is no longer listed for this Location.",
                ));
            }
            workspace
                .mutate(
                    &lease,
                    "permission.saved.remove",
                    scope,
                    json!({"params":{"id":id}}),
                )
                .await?;
        }
        BackendSettingsChange::QuotaRefreshInterval(seconds) => {
            crate::quota_interval::write(workspace, revision, seconds).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod monitoring_presentation_tests {
    use serde_json::json;
    use ycoding_client::monitoring::lines;

    #[test]
    fn reports_live_history_and_missing_optional_values() {
        let lines = lines(&json!({"scope":"machine", "live":{"state":"stalled", "observedAtMs":12}, "historical":{"availability":"stale", "rows":[{"metric":"queue", "samples":3, "mean":2.0, "unit":"ms"}]}, "provider":{"availability":"fresh", "completed":2}})).join("\n");
        assert!(lines.contains("state: stalled"));
        assert!(lines.contains("availability: stale"));
        assert!(lines.contains("retained samples: 3"));
        assert!(lines.contains("unit: ms"));
        assert!(lines.contains("completed: 2"));
        assert!(!lines.contains("failed:"));
        assert!(lines.contains("Incident count: 0"));
        assert!(!lines.contains("p95:"));
        assert!(!lines.contains("non-OK samples:"));
    }

    #[test]
    fn displays_recorded_task_states_and_partial_capture_separately() {
        let lines = lines(&json!({
            "scope": "machine", "live": {"state": "healthy", "observedAtMs": 30},
            "historical": {"availability": "fresh", "droppedSamples": 7, "regressions": [{
                "metric": "snapshot_lookup", "baselineVersion": "1", "matchedHours": 2,
                "baselineSamples": 42, "currentSamples": 38, "changeFraction": 0.27
            }]},
            "tasks": {"availability": "stale", "samples": 5, "completed": 2, "lost": 0},
        }))
        .join(
            "
",
        );
        assert!(lines.contains("generation-wide dropped samples: 7"));
        assert!(lines.contains("Partial generation capture; window loss unknown"));
        assert!(lines.contains("Regression hypothesis: metric: snapshot_lookup"));
        assert!(lines.contains("Change: 27.0% · Not a causal finding"));
        assert!(lines.contains("retained tasks created in window: 5"));
        assert!(lines.contains("recorded completed: 2 · recorded lost: 0"));
        assert!(!lines.contains("unknown state:"));
    }

    #[test]
    fn unavailable_history_does_not_invent_counts() {
        let lines = lines(&json!({"scope":"machine", "live":{"state":"healthy", "observedAtMs":1}, "historical":{"availability":"unavailable"}})).join("\n");
        assert!(lines.contains("state: healthy"));
        assert!(lines.contains("availability: unavailable"));
        assert!(!lines.contains("count:"));
    }
}
