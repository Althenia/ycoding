use crate::{
    convert,
    dispatch::{Failure, Invocation},
    launch::Mode,
    services::Core,
};
use std::sync::Arc;
use ycoding_core::resources::config::{
    AgentSettings, AgentSettingsChange, AgentSettingsRefusal, Configuration,
};
use ycoding_protocol::v5;

fn configuration(core: &Core) -> Result<Arc<Configuration>, Failure> {
    core.global_configuration
        .clone()
        .ok_or_else(|| Failure::Unavailable("Agent settings are unavailable".into()))
}

fn refused(message: impl Into<String>) -> Failure {
    Failure::InvalidRequest {
        message: message.into(),
        kind: "agent_settings",
    }
}

fn wire(core: &Core, settings: AgentSettings) -> v5::AgentSettings {
    let runtime = match core.launch_mode {
        Mode::Service => v5::AgentSettingsRuntime::Shared,
        Mode::Stdio => v5::AgentSettingsRuntime::Private,
        Mode::Default => v5::AgentSettingsRuntime::Standalone,
    };
    v5::AgentSettings {
        default_agent: convert::text(&settings.default_agent),
        skills: settings.skills,
        memory: settings.memory,
        runtime: runtime as i32,
    }
}

pub async fn get(
    invocation: Invocation,
    _: v5::AgentSettingsGetRequest,
) -> Result<v5::AgentSettingsGetResult, Failure> {
    let core = invocation.core()?;
    let configuration = configuration(core)?;
    let settings = ycoding_core::exec::spawn_blocking(move || configuration.agent_settings())
        .await
        .map_err(|_| Failure::Unavailable("Agent settings are unavailable".into()))?
        .map_err(|_| refused("The global configuration cannot be read"))?;
    Ok(v5::AgentSettingsGetResult {
        data: wire(core, settings),
    })
}

pub async fn set(
    invocation: Invocation,
    request: v5::AgentSettingsSetRequest,
) -> Result<v5::AgentSettingsSetResult, Failure> {
    let core = invocation.core()?;
    let payload = request.payload;
    let default_agent = payload
        .default_agent
        .map(|id| {
            convert::domain(&id)?
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| refused("The default agent needs an agent id"))
        })
        .transpose()?;
    let change = AgentSettingsChange {
        default_agent,
        skills: payload.skills,
        memory: payload.memory,
    };
    let configuration = configuration(core)?;
    let written =
        ycoding_core::exec::spawn_blocking(move || configuration.write_agent_settings(change))
            .await
            .map_err(|_| Failure::Unavailable("Agent settings are unavailable".into()))?
            .map_err(|_| refused("The global configuration cannot be edited"))?;
    match written {
        Ok(settings) => Ok(v5::AgentSettingsSetResult {
            data: wire(core, settings),
        }),
        Err(AgentSettingsRefusal::Empty) => Err(refused("Set at least one agent setting")),
        Err(AgentSettingsRefusal::Overridden) => Err(refused(
            "ycoding.jsonc overrides this setting; change it there",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Core, Environment, Identity, LocalAuth, Services, Settled, SnapshotSettings,
        connector::{Credential, Enrolled, Peer},
    };
    use prost::Message;
    use std::path::PathBuf;
    use ycoding_core::{
        process::guardrails::{Limits, Settings},
        resources::{
            agent,
            config::{LoadOptions, MutationPolicy, Roots},
        },
        session::{execution, run_coordinator, store::Service as SessionStore},
        ycoding_schema::session,
        ycoding_store::{Metadata, Options, Store, native},
    };
    use ycoding_protocol::connection::Budgets;

    const ORIGINAL: &str = "{\n  // kept\n  \"permissions\": [{ \"action\": \"shell\", \"resource\": \"*\", \"effect\": \"deny\" }]\n}\n";

    struct NoLocations;

    impl execution::Locations for NoLocations {
        fn get(
            &self,
            _: &session::Info,
        ) -> Result<Arc<dyn execution::Runner>, run_coordinator::Error> {
            Err(run_coordinator::Error::Closed)
        }
    }

    struct Directory(PathBuf);

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn device(expires_at: i64) -> Peer {
        Peer::authenticate(
            &Enrolled::new("https://relay.invalid", "device-a".into()).unwrap(),
            &Credential::new(
                "stand-in-token".into(),
                expires_at,
                "https://relay.invalid".into(),
                "device-a".into(),
            ),
            0,
        )
        .unwrap()
    }

    #[compio::test]
    async fn only_the_owners_current_device_reads_and_sets_the_agent_settings() {
        let directory = Directory(
            std::env::temp_dir().join(format!("ycoding-agent-settings-{}", std::process::id())),
        );
        std::fs::create_dir_all(directory.0.join("project")).unwrap();
        let root = std::fs::canonicalize(&directory.0).unwrap();
        let roots = Roots::development(&root).unwrap();
        roots.initialize().unwrap();
        let file = root.join("config/ycoding/ycoding.json");
        std::fs::write(&file, ORIGINAL).unwrap();
        let global = Configuration::load(LoadOptions {
            directory: root.join("project"),
            roots,
            project: false,
            file: None,
            content: None,
            env: Default::default(),
        })
        .unwrap()
        .with_mutation_policy(MutationPolicy(Arc::new(|_| true)));

        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([11; 16], 1),
        )
        .unwrap();
        let client = store.client();
        let execution = execution::Execution::global().unwrap_or_else(|| {
            execution::Execution::install(
                SessionStore::new(client.clone()),
                Arc::new(NoLocations),
                ycoding_core::job::Jobs::new(),
                None,
            )
            .unwrap_or_else(|_| execution::Execution::global().unwrap())
        });
        let mut core = Core::new(
            client,
            execution,
            crate::Configuration {
                agents: Arc::new(agent::Service::new(vec![])),
                publisher: Arc::new(|_| Ok(())),
                helpers: None,
                guardrails: Settings {
                    workdir: "/synthetic".into(),
                    custom: Arc::new(Vec::new),
                    enabled: true,
                    limits: Limits::default(),
                },
                snapshots: SnapshotSettings {
                    git: Arc::new(ycoding_core::platform::git::Service::new(1024)),
                    data: PathBuf::from("/synthetic"),
                    enabled: false,
                },
            },
            ycoding_core::generation_activity::Service::new(0, 0),
            PathBuf::from("/synthetic"),
        );
        core.global_configuration = Some(Arc::new(global));
        core.launch_mode = Mode::Stdio;
        let environment = Arc::new(Environment {
            services: Services {
                identity: Identity {
                    version: "test".into(),
                    pid: 1,
                    source_epoch: "source".into(),
                },
                auth: LocalAuth::disabled(),
                cors: vec![],
                budgets: Budgets::default(),
                core: Some(core),
            },
            urls: vec![],
            subscriptions: Default::default(),
            uploads: Default::default(),
        });
        let dispatcher = crate::standard().unwrap();
        let revoked = device(i64::MAX);
        revoked.revoke();
        let change = v5::AgentSettingsSetRequest {
            payload: v5::AgentSettingsSetRequestPayload {
                default_agent: None,
                skills: None,
                memory: Some(false),
            },
        };
        for (peer, allowed) in [
            (device(1), false),
            (revoked, false),
            (device(i64::MAX), true),
        ] {
            for (operation_id, payload) in [
                (2112, v5::AgentSettingsGetRequest {}.encode_to_vec()),
                (2113, change.encode_to_vec()),
            ] {
                let settled = dispatcher
                    .invoke_remote(
                        environment.clone(),
                        "remote-test".into(),
                        &peer,
                        v5::Request {
                            request_id: "request-a".into(),
                            operation_id,
                            scope: v5::Scope {
                                target: Some(v5::scope::Target::Global(Default::default())),
                            },
                            payload,
                        },
                    )
                    .await;
                let Some(Settled::Result(result)) = settled else {
                    panic!("{operation_id} must settle inline");
                };
                match result.outcome.expect("settled outcome") {
                    v5::result::Outcome::Success(success) => {
                        assert!(allowed, "{operation_id}");
                        let data = v5::AgentSettingsGetResult::decode(success.payload.as_slice())
                            .unwrap()
                            .data;
                        assert_eq!(data.memory, operation_id == 2112);
                        assert!(data.skills);
                        assert_eq!(data.runtime, v5::AgentSettingsRuntime::Private as i32);
                    }
                    v5::result::Outcome::Error(error) => {
                        assert!(!allowed, "{operation_id}");
                        assert!(error.type_name.ends_with("UnauthorizedError"));
                    }
                    v5::result::Outcome::AssetMetadata(_) => panic!("unexpected asset"),
                }
            }
            if !allowed {
                assert_eq!(std::fs::read_to_string(&file).unwrap(), ORIGINAL);
            }
        }
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.contains("// kept"));
        assert!(written.contains("\"effect\": \"deny\""));
        assert!(written.contains("\"memory\""));
    }
}
