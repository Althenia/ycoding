use super::{
    intelligence::{stable_id, units},
    store::{now, uuid},
};
use crate::{
    exec,
    resources::{
        config::Configuration,
        mcp::{self, client::Connection, configuration},
    },
    session::{prompt_cache::sha256, run_coordinator::Coordinator, runner::Local},
    tools::{
        builtin::{
            filesystem::Paths,
            read_filesystem::{self, Page},
        },
        context::policy::{DirectLeaf, LeafPolicy},
    },
};
use serde_json::{Value, json};
use std::{
    path::{Component, Path},
    sync::Arc,
    time::Duration,
};
use ycoding_schema::{JsonObject, mcp::ServerConfig, session};

pub struct Project<'a> {
    pub session: &'a session::Info,
    pub runner: &'a Local,
    pub policy: LeafPolicy,
    pub paths: Arc<Paths>,
    pub current: &'a (dyn Fn() -> bool + Sync),
}

impl Project<'_> {
    fn identity(&self) -> Result<DirectLeaf, String> {
        if !(self.current)() {
            return Err("Project Session changed. Reopen Meetings.".into());
        }
        Ok(DirectLeaf {
            session_id: self.session.id.clone(),
            agent: self
                .runner
                .native_mcp_tools(self.session)
                .map_err(|_| "Session agent unavailable")?
                .agent,
            invocation_id: format!("meeting_{}", uuid().map_err(|e| e.0)?).into(),
            cancellation: Default::default(),
        })
    }

    async fn authorize(&self, path: &str) -> Result<std::path::PathBuf, String> {
        if path.trim().is_empty()
            || Path::new(path)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err("Select a relative file in this project".into());
        }
        let target = self
            .paths
            .resolve_off_core(path, false)
            .await
            .map_err(|_| "File unavailable in this project")?;
        if target.external.is_some() || target.mutation.resource != path {
            return Err("Use the canonical path inside this project".into());
        }
        self.policy
            .assert_direct(
                &self.identity()?,
                "read",
                vec![path.into()],
                vec![path.into()],
                None,
            )
            .await
            .map_err(|_| "Read access denied for the selected file")?;
        if !(self.current)() {
            return Err("Source authority changed".into());
        }
        let info = exec::fs::stat(&target.mutation.canonical)
            .await
            .map_err(|_| "File unavailable in this project")?;
        if !info.is_file() {
            return Err("Select a regular file".into());
        }
        Ok(target.mutation.canonical)
    }

    pub async fn inspect(&self, targets: &[String]) -> Result<Vec<Value>, String> {
        if targets.len() > 12 {
            return Err("Select at most twelve sources".into());
        }
        let mut refs = Vec::new();
        for target in targets {
            let (path, first, last) = lines(target)?;
            let canonical = self.authorize(path).await?;
            let resource = path.to_owned();
            let length = last - first + 1;
            let body = exec::spawn_blocking(move || {
                read_filesystem::read(
                    &canonical,
                    &resource,
                    Page {
                        offset: Some(first),
                        limit: Some(length),
                    },
                )
            })
            .await
            .map_err(|_| "Project reader interrupted")?
            .map_err(|_| "Project source unavailable")?;
            let value = super::store::from_store(&body).map_err(|e| e.0)?;
            let content = value["content"]
                .as_str()
                .filter(|text| {
                    value["type"] == "text-page"
                        && !text.trim().is_empty()
                        && units(text) <= 4096
                        && !text.contains("... (line truncated to 2000 chars)")
                })
                .ok_or("Select a text range of at most 4096 characters")?;
            let through = first + content.split('\n').count() - 1;
            if target.contains("#L") && through != last {
                return Err("The selected lines are missing".into());
            }
            let target = format!("{path}#L{first}-L{through}");
            let revision = stable_id(&[&target, content]);
            let id = stable_id(&["project", &target, &revision]);
            if !refs.iter().any(|item: &Value| item["id"] == id) {
                refs.push(json!({"id":id,"server":"project","target":target,"revision":revision,"content":content,"retrievedAt":now()}));
            }
        }
        Ok(refs)
    }
}

pub fn lines(target: &str) -> Result<(&str, usize, usize), String> {
    let Some((path, range)) = target.rsplit_once("#L") else {
        return Ok((target, 1, 80));
    };
    let (start, end) = range.split_once("-L").unwrap_or((range, range));
    let number = |raw: &str| {
        raw.parse::<usize>()
            .ok()
            .filter(|v| (1..=10_000_000).contains(v))
            .ok_or("Invalid project line range")
    };
    let (first, last) = (number(start)?, number(end)?);
    if last < first || last - first >= 200 {
        return Err("Select up to 200 consecutive lines".into());
    }
    Ok((path, first, last))
}

pub struct Minutes<'a> {
    pub project: Project<'a>,
    pub coordinator: &'a Coordinator,
    pub config: &'a Configuration,
    pub registry: &'a mcp::Service,
}

pub enum Recording {
    Package(String),
    File {
        path: String,
        provider: String,
        replay: Option<String>,
        model: Option<String>,
    },
    Passive {
        provider: String,
        track: String,
        device: String,
        model: Option<String>,
    },
}

pub(super) struct Package {
    pub handle: String,
    pub coverage: String,
    pub moments: Vec<Value>,
}

pub struct Artifact {
    pub handle: String,
    pub descriptor: Value,
    pub(super) connection: Arc<Connection>,
    session: session::Id,
    tool: Arc<dyn crate::tools::registry::Tool>,
}

#[derive(Clone)]
pub(super) struct Peer {
    connection: Arc<Connection>,
    scope: String,
    registry: mcp::Service,
    stop: Value,
}

#[derive(Default, PartialEq, Eq)]
pub(super) enum Dispatch {
    #[default]
    Local,
    Sent,
    Refused,
}

pub(super) struct Selected {
    pub handle: String,
    pub partial: bool,
    media: bool,
}

pub(super) fn capture_args(recording: &Recording) -> Result<Value, String> {
    let Recording::Passive {
        provider,
        track,
        device,
        model,
    } = recording
    else {
        return Err("Select one passive source, device and provider".into());
    };
    if !matches!(track.as_str(), "mic" | "remote" | "screen")
        || device.trim().is_empty()
        || device.trim() != device
        || device.chars().any(char::is_control)
        || units(device) > 256
    {
        return Err("Select one passive source and an exact YMinutes device ID".into());
    }
    if !matches!(
        (provider.as_str(), model.as_deref()),
        (
            "openai",
            None | Some("gpt-live-1.2" | "gpt-live-transcribe")
        ) | (
            "google",
            None | Some("gemini-4-live" | "gemini-transcribe-live-1")
        )
    ) {
        return Err("Select a supported YMinutes live provider and model".into());
    }
    if track == "screen"
        && (provider != "google" || model.as_deref().is_some_and(|m| m != "gemini-4-live"))
    {
        return Err(
            "A screen alone requires Google gemini-4-live. No audio source was added.".into(),
        );
    }
    let mut args = json!({"sources":{(track):device},"provider":provider,"record":false});
    if let Some(model) = model {
        args["model"] = json!(model);
    }
    Ok(args)
}

fn identifier(value: &str, prefix: &str) -> Result<(), String> {
    if !value.strip_prefix(prefix).is_some_and(|id| {
        id.len() == 24
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }) {
        return Err(RESPONSE.into());
    }
    Ok(())
}

pub(super) fn capture_id(row: &Value) -> Result<String, String> {
    let session = field(row, "session_id", 128)?;
    identifier(session, "s_")?;
    if row["meeting_id"] != format!("m_{}", &session[2..]) {
        return Err(RESPONSE.into());
    }
    Ok(session.to_owned())
}

pub(super) fn matches_start(row: &Value, args: &Value) -> bool {
    row["state"] == "active" && matches_source(row, args)
}

fn matches_source(row: &Value, args: &Value) -> bool {
    row["sources"] == args["sources"]
        && row["capabilities"]["recording"] == false
        && row["model"]
            == args["model"]
                .as_str()
                .unwrap_or(if args["provider"] == "google" {
                    "gemini-4-live"
                } else {
                    "gpt-live-1.2"
                })
        && if args["sources"].get("screen").is_some() {
            row["capabilities"]["video"] == true && row["capabilities"]["audio"] == false
        } else {
            row["capabilities"]["audio"] == true
        }
}

const BINDING: &str = "Configure yminutes as uv run --frozen --project <absolute project> yminutes mcp in this Location";
const CONTRACT: &str = "YMinutes tool unavailable or schema changed. Check the configured server and Session permissions.";
const RESPONSE: &str = "YMinutes returned incomplete or mismatched evidence";
const TOOLS: [&str; 12] = [
    "ingest",
    "start",
    "stop",
    "status",
    "get_context",
    "get_transcript",
    "get_timeline",
    "get_evidence",
    "get_screenshot",
    "get_clip",
    "search",
    "subscribe",
];

fn package_id<'a>(handle: &'a str, expected: &str) -> Result<&'a str, String> {
    let path = handle
        .strip_prefix("yminutes://")
        .and_then(|h| h.strip_suffix("/package"))
        .ok_or("Select a YMinutes package handle")?;
    let (scope, id) = path.split_once('/').ok_or(RESPONSE)?;
    if scope != expected {
        return Err("YMinutes status unavailable: the package belongs to another Location".into());
    }
    identifier(id, "m_")?;
    Ok(id)
}

impl Peer {
    pub(super) fn selected(&self, data: &Value, session: Option<&str>) -> Result<Selected, String> {
        let handle = field(data, "handle", 512)?;
        let id = package_id(handle, &self.scope)?;
        if data["meeting_id"] != id
            || !matches!(
                data["state"].as_str(),
                Some("complete" | "stopped" | "partial")
            )
        {
            return Err("Finish the selected YMinutes package before importing".into());
        }
        if let Some(session) = session
            && (data["state"] != "stopped" || capture_id(data)? != session)
        {
            return Err(RESPONSE.into());
        }
        Ok(Selected {
            handle: handle.to_owned(),
            partial: data["state"] == "partial"
                || data["finalized"] == false
                || data["errors"]
                    .as_array()
                    .is_some_and(|errors| !errors.is_empty()),
            media: data["capabilities"]["recording"] != false,
        })
    }

    pub(super) fn same(&self, peer: &Self) -> bool {
        Arc::ptr_eq(&self.connection, &peer.connection)
    }

    pub(super) fn closed(&self) -> bool {
        self.connection.is_closed()
    }

    pub(super) async fn disconnected(&self) {
        let mut events = self.connection.subscribe();
        while !self.closed() {
            match events.recv().await {
                Ok(event) if event.method == "connection/closed" => return,
                Err(async_broadcast::RecvError::Closed) => return,
                _ => (),
            }
        }
    }

    pub(super) async fn close_unknown_start(&self) -> Result<(), String> {
        self.connection
            .close()
            .await
            .map_err(|_| "Unable to confirm the original YMinutes process stopped".into())
    }

    pub(super) async fn cleanup(&self, session: &str) -> Result<Selected, String> {
        identifier(session, "s_")?;
        let result = exec::timeout(
            Duration::from_secs(10),
            self.registry.call_registered_tool(
                "yminutes",
                "stop",
                &self.stop,
                json!({"session_id":session}),
                None,
                |current| Arc::ptr_eq(current, &self.connection),
            ),
        )
        .await
        .map_err(|_| "YMinutes stop timed out")?
        .map_err(|_| "YMinutes stop unconfirmed")?;
        if result["isError"] == true {
            return Err("YMinutes stop was not confirmed".into());
        }
        self.selected(&result["structuredContent"], Some(session))
    }
}

impl Minutes<'_> {
    pub(super) fn owner(&self) -> Result<&str, String> {
        let session = self.project.session;
        if !(self.project.current)()
            || session.parent_id.is_some()
            || session.agent.as_ref().and_then(|agent| agent.as_str())
                == Some("meeting-intelligence")
            || session.revert.is_some()
            || session.time.archived.is_some()
            || session.time.removed.is_some()
            || session.scope != session::Scope::Bound
            || session.location.directory.as_lossless().as_str()
                != Some(self.project.paths.directory.to_str().ok_or(BINDING)?)
        {
            return Err("Open the original project Session to access YMinutes".into());
        }
        session
            .id
            .as_lossless()
            .as_str()
            .ok_or_else(|| "Project Session unavailable".into())
    }

    pub(super) async fn peer(&self) -> Result<Peer, String> {
        self.owner()?;
        let definitions = configuration::from_entries(&self.config.entries).map_err(|_| BINDING)?;
        let Some((_, ServerConfig::Local(server))) = definitions
            .servers
            .iter()
            .find(|(name, _)| name.as_str() == Some("yminutes"))
        else {
            return Err(BINDING.into());
        };
        let command = server
            .command
            .iter()
            .map(|part| part.as_str().unwrap_or_default())
            .collect::<Vec<_>>();
        if server.disabled == Some(true)
            || server.cwd.is_some()
            || !matches!(command.as_slice(),["uv","run","--frozen","--project",path,"yminutes","mcp"] if Path::new(path).is_absolute())
        {
            return Err(BINDING.into());
        }
        let directory = &self.project.paths.directory;
        let canonical = exec::fs::canonicalize(directory)
            .await
            .map_err(|_| BINDING)?;
        let location = canonical.to_str().ok_or(BINDING)?;
        #[cfg(windows)]
        let location = location.strip_prefix(r"\\?\").unwrap_or(location);
        let scope = sha256(&json!(location).to_string())[..32].to_owned();
        let connection=self.registry.local_connection("yminutes",directory,server).await.map_err(|_|"YMinutes tool unavailable. Reconnect the configured local server in this Location.")?;
        let tools = self
            .project
            .runner
            .native_mcp_tools(self.project.session)
            .map_err(|_| CONTRACT)?;
        let mut stop = None;
        for name in TOOLS {
            let mut entries = tools
                .entries
                .values()
                .filter_map(|entry| entry.tool.mcp())
                .filter(|call| call.server() == "yminutes" && call.name() == name);
            let call = entries.next().ok_or(CONTRACT)?;
            let schema = call.mcp_definition();
            let input = &schema["inputSchema"];
            let output = &schema["outputSchema"];
            if entries.next().is_some()
                || input["type"] != "object"
                || input["additionalProperties"] != false
                || output["type"] != "object"
                || !output["properties"]["meeting_id"].is_object()
                || !output["properties"]["items"].is_object()
            {
                return Err(CONTRACT.into());
            }
            let required: &[&str] = match name {
                "ingest" => &["path", "provider"],
                "start" => &["provider", "sources"],
                "stop" => &["session_id"],
                "status" => &[],
                "get_evidence" => &["meeting_id", "ids"],
                "get_clip" => &["meeting_id", "track", "start_ms", "end_ms"],
                "search" => &["meeting_id", "query"],
                _ => &["meeting_id"],
            };
            if input["required"].as_array().map_or(0, Vec::len) != required.len()
                || !required.iter().all(|key| {
                    input["properties"][key].is_object()
                        && input["required"]
                            .as_array()
                            .is_some_and(|list| list.iter().any(|v| v == key))
                })
            {
                return Err(CONTRACT.into());
            }
            let props = &input["properties"];
            if name == "stop" {
                if props["session_id"]["type"] != "string"
                    || !output["properties"]["session_id"].is_object()
                    || !output["properties"]["handle"].is_object()
                {
                    return Err(CONTRACT.into());
                }
                stop = Some(schema.clone());
            }
            if name == "start"
                && (props["sources"]["type"] != "object"
                    || props["record"]["type"] != "boolean"
                    || props["record"]["default"] != false
                    || props["provider"]["type"] != "string"
                    || !output["properties"]["session_id"].is_object())
            {
                return Err(CONTRACT.into());
            }
            if name == "status"
                && (!props["session_id"].is_object() || !props["meeting_id"].is_object())
            {
                return Err(CONTRACT.into());
            }
        }
        Ok(Peer {
            connection,
            scope,
            registry: self.registry.clone(),
            stop: stop.ok_or(CONTRACT)?,
        })
    }

    async fn call(&self, peer: &Peer, name: &str, arguments: Value) -> Result<Value, String> {
        self.dispatch(peer, name, arguments, &mut Dispatch::Local)
            .await
    }

    pub(super) async fn dispatch(
        &self,
        peer: &Peer,
        name: &str,
        arguments: Value,
        dispatch: &mut Dispatch,
    ) -> Result<Value, String> {
        let ctx = self.project.identity()?;
        let tools = self
            .project
            .runner
            .native_mcp_tools(self.project.session)
            .map_err(|_| CONTRACT)?;
        let mut entries = tools.entries.values().filter(|e| {
            e.tool
                .mcp()
                .is_some_and(|c| c.server() == "yminutes" && c.name() == name)
        });
        let entry = entries.next().ok_or(CONTRACT)?;
        if entries.next().is_some() {
            return Err(CONTRACT.into());
        }
        let call = entry.tool.mcp().ok_or(CONTRACT)?;
        if !call.accepts_native(&arguments) {
            return Err(format!("Invalid YMinutes {name} request"));
        }
        let response = call
            .call_native_on(arguments, ctx, self.coordinator, |current_peer| {
                let valid = Arc::ptr_eq(&peer.connection, current_peer)
                    && (self.project.current)()
                    && self
                        .project
                        .runner
                        .native_mcp_tools(self.project.session)
                        .is_ok_and(|current| {
                            current.agent == tools.agent
                                && current
                                    .entries
                                    .values()
                                    .any(|e| Arc::ptr_eq(&e.tool, &entry.tool))
                        });
                if valid {
                    *dispatch = Dispatch::Sent;
                }
                valid
            })
            .await
            .map_err(|_| {
                format!("YMinutes {name} unavailable or declined. Check status before retrying.")
            })?;
        if response["isError"] == true {
            let error = response["content"][0]["text"]
                .as_str()
                .filter(|value| value.len() <= 4096)
                .and_then(|value| serde_json::from_str::<Value>(value).ok())
                .unwrap_or_default();
            let code = error["code"].as_str();
            if matches!(
                code,
                Some(
                    "invalid_input"
                        | "corrupt_media"
                        | "scope_denied"
                        | "invalid_model"
                        | "device_missing"
                        | "invalid_credentials"
                        | "capability_unavailable"
                        | "permission_denied"
                        | "model_unavailable"
                )
            ) {
                *dispatch = Dispatch::Refused;
            }
            let message = match code {
                Some("invalid_model" | "model_unavailable") => {
                    "The selected YMinutes model is unavailable. No fallback was used."
                }
                Some("permission_denied") => {
                    "Check the selected device and provider permissions on the YMinutes host."
                }
                Some("device_missing") => {
                    "The selected YMinutes device is not available on the host."
                }
                Some("invalid_credentials") => {
                    "Check the selected provider credentials on the YMinutes host."
                }
                Some("completion_unknown") => {
                    "YMinutes provider outcome unknown. Check the original job; do not resend media."
                }
                Some("artifact_too_large") => {
                    "This YMinutes artifact exceeds 16 MiB. Use a shorter interval."
                }
                Some("not_found" | "recording_unavailable" | "integrity_error") => {
                    "The YMinutes source or artifact is missing, expired, or changed. Saved text is still available."
                }
                Some("budget_exhausted") => {
                    "The selected YMinutes evidence exceeds the configured budget."
                }
                _ => {
                    "YMinutes operation unavailable in this project. Check source access and coverage."
                }
            };
            return Err(format!("YMinutes {name}: {message}"));
        }
        let data = response
            .get("structuredContent")
            .filter(|v| v.is_object() && v.to_string().len() <= 131072)
            .ok_or(RESPONSE)?;
        Ok(data.clone())
    }

    pub(super) async fn authorize_cleanup(&self) -> Result<(), String> {
        self.project
            .policy
            .assert_direct(
                &self.project.identity()?,
                "yminutes_stop",
                vec!["*".into()],
                vec!["*".into()],
                Some(JsonObject::new()),
            )
            .await
            .map_err(|_| "YMinutes must be able to stop this source before it starts".into())
    }

    pub(super) async fn prepare(
        &self,
        peer: &Peer,
        recording: &Recording,
    ) -> Result<Value, String> {
        match recording {
            Recording::Package(handle) => {
                let id = package_id(handle, &peer.scope)?;
                Ok(json!({"meeting_id":id}))
            }
            Recording::File {
                path,
                provider,
                replay,
                model,
            } => {
                if !matches!(provider.as_str(), "replay" | "google" | "openai")
                    || (provider == "replay") != replay.is_some()
                    || (provider == "replay" && model.is_some())
                    || model.as_ref().is_some_and(|m| {
                        m.trim().is_empty() || units(m) > 256 || m.chars().any(char::is_control)
                    })
                {
                    return Err("Select the recording provider explicitly".into());
                }
                self.project.authorize(path).await?;
                let mut args = json!({"path":path,"provider":provider});
                if let Some(replay) = replay {
                    self.project.authorize(replay).await?;
                    args["replay"] = json!(replay);
                }
                if let Some(model) = model {
                    args["model"] = json!(model);
                }
                Ok(args)
            }
            Recording::Passive { .. } => Err("Stop the passive source before importing it".into()),
        }
    }

    pub(super) async fn lookup(&self, peer: &Peer, handle: &str) -> Result<Selected, String> {
        let id = package_id(handle, &peer.scope)?;
        let status = self.call(peer, "status", json!({"meeting_id":id})).await?;
        let selected = peer.selected(&status, None)?;
        if selected.handle != handle {
            return Err(RESPONSE.into());
        }
        Ok(selected)
    }

    pub(super) async fn capture_status(
        &self,
        peer: &Peer,
        session: &str,
        expected: Option<&Value>,
    ) -> Result<Option<Selected>, String> {
        identifier(session, "s_")?;
        let status = exec::timeout(
            Duration::from_secs(10),
            self.call(peer, "status", json!({"session_id":session})),
        )
        .await
        .map_err(|_| "YMinutes status timed out")??;
        if capture_id(&status)? != session
            || expected.is_some_and(|args| !matches_source(&status, args))
        {
            return Err(RESPONSE.into());
        }
        match status["state"].as_str() {
            Some("active" | "paused") => Ok(None),
            Some("stopped") => peer.selected(&status, Some(session)).map(Some),
            _ => Err(
                "The selected YMinutes source has not finished stopping. Check its status.".into(),
            ),
        }
    }

    pub(super) async fn evidence(
        &self,
        peer: &Peer,
        selected: Selected,
        expected: Option<&Value>,
    ) -> Result<Package, String> {
        let handle = selected.handle;
        let id = package_id(&handle, &peer.scope)?;
        let context = self
            .call(
                peer,
                "get_context",
                json!({"meeting_id":id,"level":0,"max_bytes":16384,"max_tokens":8192}),
            )
            .await?;
        if context["meeting_id"] != id || context["level"] != 0 {
            return Err(RESPONSE.into());
        }
        let provider = field(&context, "provider", 32)?;
        let model = field(&context, "model", 256)?;
        let tracks = context["tracks"].as_array().ok_or(RESPONSE)?;
        if let Some(expected) = expected
            && (expected["provider"] != provider
                || expected.get("model").is_some_and(|v| v != model)
                || expected.get("sources").is_some_and(|sources| {
                    tracks.len() != 1
                        || !tracks[0]["name"]
                            .as_str()
                            .is_some_and(|name| sources.get(name).is_some())
                }))
        {
            return Err(RESPONSE.into());
        }
        let origin = context["start_ms"].as_u64().ok_or(RESPONSE)?;
        let until = context["end_ms"]
            .as_u64()
            .filter(|v| *v >= origin && *v <= 9_007_199_254_740_991)
            .ok_or(RESPONSE)?;
        let mut moments = Vec::new();
        let mut cursor = None;
        let mut visited = std::collections::HashSet::new();
        let mut identities = std::collections::HashSet::new();
        let mut bytes = 0usize;
        let mut gaps = 0usize;
        let mut partial =
            selected.partial || context["gaps"].as_array().is_some_and(|v| !v.is_empty());
        let mut source_id = None;
        loop {
            let mut query =
                json!({"meeting_id":id,"limit":100,"max_bytes":65536,"max_tokens":16384});
            if let Some(key) = cursor.take() {
                query["cursor"] = key;
            }
            let page = self.call(peer, "get_timeline", query).await?;
            let rows = page["items"]
                .as_array()
                .filter(|v| v.len() <= 100)
                .ok_or(RESPONSE)?;
            bytes += page.to_string().len();
            if bytes > 16 * 1024 * 1024
                || moments.len() + gaps + rows.len() > 10_000
                || visited.len() >= 1024
            {
                return Err(
                    "Package exceeds the local review budget. Select a shorter recording.".into(),
                );
            }
            for row in rows {
                let start = row["start_ms"]
                    .as_u64()
                    .filter(|s| *s >= origin)
                    .ok_or(RESPONSE)?;
                let end = row["end_ms"]
                    .as_u64()
                    .filter(|end| *end > start && *end <= until)
                    .ok_or(RESPONSE)?;
                if row["type"] == "gap" {
                    field(row, "kind", 128)?;
                    if row.get("meeting_id").is_some_and(|v| v != id) {
                        return Err(RESPONSE.into());
                    }
                    gaps += 1;
                    partial = true;
                    continue;
                }
                let evidence = field(row, "id", 128)?;
                let source = field(row, "source_id", 128)?;
                if row["meeting_id"] != id
                    || !identities.insert(evidence.to_owned())
                    || source_id.get_or_insert_with(|| source.to_owned()) != source
                {
                    return Err(RESPONSE.into());
                }
                let track = field(row, "track", 80)?;
                let kind = tracks
                    .iter()
                    .find(|t| t["name"] == track)
                    .and_then(|t| t["kind"].as_str());
                let source = match (row["type"].as_str(), kind) {
                    (Some("ocr"), Some("video")) => "ocr",
                    (Some("visual"), Some("video")) => "visual",
                    (Some("speech"), Some("audio")) if track == "mic" => "microphone",
                    (Some("speech"), Some("audio")) => "remote",
                    (Some("speech"), None)
                        if track == "mixed"
                            && tracks.iter().filter(|t| t["kind"] == "audio").count() > 1 =>
                    {
                        "remote"
                    }
                    _ => return Err(RESPONSE.into()),
                };
                let finalised = row["final"].as_bool().ok_or(RESPONSE)?;
                partial |= !finalised;
                let content = field(row, "text", 65536)?;
                let revision = row["revision"]
                    .as_u64()
                    .filter(|v| *v > 0 && *v <= 9_007_199_254_740_991)
                    .ok_or(RESPONSE)?;
                let speaker = row["speaker"]
                    .as_str()
                    .filter(|s| {
                        track != "mixed"
                            && s.len() <= 128
                            && s.strip_prefix("speaker_").is_some_and(|id| {
                                !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
                            })
                    })
                    .unwrap_or("unknown");
                let mut moment = json!({
                    "sequence":moments.len()+1,"source":source,"speakerID":speaker,"startMs":start,"endMs":end,
                    "rawText":content,"text":content,"state":if finalised{"final"}else{"temporary"},"model":model,
                    "createdAt":now(),"sourceID":row["source_id"],"evidenceID":evidence,"evidenceRevision":revision,
                    "track":track,"precision":field(row,"precision",80)?
                });
                if matches!(provider, "openai" | "google") {
                    moment["provider"] = json!(provider);
                }
                if row.get("translated_text").is_some() || row.get("translation_language").is_some()
                {
                    moment["translatedText"] = json!(field(row, "translated_text", 16384)?);
                    moment["targetLanguage"] = json!(field(row, "translation_language", 64)?);
                    if units(content) <= 16384 {
                        moment["originalText"] = json!(content);
                    }
                }
                for name in ["languages", "flags"] {
                    if let Some(list) = row.get(name) {
                        if !list.as_array().is_some_and(|items| {
                            items.len() <= 32
                                && items.iter().all(|v| {
                                    v.as_str()
                                        .is_some_and(|text| (1..=64).contains(&units(text)))
                                })
                        }) {
                            return Err(RESPONSE.into());
                        }
                        moment[name] = list.clone();
                    }
                }
                if row["frame_id"].is_string() {
                    moment["frameID"] = json!(field(row, "frame_id", 128)?);
                }
                moments.push(moment);
            }
            match page["truncated"].as_bool() {
                Some(false) if page["cursor"].is_null() => break,
                Some(true) => (),
                _ => return Err(RESPONSE.into()),
            }
            let key = field(&page, "cursor", 256)?;
            if rows.is_empty() || !visited.insert(key.to_owned()) {
                return Err(RESPONSE.into());
            }
            cursor = Some(json!(key));
        }
        let coverage = format!(
            "{} · {} moments · {gaps} gaps · {origin}–{until} ms",
            if partial {
                "Partial"
            } else if moments.is_empty() {
                "No captured observations"
            } else {
                "Finalized"
            },
            moments.len()
        );
        Ok(Package {
            handle,
            coverage,
            moments,
        })
    }

    pub async fn artifact(
        &self,
        handle: &str,
        moment: &Value,
        action: &str,
    ) -> Result<Artifact, String> {
        if action == "frame" && !moment["frameID"].is_string() {
            return Err("No frame for this observation".into());
        }
        let peer = self.peer().await?;
        let id = package_id(handle, &peer.scope)?;
        let root = handle.strip_suffix("/package").ok_or(RESPONSE)?;
        let (method, args) = match action {
            "frame"
                if matches!(moment["source"].as_str(), Some("ocr" | "visual"))
                    && moment["frameID"].as_str().is_some_and(|id| {
                        !id.is_empty()
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    }) =>
            {
                (
                    "get_screenshot",
                    json!({"meeting_id":id,"frame_id":field(moment,"frameID",128).map_err(|_|"No frame for this observation")?}),
                )
            }
            "clip"
                if matches!(moment["source"].as_str(), Some("remote" | "microphone"))
                    && moment["track"].as_str().is_some_and(|track| {
                        !track.trim().is_empty() && track != "mixed" && units(track) <= 80
                    })
                    && moment["startMs"]
                        .as_u64()
                        .zip(moment["endMs"].as_u64())
                        .is_some_and(|(a, b)| b > a && b - a <= 300_000) =>
            {
                (
                    "get_clip",
                    json!({"meeting_id":id,"track":moment["track"],"start_ms":moment["startMs"],"end_ms":moment["endMs"]}),
                )
            }
            _ => return Err("No audio clip for this observation".into()),
        };
        let evidence = field(moment, "evidenceID", 128)?;
        if !self.lookup(&peer, handle).await?.media {
            return Err(format!(
                "YMinutes {method}: recording was off. Saved text is still available."
            ));
        }
        let check=self.call(&peer,"get_evidence",json!({"meeting_id":id,"ids":[evidence],"limit":1,"max_bytes":65536,"max_tokens":65536})).await?;
        let current = &check["items"][0];
        if check["truncated"] != false
            || !check["items"]
                .as_array()
                .is_some_and(|rows| rows.len() == 1)
            || current["meeting_id"] != id
            || current["id"] != evidence
            || [
                ("source_id", "sourceID"),
                ("track", "track"),
                ("start_ms", "startMs"),
                ("end_ms", "endMs"),
                ("revision", "evidenceRevision"),
                ("text", "rawText"),
                ("frame_id", "frameID"),
            ]
            .iter()
            .any(|(source, local)| current[*source] != moment[*local])
        {
            return Err("YMinutes evidence changed. Reopen the current observation before requesting media.".into());
        }
        let tool = self
            .project
            .runner
            .native_mcp_tools(self.project.session)
            .map_err(|_| CONTRACT)?
            .entries
            .into_values()
            .find(|entry| {
                entry
                    .tool
                    .mcp()
                    .is_some_and(|c| c.server() == "yminutes" && c.name() == method)
            })
            .ok_or(CONTRACT)?
            .tool;
        let data = self.call(&peer, method, args).await?;
        let result = field(&data, "handle", 1024)?;
        let valid_media = match action {
            "frame" => {
                data["frame_id"] == moment["frameID"]
                    && data["timestamp_ms"].as_u64().is_some_and(|timestamp| {
                        Some(timestamp)
                            == current["provenance"]["frame_ms"]
                                .as_u64()
                                .or_else(|| current["start_ms"].as_u64())
                    })
                    && result
                        == format!(
                            "{handle}/screenshots/{}.png",
                            field(moment, "frameID", 128)?
                        )
            }
            "clip" => {
                data["track"] == moment["track"]
                    && data["start_ms"] == moment["startMs"]
                    && data["end_ms"] == moment["endMs"]
                    && result
                        == format!(
                            "{root}/clips/{}.wav",
                            sha256(
                                &json!([moment["track"], moment["startMs"], moment["endMs"]])
                                    .to_string()
                            )
                        )
            }
            _ => false,
        };
        if !valid_media
            || data.get("meeting_id").is_some_and(|mid| mid != id)
            || !(self.project.current)()
        {
            return Err(RESPONSE.into());
        }
        Ok(Artifact {
            handle: result.to_owned(),
            descriptor: data["artifact_read_v1"].clone(),
            connection: peer.connection,
            session: self.project.session.id.clone(),
            tool,
        })
    }

    pub async fn recheck_artifact(&self, media: &Artifact) -> Result<(), String> {
        self.owner()?;
        let ctx = self.project.identity()?;
        if ctx.session_id != media.session || media.connection.is_closed() {
            return Err("The YMinutes preview is no longer current".into());
        }
        let method = media.tool.mcp().ok_or(CONTRACT)?.name();
        self.project
            .policy
            .assert_direct(
                &ctx,
                &format!("yminutes_{method}"),
                vec!["*".into()],
                vec!["*".into()],
                Some(JsonObject::new()),
            )
            .await
            .map_err(|_| "YMinutes media access denied")?;
        let peer = self.peer().await?;
        let tools = self
            .project
            .runner
            .native_mcp_tools(self.project.session)
            .map_err(|_| CONTRACT)?;
        if ctx.agent != tools.agent
            || !tools
                .entries
                .values()
                .any(|e| Arc::ptr_eq(&e.tool, &media.tool))
            || !Arc::ptr_eq(&peer.connection, &media.connection)
            || !(self.project.current)()
        {
            return Err("YMinutes source or authority changed during preview".into());
        }
        Ok(())
    }
}

fn field<'a>(value: &'a Value, key: &str, max: usize) -> Result<&'a str, String> {
    value[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && units(s) <= max)
        .ok_or_else(|| RESPONSE.into())
}
