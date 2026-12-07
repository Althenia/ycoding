//! Connects explicitly supplied Rust declarations to the native tool and event paths.
use super::{Declaration, Refusal, event_order, linux, load_order};
use crate::{
    extension::{Launch, schema, v6::CapabilityFamily},
    harness::approvals::Approvals,
    tools::{
        materialization::HookRegistration,
        registry::{DynamicTool, Failure, ProcessRegistration, Registration, Registry},
    },
};
use std::{path::PathBuf, sync::Arc};
use ycoding_ai::llm::ToolOutput;
use ycoding_schema::{JsonValue, parse_json, stringify_json};

pub struct Plugin {
    pub declaration: Declaration<'static>,
    pub artifact: PathBuf,
}

pub struct Routes {
    plugins: Arc<Plugins>,
    _tools: Registration,
    _hooks: Vec<HookRegistration>,
}

struct Plugins {
    declarations: Vec<Declaration<'static>>,
    artifacts: std::collections::BTreeMap<&'static str, PathBuf>,
    state: PathBuf,
    launch: Launch,
}

enum Call<'a> {
    Init,
    Callback(&'a super::Hook),
    Tool(&'a super::Tool, &'a JsonValue),
}

impl Routes {
    pub(crate) async fn install(
        plugins: Vec<Plugin>,
        state: PathBuf,
        launch: Launch,
        registry: &Registry,
    ) -> Result<Self, Refusal> {
        let (mut declarations, mut artifacts) = (Vec::new(), std::collections::BTreeMap::new());
        for plugin in plugins {
            // The restricted launcher only offers local, message-based calls.
            if !plugin.declaration.capabilities.is_empty()
                || !plugin.declaration.config.is_empty()
                || plugin.declaration.hooks.iter().any(|hook| {
                    hook.family == CapabilityFamily::Hooks && hook.event == "session.context"
                })
            {
                return Err(Refusal::ConfinementUnavailable);
            }
            artifacts.insert(plugin.declaration.identity, plugin.artifact);
            declarations.push(plugin.declaration);
        }
        let plugins = Arc::new(Plugins {
            declarations,
            artifacts,
            state,
            launch,
        });
        let ordered = load_order(&plugins.declarations)?;
        // Publish nothing until all selected artifacts have initialized successfully.
        for declaration in &ordered {
            let plugin = plugins.clone();
            let identity = declaration.identity;
            crate::exec::spawn_blocking(move || {
                let declaration = plugin.declaration(identity)?;
                plugin.invoke(declaration, Call::Init)
            })
            .await
            .map_err(|_| Refusal::ConfinementUnavailable)??;
        }

        let mut tools = Vec::new();
        for declaration in ordered {
            for tool in declaration.tools {
                let (identity, name) = (declaration.identity, tool.name);
                let owner = plugins.clone();
                tools.push(ProcessRegistration {
                    name: name.into(),
                    namespace: identity.into(),
                    direct: true,
                    code_mode: false,
                    tool: Arc::new(DynamicTool::new(
                        format!("Run {name} from {identity}"),
                        parse_json(tool.input).map_err(|_| Refusal::InvalidDeclaration)?,
                        Some(parse_json(tool.output).map_err(|_| Refusal::InvalidDeclaration)?),
                        Some("extension.launch".into()),
                        move |input, _| {
                            let owner = owner.clone();
                            Box::pin(async move {
                                let structured = crate::exec::spawn_blocking(move || {
                                    owner.tool(identity, name, &input)
                                })
                                .await
                                .map_err(|_| refusal(Refusal::ConfinementUnavailable))?
                                .map_err(refusal)?;
                                Ok(ToolOutput {
                                    structured,
                                    content: vec![],
                                })
                            })
                        },
                    )),
                });
            }
        }
        let tools = registry
            .register_exclusive_process_batch(tools)
            .map_err(|_| Refusal::InvalidDeclaration)?;
        let before = plugins.clone();
        let after = plugins.clone();
        let hooks = vec![
            registry.hooks.before(Arc::new(move |event| {
                let owner = before.clone();
                Box::pin(async move {
                    callbacks(owner, CapabilityFamily::Hooks, "tool.execute.before")
                        .await
                        .map_err(refusal)?;
                    Ok(event)
                })
            })),
            registry.hooks.after(Arc::new(move |event| {
                let owner = after.clone();
                Box::pin(async move {
                    callbacks(owner, CapabilityFamily::Hooks, "tool.execute.after")
                        .await
                        .map_err(refusal)?;
                    Ok(event)
                })
            })),
        ];
        Ok(Self {
            plugins,
            _tools: tools,
            _hooks: hooks,
        })
    }

    pub async fn publish(&self, name: &str) -> Result<(), Refusal> {
        callbacks(self.plugins.clone(), CapabilityFamily::Events, name).await
    }
}

async fn callbacks(
    plugins: Arc<Plugins>,
    family: CapabilityFamily,
    name: &str,
) -> Result<(), Refusal> {
    let name = name.to_owned();
    crate::exec::spawn_blocking(move || {
        route_callbacks(&plugins.declarations, family, &name, |declaration, call| {
            plugins.invoke(declaration, call).map(|_| ())
        })
    })
    .await
    .map_err(|_| Refusal::ConfinementUnavailable)?
}

fn route_callbacks<'a, 'identity>(
    declarations: &'a [Declaration<'identity>],
    family: CapabilityFamily,
    name: &str,
    mut invoke: impl FnMut(&Declaration<'identity>, Call<'a>) -> Result<(), Refusal>,
) -> Result<(), Refusal> {
    for (declaration, hook) in event_order(declarations, family, name)? {
        invoke(declaration, Call::Callback(hook))?;
    }
    Ok(())
}

impl Plugins {
    fn declaration(&self, identity: &str) -> Result<&Declaration<'static>, Refusal> {
        self.declarations
            .iter()
            .find(|entry| entry.identity == identity)
            .ok_or(Refusal::UndeclaredExport)
    }

    fn tool(&self, identity: &str, name: &str, input: &JsonValue) -> Result<JsonValue, Refusal> {
        let declaration = self.declaration(identity)?;
        route_tool(declaration, name, input, |call| {
            self.invoke(declaration, call)
        })
    }

    fn invoke(&self, declaration: &Declaration<'_>, call: Call<'_>) -> Result<Vec<u8>, Refusal> {
        let path = &self.artifacts[declaration.identity];
        if self.launch.cancellation.is_cancelled() {
            return Err(Refusal::ConfinementUnavailable);
        }
        self.launch
            .admit("extension.launch", &[path.to_string_lossy().into_owned()])
            .map_err(|_| Refusal::UnapprovedArtifact)?;
        let approvals = Approvals::read(&self.state).map_err(|_| Refusal::UnapprovedArtifact)?;
        let artifact = linux::read_artifact(path)?;
        invoke_approved(declaration, &approvals, &artifact, call, linux::invoke)
    }
}

fn invoke_approved(
    declaration: &Declaration<'_>,
    approvals: &Approvals,
    artifact: &[u8],
    call: Call<'_>,
    launcher: impl FnOnce(&[u8], &str, Option<&[u8]>) -> Result<Vec<u8>, Refusal>,
) -> Result<Vec<u8>, Refusal> {
    declaration.check_approval(approvals, artifact)?;
    let (export, input) = match call {
        Call::Init => (declaration.init, None),
        Call::Callback(hook) => (
            hook.export,
            Some(stringify_json(&JsonValue::String(hook.event.into()))),
        ),
        Call::Tool(tool, input) => (tool.export, Some(stringify_json(input))),
    };
    launcher(artifact, export, input.as_deref().map(str::as_bytes))
}

fn route_tool(
    declaration: &Declaration<'_>,
    name: &str,
    input: &JsonValue,
    invoke: impl FnOnce(Call<'_>) -> Result<Vec<u8>, Refusal>,
) -> Result<JsonValue, Refusal> {
    let tool = declaration
        .tools
        .iter()
        .find(|tool| tool.name == name)
        .ok_or(Refusal::UndeclaredExport)?;
    let invalid = |_| Refusal::InvalidMessage;
    schema::validate(
        &parse_json(tool.input).map_err(|_| Refusal::InvalidDeclaration)?,
        input,
    )
    .map_err(invalid)?;
    let bytes = invoke(Call::Tool(tool, input))?;
    let result = parse_json(std::str::from_utf8(&bytes).map_err(|_| Refusal::InvalidMessage)?)
        .map_err(|_| Refusal::InvalidMessage)?;
    schema::validate(
        &parse_json(tool.output).map_err(|_| Refusal::InvalidDeclaration)?,
        &result,
    )
    .map_err(invalid)?;
    Ok(result)
}

fn refusal(reason: Refusal) -> Failure {
    Failure::message(format!("Rust plugin dispatch refused: {reason:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::rust_plugin::{API_VERSION, Hook, Tool};

    static EARLY: &[Hook] = &[Hook {
        family: CapabilityFamily::Hooks,
        event: "tool.execute.before",
        order: -5,
        export: "early",
    }];
    static LATE: &[Hook] = &[Hook {
        family: CapabilityFamily::Hooks,
        event: "tool.execute.before",
        order: 5,
        export: "late",
    }];
    static TOOLS: &[Tool] = &[Tool {
        name: "inspect",
        export: "inspect_export",
        input: r#"{"type":"object"}"#,
        output: r#"{"type":"string"}"#,
    }];

    fn declaration(
        identity: &'static str,
        load_seq: i32,
        hooks: &'static [Hook],
    ) -> Declaration<'static> {
        Declaration {
            identity,
            api_version: API_VERSION,
            load_seq,
            init: "init",
            config: &[],
            capabilities: &[],
            hooks,
            tools: TOOLS,
        }
    }

    #[test]
    fn callbacks_use_event_order_and_stop_on_confinement_denial() {
        let plugins = [
            declaration("first-loaded", -10, LATE),
            declaration("second-loaded", 10, EARLY),
        ];
        let mut called = Vec::new();
        let failure = route_callbacks(
            &plugins,
            CapabilityFamily::Hooks,
            "tool.execute.before",
            |owner, call| {
                let Call::Callback(hook) = call else {
                    panic!("expected a callback");
                };
                called.push((owner.identity, hook.export));
                Err(Refusal::ConfinementUnavailable)
            },
        );
        assert_eq!(called, [("second-loaded", "early")]);
        assert_eq!(failure, Err(Refusal::ConfinementUnavailable));
        called.clear();
        route_callbacks(
            &plugins,
            CapabilityFamily::Hooks,
            "tool.execute.before",
            |owner, call| {
                let Call::Callback(hook) = call else {
                    panic!("expected a callback");
                };
                called.push((owner.identity, hook.export));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            called,
            [("second-loaded", "early"), ("first-loaded", "late")]
        );
        route_callbacks(
            &plugins,
            CapabilityFamily::Events,
            "tool.execute.before",
            |_, _| panic!("wrong family"),
        )
        .unwrap();
    }

    #[test]
    fn rust_registration_cannot_shadow_an_existing_tool() {
        use crate::resources::{config::Roots, tool_output_store::Store};
        use crate::tools::registry::{Options, Tool as RegisteredTool};

        let roots =
            Roots::development(&std::env::temp_dir().join("ycoding-rust-registry-test")).unwrap();
        let registry = Registry::new(
            Arc::new(Store::new(&roots)),
            None,
            Default::default(),
            Arc::new(|a, b| a.cmp(b)),
        );
        let tool: Arc<dyn RegisteredTool> = Arc::new(DynamicTool::new(
            "synthetic",
            parse_json(r#"{"type":"object"}"#).unwrap(),
            None,
            None,
            |_, _| Box::pin(async { panic!("registration must not execute a tool") }),
        ));
        let _ordinary = registry
            .register(
                vec![("fixture_inspect".into(), tool.clone())],
                Options::direct(),
            )
            .unwrap();
        let error = registry
            .register_exclusive_process_batch(vec![ProcessRegistration {
                name: "inspect".into(),
                namespace: "fixture".into(),
                direct: true,
                code_mode: false,
                tool,
            }])
            .err()
            .expect("normalized collision must be refused");
        assert_eq!(error.name, "fixture_inspect");
        assert!(registry.available(&[]).contains("fixture_inspect"));
    }

    #[test]
    fn named_event_selects_only_its_declared_export() {
        static EVENTS: &[Hook] = &[Hook {
            family: CapabilityFamily::Events,
            event: "session.created",
            order: 0,
            export: "on_created",
        }];
        let declared = [declaration("listener", 0, EVENTS)];
        route_callbacks(
            &declared,
            CapabilityFamily::Events,
            "session.deleted",
            |_, _| panic!("a different event must not be delivered"),
        )
        .unwrap();
        let mut matched = false;
        route_callbacks(
            &declared,
            CapabilityFamily::Events,
            "session.created",
            |owner, call| {
                let Call::Callback(hook) = call else {
                    panic!("expected event callback");
                };
                assert_eq!(
                    (owner.identity, hook.export, hook.event),
                    ("listener", "on_created", "session.created")
                );
                matched = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(matched);
    }

    #[test]
    fn tool_requires_declared_schema_and_exact_approval_before_launch() {
        let owner = declaration("fixture", 0, EARLY);
        let input = parse_json("{}").unwrap();
        let root = std::env::temp_dir().join(format!("ycoding-rust-route-{}", std::process::id()));
        let harness = root.join("harness");
        std::fs::create_dir_all(&harness).unwrap();
        std::fs::write(harness.join("approvals.json"), r#"{"schemaVersion":1,"resources":[],"plugins":[{"identity":"fixture","apiVersion":1,"binarySha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","capabilities":[]}]}"#).unwrap();
        let approval = Approvals::read(&root).unwrap();
        std::fs::remove_dir_all(root).unwrap();

        assert_eq!(
            route_tool(&owner, "early", &input, |_| panic!(
                "callback is not callable"
            )),
            Err(Refusal::UndeclaredExport)
        );
        assert_eq!(
            route_tool(&owner, "inspect", &JsonValue::Null, |_| panic!(
                "invalid input"
            )),
            Err(Refusal::InvalidMessage)
        );
        assert_eq!(
            route_tool(&owner, "inspect", &input, |call| {
                invoke_approved(&owner, &approval, b"wrong", call, |_, _, _| {
                    panic!("unapproved bytes")
                })
            }),
            Err(Refusal::UnapprovedArtifact)
        );
        assert_eq!(
            route_tool(&owner, "inspect", &input, |call| {
                invoke_approved(&owner, &approval, b"abc", call, |bytes, export, payload| {
                    assert_eq!(bytes, b"abc");
                    assert_eq!(export, "inspect_export");
                    assert_eq!(payload, Some(b"{}".as_slice()));
                    Err(Refusal::ConfinementUnavailable)
                })
            }),
            Err(Refusal::ConfinementUnavailable)
        );
        assert_eq!(
            route_tool(&owner, "inspect", &input, |_| Ok(b"null".to_vec())),
            Err(Refusal::InvalidMessage)
        );
        assert_eq!(
            route_tool(&owner, "inspect", &input, |_| Ok(br#""ok""#.to_vec())),
            parse_json(r#""ok""#).map_err(|_| Refusal::InvalidMessage)
        );
    }
}
