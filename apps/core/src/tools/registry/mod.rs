pub(crate) mod controller;

use super::{
    context::Context,
    materialization::{Hooks, Materialization},
};
use crate::resources::{config::Configuration, image, tool_output_store::Store};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use ycoding_ai::llm::{ToolDefinition, ToolOutput};
use ycoding_schema::{JsonValue, LosslessString, permission, session_error};

pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<ToolOutput, Failure>> + Send + 'a>>;
pub type Handler = dyn Fn(JsonValue, Context) -> ToolFuture<'static> + Send + Sync;
pub type Conversion = dyn Fn(JsonValue) -> Result<JsonValue, String> + Send + Sync;
pub type Projection = dyn Fn(&JsonValue, &JsonValue) -> Result<ToolOutput, String> + Send + Sync;

const MAX_EXPOSED_DIRECT_TOOLS: usize = 96;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalSupport {
    Unsupported,
    Session,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    Tool {
        message: String,
        error: Option<session_error::Error>,
    },
    Cancelled,
    Defect(String),
}

impl Failure {
    pub fn message(message: impl Into<String>) -> Self {
        Self::Tool {
            message: message.into(),
            error: None,
        }
    }
}

pub trait Tool: Send + Sync {
    fn definition(&self, name: &str) -> ToolDefinition;
    fn permission(&self) -> Option<&str>;
    fn code_path(&self) -> Option<&LosslessString> {
        None
    }
    fn connector(&self) -> Option<(&str, &str)> {
        None
    }
    fn mcp(&self) -> Option<&super::builtin::mcp::Call> {
        None
    }
    fn external_support(&self) -> ExternalSupport {
        ExternalSupport::Unsupported
    }
    fn validate_output(&self, _output: &ToolOutput) -> Result<(), Failure> {
        Ok(())
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_>;
}

pub struct DynamicTool {
    description: String,
    input_schema: JsonValue,
    output_schema: Option<JsonValue>,
    permission: Option<String>,
    handler: Arc<Handler>,
}

impl DynamicTool {
    pub fn new(
        description: impl Into<String>,
        input_schema: JsonValue,
        output_schema: Option<JsonValue>,
        permission: Option<String>,
        handler: impl Fn(JsonValue, Context) -> ToolFuture<'static> + Send + Sync + 'static,
    ) -> Self {
        Self {
            description: description.into(),
            input_schema,
            output_schema,
            permission,
            handler: Arc::new(handler),
        }
    }
}

impl Tool for DynamicTool {
    fn external_support(&self) -> ExternalSupport {
        ExternalSupport::Session
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: self.description.clone().into(),
            input_schema: self.input_schema.clone(),
            output_schema: self.output_schema.clone(),
            cache: None,
            metadata: None,
            native: None,
        }
    }
    fn permission(&self) -> Option<&str> {
        self.permission.as_deref()
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        (self.handler)(input, context)
    }
}

pub struct Codec {
    pub schema: JsonValue,
    pub decode: Arc<Conversion>,
    pub encode: Arc<Conversion>,
}

pub struct TypedTool {
    pub description: String,
    pub input: Codec,
    pub output: Codec,
    pub structured: Option<Codec>,
    pub permission: Option<String>,
    pub handler: Arc<dyn Fn(JsonValue, Context) -> ValueFuture + Send + Sync>,
    pub projection: Option<Arc<Projection>>,
}

pub type ValueFuture = Pin<Box<dyn Future<Output = Result<JsonValue, Failure>> + Send>>;

impl Tool for TypedTool {
    fn external_support(&self) -> ExternalSupport {
        ExternalSupport::Session
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: self.description.clone().into(),
            input_schema: self.input.schema.clone(),
            output_schema: Some(
                self.structured
                    .as_ref()
                    .map(|codec| &codec.schema)
                    .unwrap_or(&self.output.schema)
                    .clone(),
            ),
            cache: None,
            metadata: None,
            native: None,
        }
    }
    fn permission(&self) -> Option<&str> {
        self.permission.as_deref()
    }
    fn validate_output(&self, output: &ToolOutput) -> Result<(), Failure> {
        let codec = self.structured.as_ref().unwrap_or(&self.output);
        let decoded = (codec.decode)(output.structured.clone()).map_err(|error| {
            Failure::message(format!(
                "Tool returned an invalid value for its output schema: {error}"
            ))
        })?;
        (codec.encode)(decoded).map_err(|error| {
            Failure::message(format!(
                "Tool returned an invalid value for its output schema: {error}"
            ))
        })?;
        Ok(())
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let input = (self.input.decode)(input)
                .map_err(|error| Failure::message(format!("Invalid tool input: {error}")))?;
            let output = (self.handler)(input.clone(), context).await?;
            let output = (self.output.encode)(output).map_err(|error| {
                Failure::message(format!(
                    "Tool returned an invalid value for its output schema: {error}"
                ))
            })?;
            if let Some(projection) = &self.projection {
                let mut projected = projection(&input, &output).map_err(|error| {
                    Failure::message(format!(
                        "Tool returned an invalid value for its output schema: {error}"
                    ))
                })?;
                if let Some(structured) = &self.structured {
                    projected.structured =
                        (structured.encode)(projected.structured).map_err(|error| {
                            Failure::message(format!(
                                "Tool returned an invalid value for its output schema: {error}"
                            ))
                        })?;
                }
                return Ok(projected);
            }
            let content = match &output {
                JsonValue::String(text) => vec![ycoding_schema::llm::ToolContent::Text(
                    ycoding_schema::llm::ToolTextContent { text: text.clone() },
                )],
                _ => vec![],
            };
            Ok(ToolOutput {
                structured: output,
                content,
            })
        })
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub namespace: Option<String>,
    pub codemode: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            namespace: None,
            codemode: true,
        }
    }
}
impl Options {
    pub fn direct() -> Self {
        Self {
            namespace: None,
            codemode: false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct RegistrationError {
    pub name: String,
    pub message: String,
}

#[derive(Clone)]
pub struct Entry {
    pub tool: Arc<dyn Tool>,
    pub name: String,
    pub namespace: Option<String>,
    pub codemode: bool,
    pub direct: bool,
}
pub struct ProcessRegistration {
    pub name: String,
    pub tool: Arc<dyn Tool>,
    pub namespace: String,
    pub direct: bool,
    pub code_mode: bool,
}
type ToolEntries = Vec<(String, Arc<dyn Tool>)>;
type Registrations = Vec<(ToolEntries, Options)>;
type Entries = BTreeMap<String, Vec<(u64, Entry)>>;

pub struct Registry {
    local: Arc<Mutex<(u64, Entries)>>,
    pub hooks: Arc<Hooks>,
    resources: Arc<Store>,
    configuration: Option<Arc<Configuration>>,
    disabled_tools: Mutex<BTreeSet<String>>,
    image_limits: image::Limits,
    collator: Arc<super::code_mode::Collation>,
    connectors_pending: AtomicBool,
    search_ranking: std::sync::OnceLock<(
        crate::resources::decision::engine::DecisionEngine,
        super::materialization::HookRegistration,
    )>,
}

fn memory_read(event: &super::materialization::AfterEvent) -> Option<String> {
    let JsonValue::Object(input) = &event.input else {
        return None;
    };
    let text = |key: &str| match input.get(&key.into()) {
        Some(JsonValue::String(value)) => value.to_utf8().ok(),
        _ => None,
    };
    (event.tool == "memory"
        && text("action")? == "read"
        && text("scope").is_none_or(|scope| scope == "repository"))
    .then(|| text("id"))
    .flatten()
}

impl Registry {
    pub fn new(
        resources: Arc<Store>,
        configuration: Option<Arc<Configuration>>,
        image_limits: image::Limits,
        collator: Arc<super::code_mode::Collation>,
    ) -> Self {
        let disabled_tools = configuration
            .as_ref()
            .map(|configuration| {
                tool_names(&crate::extension::plugin::disabled_from_entries(
                    &configuration.entries,
                    std::path::Path::new(""),
                ))
            })
            .unwrap_or_default();
        Self {
            local: Arc::new(Mutex::new((0, BTreeMap::new()))),
            hooks: Arc::new(Hooks::default()),
            resources,
            configuration,
            disabled_tools: Mutex::new(disabled_tools),
            image_limits,
            collator,
            connectors_pending: AtomicBool::new(false),
            search_ranking: Default::default(),
        }
    }
    pub(crate) fn set_connectors_pending(&self, pending: bool) {
        self.connectors_pending.store(pending, Ordering::Release);
    }
    pub(crate) fn connectors_pending(&self) -> bool {
        self.connectors_pending.load(Ordering::Acquire)
    }
    pub fn set_search_ranking(&self, engine: crate::resources::decision::engine::DecisionEngine) {
        let feedback = engine.clone();
        let memory_reads = self.hooks.after(Arc::new(move |event| {
            if let (Some(id), false) = (
                memory_read(&event),
                matches!(event.result, ycoding_ai::llm::ToolResultValue::Error(_)),
            ) {
                feedback.needed(
                    &event.context.session_id,
                    crate::resources::decision::workflows::RECALL,
                    &id,
                );
            }
            Box::pin(async move { Ok(event) })
        }));
        let _ = self.search_ranking.set((engine, memory_reads));
    }
    pub(crate) fn settle_builtins(&self, builtins: &crate::extension::plugin::Builtins) {
        *self
            .disabled_tools
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = tool_names(builtins);
    }
    pub fn register(
        &self,
        tools: Vec<(String, Arc<dyn Tool>)>,
        options: Options,
    ) -> Result<Registration, RegistrationError> {
        self.register_batch(vec![(tools, options)])
    }
    pub fn reserve(&self) -> Registration {
        let mut local = self.local.lock().unwrap_or_else(|error| error.into_inner());
        local.0 += 1;
        Registration {
            local: Arc::downgrade(&self.local),
            token: local.0,
        }
    }
    pub fn finalize(
        &self,
        reservation: Registration,
        tools: ToolEntries,
        options: Options,
    ) -> Result<Registration, RegistrationError> {
        let direct = !options.codemode;
        self.install(vec![(tools, options, direct)], Some(reservation), false)
    }
    pub fn register_batch(
        &self,
        registrations: Registrations,
    ) -> Result<Registration, RegistrationError> {
        self.install(
            registrations
                .into_iter()
                .map(|(tools, options)| {
                    let direct = !options.codemode;
                    (tools, options, direct)
                })
                .collect(),
            None,
            false,
        )
    }
    pub fn register_process_batch(
        &self,
        registrations: Vec<ProcessRegistration>,
    ) -> Result<Registration, RegistrationError> {
        self.install_process_batch(registrations, false)
    }
    #[cfg(target_os = "linux")]
    pub(crate) fn register_exclusive_process_batch(
        &self,
        registrations: Vec<ProcessRegistration>,
    ) -> Result<Registration, RegistrationError> {
        self.install_process_batch(registrations, true)
    }
    fn install_process_batch(
        &self,
        registrations: Vec<ProcessRegistration>,
        exclusive: bool,
    ) -> Result<Registration, RegistrationError> {
        self.install(
            registrations
                .into_iter()
                .map(|registration| {
                    (
                        vec![(registration.name, registration.tool)],
                        Options {
                            namespace: Some(registration.namespace),
                            codemode: registration.code_mode,
                        },
                        registration.direct,
                    )
                })
                .collect(),
            None,
            exclusive,
        )
    }
    pub(crate) fn register_plugin_batch(
        &self,
        registrations: Vec<ProcessRegistration>,
    ) -> Result<Registration, RegistrationError> {
        self.install(
            registrations
                .into_iter()
                .map(|registration| {
                    (
                        vec![(registration.name, registration.tool)],
                        Options {
                            namespace: Some(registration.namespace)
                                .filter(|value| !value.is_empty()),
                            codemode: registration.code_mode,
                        },
                        registration.direct,
                    )
                })
                .collect(),
            None,
            false,
        )
    }
    fn install(
        &self,
        registrations: Vec<(ToolEntries, Options, bool)>,
        reservation: Option<Registration>,
        exclusive: bool,
    ) -> Result<Registration, RegistrationError> {
        let mut planned = Vec::new();
        for (tools, options, direct) in registrations {
            if let Some(namespace) = &options.namespace {
                validate_namespace(namespace)?;
            }
            for (name, tool) in tools {
                let name = normalize_name(&name);
                let key = options.namespace.as_ref().map_or_else(
                    || name.clone(),
                    |namespace| format!("{}_{}", namespace.replace('.', "_"), name),
                );
                if key == "execute" {
                    return Err(RegistrationError {
                        name: key,
                        message: "Tool name \"execute\" is reserved for CodeMode".into(),
                    });
                }
                planned.push((
                    key,
                    Entry {
                        tool,
                        name,
                        namespace: options.namespace.clone(),
                        codemode: options.codemode,
                        direct,
                    },
                ));
            }
        }
        let reservation = reservation.unwrap_or_else(|| self.reserve());
        if !reservation.local.ptr_eq(&Arc::downgrade(&self.local)) {
            return Err(RegistrationError {
                name: String::new(),
                message: "Registration belongs to another registry".into(),
            });
        }
        let mut local = self.local.lock().unwrap_or_else(|error| error.into_inner());
        if local
            .1
            .values()
            .any(|entries| entries.iter().any(|(token, _)| *token == reservation.token))
        {
            return Err(RegistrationError {
                name: String::new(),
                message: "Registration is already finalized".into(),
            });
        }
        if exclusive {
            let mut names = BTreeSet::new();
            for (name, _) in &planned {
                if local.1.contains_key(name) || !names.insert(name) {
                    return Err(RegistrationError {
                        name: name.clone(),
                        message: "Tool name is already registered".into(),
                    });
                }
            }
        }
        for (key, entry) in planned {
            let entries = local.1.entry(key).or_default();
            let index = entries.partition_point(|(token, _)| *token <= reservation.token);
            entries.insert(index, (reservation.token, entry));
        }
        Ok(reservation)
    }
    pub fn materialize(&self, permissions: &[permission::Rule]) -> Materialization {
        self.materialize_selected(permissions, false, false)
    }
    pub(crate) fn materialize_for_provider(
        &self,
        permissions: &[permission::Rule],
        expose_code_tools: bool,
    ) -> Materialization {
        self.materialize_selected(permissions, expose_code_tools, false)
    }
    pub fn materialize_external(&self, permissions: &[permission::Rule]) -> Materialization {
        self.materialize_selected(permissions, false, true)
    }
    fn materialize_selected(
        &self,
        permissions: &[permission::Rule],
        expose_code_tools: bool,
        external: bool,
    ) -> Materialization {
        let (mut direct, mut codemode, execute_allowed) = self.select_entries(permissions);
        if external {
            direct.retain(|_, entry| entry.tool.external_support() == ExternalSupport::Session);
            codemode.retain(|_, entry| entry.tool.external_support() == ExternalSupport::Session);
        }
        if expose_code_tools {
            let exposed_empty = codemode.is_empty();
            let exposable = codemode
                .iter()
                .filter(|(_, entry)| !execute_allowed || entry.tool.connector().is_none())
                .map(|(name, entry)| (name.clone(), entry.clone()))
                .collect::<BTreeMap<_, _>>();
            let codemode_only_count = exposable
                .keys()
                .filter(|name| !direct.contains_key(*name))
                .count();
            let execute_slot = usize::from(execute_allowed && !exposed_empty);
            let remaining = MAX_EXPOSED_DIRECT_TOOLS.saturating_sub(direct.len() + execute_slot);
            if codemode_only_count <= remaining {
                direct.extend(
                    exposable
                        .iter()
                        .map(|(name, entry)| (name.clone(), entry.clone())),
                );
            } else if execute_allowed {
                let non_app_count = exposable
                    .keys()
                    .filter(|name| !direct.contains_key(*name))
                    .filter(|name| !name.starts_with("ycoding_app_"))
                    .count();
                if non_app_count <= remaining {
                    let extras: Vec<(String, Entry)> = exposable
                        .iter()
                        .filter(|(name, _)| !direct.contains_key(*name))
                        .filter(|(name, _)| !name.starts_with("ycoding_app_"))
                        .map(|(name, entry)| (name.clone(), entry.clone()))
                        .collect();
                    direct.extend(extras);
                }
            } else {
                let extras: Vec<(String, Entry)> = exposable
                    .iter()
                    .filter(|(name, _)| !direct.contains_key(*name))
                    .filter(|(name, _)| !name.starts_with("ycoding_app_"))
                    .chain(
                        exposable
                            .iter()
                            .filter(|(name, _)| !direct.contains_key(*name))
                            .filter(|(name, _)| name.starts_with("ycoding_app_")),
                    )
                    .take(remaining)
                    .map(|(name, entry)| (name.clone(), entry.clone()))
                    .collect();
                direct.extend(extras);
            }
        }
        if execute_allowed && !codemode.is_empty() {
            direct.insert(
                "execute".into(),
                Entry {
                    tool: Arc::new(
                        super::builtin::execute::Execute::new(codemode, self.collator.clone())
                            .with_hooks(self.hooks.clone())
                            .with_search_ranking(
                                self.search_ranking.get().map(|(engine, _)| engine.clone()),
                            ),
                    ),
                    name: "execute".into(),
                    namespace: None,
                    codemode: false,
                    direct: true,
                },
            );
        }
        let mut definitions = direct
            .iter()
            .filter(|(name, _)| name.as_str() != "execute")
            .map(|(name, entry)| entry.tool.definition(name))
            .collect::<Vec<_>>();
        if let Some(entry) = direct.get("execute") {
            definitions.push(entry.tool.definition("execute"));
        }
        Materialization {
            definitions,
            direct,
            hooks: self.hooks.clone(),
            resources: self.resources.clone(),
            configuration: self.configuration.clone(),
            image_limits: self.image_limits,
        }
    }
    pub fn available(&self, permissions: &[permission::Rule]) -> BTreeSet<String> {
        let (direct, codemode) = self.select(permissions);
        direct.into_keys().chain(codemode.into_keys()).collect()
    }
    pub fn mcp_tools(&self, permissions: &[permission::Rule]) -> BTreeMap<String, Entry> {
        let (mut entries, codemode) = self.select(permissions);
        entries.extend(codemode);
        entries.retain(|_, entry| entry.tool.mcp().is_some());
        entries
    }
    fn select(
        &self,
        permissions: &[permission::Rule],
    ) -> (BTreeMap<String, Entry>, BTreeMap<String, Entry>) {
        let (direct, mut codemode, execute_allowed) = self.select_entries(permissions);
        if !execute_allowed {
            codemode.clear();
        }
        (direct, codemode)
    }
    pub fn connectors(&self, permissions: &[permission::Rule]) -> Vec<(String, String)> {
        let (_, codemode, execute_allowed) = self.select_entries(permissions);
        if !execute_allowed {
            return Vec::new();
        }
        codemode
            .values()
            .filter_map(|entry| entry.tool.connector())
            .map(|(slug, name)| (slug.to_owned(), name.to_owned()))
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .collect()
    }
    fn select_entries(
        &self,
        permissions: &[permission::Rule],
    ) -> (BTreeMap<String, Entry>, BTreeMap<String, Entry>, bool) {
        let local = self.local.lock().unwrap_or_else(|error| error.into_inner());
        let disabled_tools = self
            .disabled_tools
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let capabilities = self
            .configuration
            .as_ref()
            .map(|config| &config.capabilities);
        let mut direct = BTreeMap::new();
        let mut codemode = BTreeMap::new();
        for (name, entries) in &local.1 {
            let Some((_, entry)) = entries.last() else {
                continue;
            };
            if wholly_disabled(entry.tool.permission().unwrap_or(name), permissions) {
                continue;
            }
            if entry.namespace.is_none() && disabled_tools.contains(name) {
                continue;
            }
            if capabilities.is_some_and(|policy| !policy.allows_tool(&name.as_str().into())) {
                continue;
            }
            if entry.codemode || entry.direct {
                codemode.insert(name.clone(), entry.clone());
            }
            if entry.direct {
                direct.insert(name.clone(), entry.clone());
            }
        }
        let execute_allowed = !wholly_disabled("execute", permissions)
            && !capabilities.is_some_and(|policy| !policy.allows_tool(&"execute".into()));
        (direct, codemode, execute_allowed)
    }
}

pub struct Registration {
    local: Weak<Mutex<(u64, Entries)>>,
    token: u64,
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(local) = self.local.upgrade() {
            local
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .1
                .retain(|_, entries| {
                    entries.retain(|(token, _)| *token != self.token);
                    !entries.is_empty()
                });
        }
    }
}

fn tool_names(builtins: &crate::extension::plugin::Builtins) -> BTreeSet<String> {
    builtins
        .disabled
        .iter()
        .filter_map(|id| crate::extension::capabilities::tool_name(id))
        .map(str::to_owned)
        .collect()
}

pub fn normalize_name(name: &str) -> String {
    name.encode_utf16()
        .map(|unit| match unit {
            45 | 95 | 48..=57 | 65..=90 | 97..=122 => char::from_u32(u32::from(unit)).unwrap(),
            _ => '_',
        })
        .collect()
}
pub fn validate_namespace(namespace: &str) -> Result<(), RegistrationError> {
    if namespace.split('.').all(|segment| {
        !segment.is_empty()
            && segment.len() <= 64
            && segment.as_bytes()[0].is_ascii_alphabetic()
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    }) {
        return Ok(());
    }
    Err(RegistrationError {
        name: namespace.into(),
        message: format!(
            "Invalid tool namespace: {}",
            ycoding_schema::stringify_json(&JsonValue::String(namespace.into()))
        ),
    })
}
pub fn wholly_disabled(action: &str, rules: &[permission::Rule]) -> bool {
    rules
        .iter()
        .rev()
        .find(|rule| super::policy::wildcard(&LosslessString::from(action), &rule.action))
        .is_some_and(|rule| {
            rule.resource.as_str() == Some("*") && rule.effect.0.as_str() == Some("deny")
        })
}

#[cfg(test)]
mod tests {
    use super::{DynamicTool, Options, Registry};
    use std::sync::Arc;
    use ycoding_ai::llm::ToolOutput;
    use ycoding_schema::{JsonValue, permission};

    fn test_registry() -> Registry {
        Registry::new(
            Arc::new(crate::resources::tool_output_store::Store::new(
                &crate::resources::config::Roots::development(
                    &std::env::temp_dir().join("ycoding-registry-provider-expose-test"),
                )
                .unwrap(),
            )),
            None,
            Default::default(),
            Arc::new(|left, right| left.cmp(right)),
        )
    }

    fn stub_tool() -> Arc<DynamicTool> {
        Arc::new(DynamicTool::new(
            "stub",
            JsonValue::Null,
            None,
            None,
            |_, _| {
                Box::pin(async {
                    Ok(ToolOutput {
                        structured: JsonValue::Null,
                        content: vec![],
                    })
                })
            },
        ))
    }

    fn deny_rule(action: &str) -> permission::Rule {
        permission::Rule {
            action: action.into(),
            resource: "*".into(),
            effect: permission::Effect("deny".into()),
        }
    }

    #[test]
    fn expose_code_tools_preserves_ycoding_app_codemode_tools_when_execute_is_denied() {
        let registry = test_registry();
        let _direct = registry
            .register(vec![("read".into(), stub_tool())], Options::direct())
            .unwrap();
        let _app = registry
            .register(
                vec![("health_get".into(), stub_tool())],
                Options {
                    namespace: Some("ycoding_app".into()),
                    codemode: true,
                },
            )
            .unwrap();

        let deny_execute = [deny_rule("execute")];
        let provider = registry.materialize_for_provider(&deny_execute, true);
        let provider_names: Vec<&str> = provider
            .definitions
            .iter()
            .filter_map(|def| def.name.as_str())
            .collect();
        assert!(provider_names.contains(&"read"));
        assert!(provider_names.contains(&"ycoding_app_health_get"));
        assert!(!provider_names.contains(&"execute"));
        assert!(provider.direct.contains_key("ycoding_app_health_get"));
        assert!(!provider.direct.contains_key("execute"));

        let default = registry.materialize(&deny_execute);
        let default_names: Vec<&str> = default
            .definitions
            .iter()
            .filter_map(|def| def.name.as_str())
            .collect();
        assert!(default_names.contains(&"read"));
        assert!(!default_names.contains(&"ycoding_app_health_get"));
        assert!(!default_names.contains(&"execute"));

        let deny_both = [deny_rule("execute"), deny_rule("ycoding_app_health_get")];
        let filtered = registry.materialize_for_provider(&deny_both, true);
        let filtered_names: Vec<&str> = filtered
            .definitions
            .iter()
            .filter_map(|def| def.name.as_str())
            .collect();
        assert!(filtered_names.contains(&"read"));
        assert!(!filtered_names.contains(&"ycoding_app_health_get"));
        assert!(!filtered_names.contains(&"execute"));
    }

    #[test]
    fn expose_code_tools_bounds_large_codemode_catalog_and_flattens_small_sets() {
        let large = test_registry();
        let _direct = large
            .register(
                vec![
                    ("read".into(), stub_tool()),
                    ("subagent".into(), stub_tool()),
                    ("shell".into(), stub_tool()),
                ],
                Options::direct(),
            )
            .unwrap();
        let app_tools: Vec<_> = (0..250)
            .map(|index| {
                (
                    format!("op_{index:03}"),
                    stub_tool() as Arc<dyn super::Tool>,
                )
            })
            .collect();
        let _app = large
            .register(
                app_tools,
                Options {
                    namespace: Some("ycoding_app".into()),
                    codemode: true,
                },
            )
            .unwrap();
        let ext_tools: Vec<_> = (0..50)
            .map(|index| {
                (
                    format!("tool_{index:03}"),
                    stub_tool() as Arc<dyn super::Tool>,
                )
            })
            .collect();
        let _ext = large
            .register(
                ext_tools,
                Options {
                    namespace: Some("ext".into()),
                    codemode: true,
                },
            )
            .unwrap();

        let provider = large.materialize_for_provider(&[], true);
        let provider_names: Vec<&str> = provider
            .definitions
            .iter()
            .filter_map(|def| def.name.as_str())
            .collect();
        assert!(provider.definitions.len() <= super::MAX_EXPOSED_DIRECT_TOOLS);
        assert_eq!(provider_names.len(), 3 + 50 + 1);
        assert!(provider_names.contains(&"read"));
        assert!(provider_names.contains(&"shell"));
        assert!(provider_names.contains(&"subagent"));
        assert!(provider_names.contains(&"ext_tool_000"));
        assert!(provider_names.contains(&"execute"));
        assert!(!provider.direct.contains_key("ycoding_app_op_000"));
        assert!(provider.direct.contains_key("ext_tool_000"));
        assert!(provider.direct.contains_key("execute"));
        let (_, codemode_entries, execute_allowed) = large.select_entries(&[]);
        assert!(execute_allowed);
        assert_eq!(codemode_entries.len(), 303);
        assert!(codemode_entries.contains_key("ycoding_app_op_000"));
        assert!(codemode_entries.contains_key("ext_tool_000"));
        assert_eq!(large.available(&[]).len(), 303);

        let extra_ext: Vec<_> = (50..150)
            .map(|index| {
                (
                    format!("tool_{index:03}"),
                    stub_tool() as Arc<dyn super::Tool>,
                )
            })
            .collect();
        let _extra_ext_handle = large
            .register(
                extra_ext,
                Options {
                    namespace: Some("ext".into()),
                    codemode: true,
                },
            )
            .unwrap();
        let huge_provider = large.materialize_for_provider(&[], true);
        let huge_names: Vec<&str> = huge_provider
            .definitions
            .iter()
            .filter_map(|def| def.name.as_str())
            .collect();
        assert!(huge_provider.definitions.len() <= super::MAX_EXPOSED_DIRECT_TOOLS);
        assert_eq!(huge_names, vec!["read", "shell", "subagent", "execute"]);
        assert!(!huge_provider.direct.contains_key("ycoding_app_op_000"));
        assert!(!huge_provider.direct.contains_key("ext_tool_000"));
        drop(_extra_ext_handle);

        let deny_execute = [deny_rule("execute")];
        let without_execute = large.materialize_for_provider(&deny_execute, true);
        let without_execute_names: Vec<&str> = without_execute
            .definitions
            .iter()
            .filter_map(|def| def.name.as_str())
            .collect();
        assert_eq!(
            without_execute.definitions.len(),
            super::MAX_EXPOSED_DIRECT_TOOLS
        );
        assert!(without_execute_names.contains(&"read"));
        assert!(without_execute_names.contains(&"subagent"));
        assert!(without_execute_names.contains(&"shell"));
        assert!(!without_execute_names.contains(&"execute"));
        let ext_count = without_execute_names
            .iter()
            .filter(|name| name.starts_with("ext_"))
            .count();
        let app_count = without_execute_names
            .iter()
            .filter(|name| name.starts_with("ycoding_app_"))
            .count();
        assert_eq!(ext_count, 50);
        assert_eq!(app_count, super::MAX_EXPOSED_DIRECT_TOOLS - 3 - 50);

        let small = test_registry();
        let _small_direct = small
            .register(
                vec![
                    ("read".into(), stub_tool()),
                    ("subagent".into(), stub_tool()),
                    ("shell".into(), stub_tool()),
                ],
                Options::direct(),
            )
            .unwrap();
        let _small_codemode = small
            .register(
                vec![
                    ("inspect".into(), stub_tool()),
                    ("health".into(), stub_tool()),
                ],
                Options {
                    namespace: Some("fixture".into()),
                    codemode: true,
                },
            )
            .unwrap();
        let small_provider = small.materialize_for_provider(&[], true);
        let small_names: Vec<&str> = small_provider
            .definitions
            .iter()
            .filter_map(|def| def.name.as_str())
            .collect();
        assert_eq!(small_names.len(), 6);
        assert!(small_names.contains(&"read"));
        assert!(small_names.contains(&"subagent"));
        assert!(small_names.contains(&"shell"));
        assert!(small_names.contains(&"fixture_inspect"));
        assert!(small_names.contains(&"fixture_health"));
        assert!(small_names.contains(&"execute"));
    }
}
