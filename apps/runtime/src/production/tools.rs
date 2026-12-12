use super::{Factory, unavailable};
use crate::{dispatch::Failure, locations::ServiceSet};
use std::{path::PathBuf, sync::Arc};
use ycoding_core::{
    platform::{
        filesystem::{collation, mutation},
        shell,
    },
    process::guardrails::{self, CustomLayer, CustomLayers},
    resources::{config, image, mcp, memory, skill, tool_output_store},
    tools::{
        builtin::{
            edit::Edit,
            filesystem::Paths,
            lsp::{Hub, Lsp},
            memory::Memory,
            patch::Patch,
            project::{self, Project},
            read::Read,
            search::{Kind, Search},
            shell::{AUTO_BACKGROUND, ShellTool},
            skill::SkillTool,
            webfetch::WebFetch,
            websearch,
            worktree::Worktree,
            write::Write,
        },
        context::{Context, policy::LeafPolicy},
        registry::{self, Registration, Registry, Tool, ToolFuture},
    },
    ycoding_ai::llm::ToolDefinition,
    ycoding_schema::JsonValue,
};

pub(super) struct Handles<'a> {
    pub interaction: &'a Arc<ycoding_core::platform::interaction::Authority>,
    pub isolated: &'a Arc<ycoding_core::platform::browser::isolated::Service>,
    pub computer: &'a Arc<ycoding_core::platform::computer::service::Service>,
    pub skills: Arc<maitake_sync::Mutex<skill::Service>>,
    pub mcp: &'a Arc<mcp::Service>,
}
pub(super) fn compose(
    factory: &Factory,
    services: &ServiceSet,
    configuration: Arc<config::Configuration>,
    memory: Arc<memory::Service>,
    platform: &crate::services::PlatformServices,
    handles: Handles<'_>,
) -> Result<(Arc<Registry>, Registration), Failure> {
    let directory = std::fs::canonicalize(PathBuf::from(
        services
            .info
            .directory
            .as_lossless()
            .to_utf8()
            .map_err(|_| unavailable("Location directory"))?,
    ))
    .map_err(|_| unavailable("Location directory"))?;
    let paths = Arc::new(Paths {
        directory: directory.clone(),
        data: factory.options.roots.data.clone(),
        git: factory.git.clone(),
    });
    let policy = Arc::new(LeafPolicy {
        permissions: services.permissions.clone(),
        guardrails: services.guardrails.clone(),
    });
    let files = Arc::new(mutation::Service::default());
    let collator: Arc<ycoding_core::tools::code_mode::Collation> = Arc::new(collation::compare);
    let registry = Arc::new(Registry::new(
        Arc::new(tool_output_store::Store::new(&factory.options.roots)),
        Some(configuration.clone()),
        image::Limits::from_configuration(&configuration),
        collator.clone(),
    ));
    let search = platform.search.clone();
    let instructions = Arc::new(ycoding_core::session::read_instructions::Service::new(
        ycoding_core::session::store::Service::new(factory.client.clone()),
        std::fs::canonicalize(PathBuf::from(
            services
                .info
                .project
                .directory
                .as_lossless()
                .to_utf8()
                .map_err(|_| unavailable("Project directory"))?,
        ))
        .map_err(|_| unavailable("Project directory"))?,
        configuration.clone(),
    ));
    let shell = Arc::new(Shell {
        shell: platform.shell.clone(),
        configuration: configuration.clone(),
        paths: paths.clone(),
        policy: policy.clone(),
        tool: async_lock::OnceCell::new(),
    });
    let location_ref = ycoding_core::ycoding_schema::location::Ref {
        directory: services.info.directory.clone(),
        workspace_id: services.info.workspace_id.clone(),
    };
    let lsp_events = factory.events.clone();
    let shell_for_modes = platform.shell.clone();
    let lsp = Arc::new(Hub {
        service: factory.globals.lsp.clone(),
        catalog: Arc::new(ycoding_core::lsp::catalog::resolve(&configuration)),
        configuration: configuration.clone(),
        paths: paths.clone(),
        files: files.clone(),
        policy: policy.clone(),
        execution: Arc::new(move |session| shell_for_modes.execution_mode(session)),
        notify: Arc::new(move || {
            let _ = lsp_events.emit(
                ycoding_core::event_feed::Data::LspUpdated(Box::new(
                    ycoding_core::ycoding_schema::lsp_event::UpdatedData,
                )),
                Some(location_ref.clone()),
            );
        }),
        reported: Default::default(),
    });
    let mut entries: Vec<(String, Arc<dyn Tool>)> = vec![
        (
            "interaction".into(),
            Arc::new(ycoding_core::tools::builtin::interaction::Interaction {
                authority: handles.interaction.clone(),
                paths: paths.clone(),
                policy: policy.clone(),
            }),
        ),
        (
            "browser".into(),
            Arc::new(ycoding_core::tools::builtin::browser::Browser {
                paired: Arc::new(factory.globals.browser.clone()),
                isolated: Some(Arc::new(handles.isolated.clone())),
                paths: paths.clone(),
                policy: policy.clone(),
            }),
        ),
        (
            "computer".into(),
            Arc::new(ycoding_core::tools::builtin::computer::Computer {
                service: handles.computer.clone(),
                paths: paths.clone(),
                policy: policy.clone(),
            }),
        ),
        ("shell".into(), shell.clone()),
        (
            "read".into(),
            Arc::new(Read {
                paths: paths.clone(),
                policy: policy.clone(),
                instructions: instructions.clone(),
                collator: collator.clone(),
            }),
        ),
        (
            "skill".into(),
            Arc::new(SkillTool {
                skills: handles.skills,
                mcp: Arc::downgrade(handles.mcp),
                sessions: ycoding_core::session::store::Service::new(factory.client.clone()),
                reader: Read {
                    paths: paths.clone(),
                    policy: policy.clone(),
                    instructions,
                    collator,
                },
                policy: policy.clone(),
            }),
        ),
        (
            "write".into(),
            Arc::new(Write {
                lsp: Some(lsp.clone()),
                paths: paths.clone(),
                files: files.clone(),
                policy: policy.clone(),
            }),
        ),
        (
            "edit".into(),
            Arc::new(Edit {
                lsp: Some(lsp.clone()),
                paths: paths.clone(),
                files: files.clone(),
                policy: policy.clone(),
            }),
        ),
        (
            "patch".into(),
            Arc::new(Patch {
                lsp: Some(lsp.clone()),
                paths: paths.clone(),
                files,
                policy: policy.clone(),
            }),
        ),
        ("lsp".into(), Arc::new(Lsp { hub: lsp.clone() })),
        (
            "memory".into(),
            Arc::new(Memory {
                service: memory,
                sessions: Some(ycoding_core::session::store::Service::new(
                    factory.client.clone(),
                )),
                policy: policy.clone(),
            }),
        ),
        (
            "worktree".into(),
            Arc::new(Worktree {
                paths: paths.clone(),
                policy: policy.clone(),
            }),
        ),
        (
            "glob".into(),
            Arc::new(AcquiredSearch {
                binary: factory.globals.ripgrep.clone(),
                tool: Search {
                    kind: Kind::Glob,
                    directory: paths.directory.clone(),
                    data: paths.data.clone(),
                    service: search.clone(),
                    ripgrep: factory.ripgrep.clone(),
                    policy: policy.clone(),
                },
            }),
        ),
        (
            "grep".into(),
            Arc::new(AcquiredSearch {
                binary: factory.globals.ripgrep.clone(),
                tool: Search {
                    kind: Kind::Grep,
                    directory: paths.directory.clone(),
                    data: paths.data.clone(),
                    service: search,
                    ripgrep: factory.ripgrep.clone(),
                    policy: policy.clone(),
                },
            }),
        ),
        (
            "webfetch".into(),
            Arc::new(WebFetch {
                policy: policy.clone(),
            }),
        ),
        (
            "websearch".into(),
            Arc::new(websearch::WebSearch {
                configuration: Some(configuration.clone()),
                ..websearch::WebSearch::new(
                    websearch::Config::from_environment(&factory.options.env),
                    policy.clone(),
                    env!("CARGO_PKG_VERSION").into(),
                )
                .map_err(|_| unavailable("web search"))?
            }),
        ),
    ];
    entries.push((
        project::NAME.into(),
        Arc::new(Project {
            runtime: factory.globals.coordination_runtime.clone(),
        }),
    ));
    let registration = registry
        .register(entries, registry::Options::direct())
        .map_err(|_| unavailable("built-in tool registration"))?;
    Ok((registry, registration))
}

struct Shell {
    shell: Arc<shell::Shell>,
    configuration: Arc<config::Configuration>,
    paths: Arc<Paths>,
    policy: Arc<LeafPolicy>,
    tool: async_lock::OnceCell<ShellTool>,
}

struct AcquiredSearch {
    binary: Arc<ycoding_core::platform::ripgrep_binary::Service>,
    tool: Search,
}
impl Tool for AcquiredSearch {
    fn external_support(&self) -> registry::ExternalSupport {
        self.tool.external_support()
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        self.tool.definition(name)
    }
    fn permission(&self) -> Option<&str> {
        self.tool.permission()
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let ripgrep = self
                .binary
                .filepath()
                .await
                .map_err(|_| registry::Failure::message("ripgrep acquisition failed"))?;
            Search {
                kind: self.tool.kind,
                directory: self.tool.directory.clone(),
                data: self.tool.data.clone(),
                service: self.tool.service.clone(),
                ripgrep,
                policy: self.tool.policy.clone(),
            }
            .settle(input, context)
            .await
        })
    }
}

impl Tool for Shell {
    fn external_support(&self) -> registry::ExternalSupport {
        registry::ExternalSupport::Session
    }
    fn definition(&self, name: &str) -> ToolDefinition {
        ShellTool::tool_definition(name)
    }
    fn permission(&self) -> Option<&str> {
        Some("shell")
    }
    fn settle(&self, input: JsonValue, context: Context) -> ToolFuture<'_> {
        Box::pin(async move {
            let tool = self
                .tool
                .get_or_try_init(|| async {
                    let execution = ycoding_core::session::execution::Execution::global()
                        .ok_or_else(|| {
                            registry::Failure::Defect("Session execution is not installed".into())
                        })?;
                    Ok::<_, registry::Failure>(ShellTool {
                        shell: self.shell.clone(),
                        configuration: self.configuration.clone(),
                        paths: self.paths.clone(),
                        policy: self.policy.clone(),
                        jobs: Arc::new(execution.job_shells()),
                        auto_background: AUTO_BACKGROUND,
                    })
                })
                .await?;
            tool.settle(input, context).await
        })
    }
}

pub(super) fn guardrails(configuration: &config::Configuration) -> CustomLayers {
    let directories = configuration
        .entries
        .iter()
        .filter_map(|entry| match entry {
            config::Entry::Directory(path) => Some(path.join("guardrails")),
            _ => None,
        })
        .rev()
        .collect::<Vec<_>>();
    Arc::new(move || {
        directories
            .iter()
            .map(|directory| {
                let mut layer = CustomLayer::default();
                let mut files = std::fs::read_dir(directory)
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                    .filter(|entry| {
                        entry.file_type().is_ok_and(|kind| kind.is_file())
                            && entry
                                .path()
                                .extension()
                                .is_some_and(|extension| extension == "md")
                    })
                    .map(|entry| entry.path())
                    .collect::<Vec<_>>();
                files.sort();
                for file in files {
                    let rule = std::fs::read_to_string(&file)
                        .map_err(|_| guardrails::InvalidRule)
                        .and_then(|content| guardrails::parse_rule(&content));
                    match rule {
                        Ok(Some(rule)) => layer.rules.push(rule),
                        Ok(None) => {}
                        Err(_) => layer
                            .invalid_files
                            .push(file.to_string_lossy().as_ref().into()),
                    }
                }
                layer
            })
            .collect()
    })
}
#[cfg(test)]
mod interaction_tests {
    #[compio::test]
    async fn production_registers_the_interaction_tool() {
        let fixture = super::super::tests::fixture("{}", "{}");
        let locations = fixture.locations();
        let services = fixture.services(&locations);
        assert!(
            services
                .production
                .as_ref()
                .unwrap()
                .tools
                .available(&[])
                .contains("interaction")
        );
        locations.close().unwrap();
    }
}
