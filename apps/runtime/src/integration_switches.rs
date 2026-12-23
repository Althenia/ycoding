use crate::dispatch::{Failure, Invocation};
use ycoding_core::resources::switches::State;
use ycoding_protocol::v5;

pub async fn get(
    invocation: Invocation,
    _: v5::IntegrationSwitchesGetRequest,
) -> Result<v5::IntegrationSwitchesGetResult, Failure> {
    Ok(v5::IntegrationSwitchesGetResult {
        data: wire(invocation.core()?.switches.state()),
    })
}

pub async fn set(
    invocation: Invocation,
    request: v5::IntegrationSwitchesSetRequest,
) -> Result<v5::IntegrationSwitchesSetResult, Failure> {
    let core = invocation.core()?;
    let switches = core.switches.clone();
    let payload = request.payload;
    let (before, after) = ycoding_core::exec::spawn_blocking(move || {
        switches.change(payload.plugins, payload.mcp_servers)
    })
    .await
    .map_err(|_| Failure::Unavailable("integration switch worker failed".into()))?
    .map_err(|error| Failure::InvalidRequest {
        message: format!("The switch could not be saved: {error}"),
        kind: "integration_switch_unsaved",
    })?;
    core.locations
        .switches_changed(
            before.plugins != after.plugins,
            before.mcp_servers != after.mcp_servers,
        )
        .await?;
    Ok(v5::IntegrationSwitchesSetResult { data: wire(after) })
}

fn wire(state: State) -> v5::IntegrationSwitches {
    v5::IntegrationSwitches {
        plugins: state.plugins,
        mcp_servers: state.mcp_servers,
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Configuration, Core, Environment, Identity, LocalAuth, Services, Settled, SnapshotSettings,
        connector::{Credential, Enrolled, Peer},
    };
    use std::{path::PathBuf, sync::Arc};
    use ycoding_core::{
        process::guardrails::{Limits, Settings},
        resources::agent,
        session::{execution, run_coordinator, store::Service as SessionStore},
        ycoding_schema::session,
        ycoding_store::{Metadata, Options, Store, native},
    };
    use ycoding_protocol::{connection::Budgets, v5};

    struct NoLocations;

    impl execution::Locations for NoLocations {
        fn get(
            &self,
            _: &session::Info,
        ) -> Result<Arc<dyn execution::Runner>, run_coordinator::Error> {
            Err(run_coordinator::Error::Closed)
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
    async fn a_foreign_expired_or_revoked_device_neither_reads_nor_sets_the_switches() {
        assert!(
            Peer::authenticate(
                &Enrolled::new("https://relay.invalid", "device-a".into()).unwrap(),
                &Credential::new(
                    "stand-in-token".into(),
                    i64::MAX,
                    "https://relay.invalid".into(),
                    "device-b".into(),
                ),
                0,
            )
            .is_err()
        );

        let store = Store::disposable(
            Options::core(),
            native::catalog(native::DatabaseKind::Core),
            Metadata::new([9; 16], 1),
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
        let core = Core::new(
            client,
            execution,
            Configuration {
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
        let switches = core.switches.clone();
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
        let off = v5::IntegrationSwitchesSetRequest {
            payload: v5::IntegrationSwitchesSetRequestPayload {
                plugins: Some(false),
                mcp_servers: Some(false),
            },
        };
        for (peer, allowed) in [
            (device(i64::MAX), true),
            (device(1), false),
            (revoked, false),
        ] {
            for (operation_id, payload) in [
                (
                    2110,
                    prost::Message::encode_to_vec(&v5::IntegrationSwitchesGetRequest {}),
                ),
                (2111, prost::Message::encode_to_vec(&off)),
            ] {
                if allowed && operation_id == 2111 {
                    continue;
                }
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
                    v5::result::Outcome::Success(_) => assert!(allowed, "{operation_id}"),
                    v5::result::Outcome::Error(error) => {
                        assert!(!allowed, "{operation_id}");
                        assert!(error.type_name.ends_with("UnauthorizedError"));
                    }
                    v5::result::Outcome::AssetMetadata(_) => panic!("unexpected asset"),
                }
            }
        }
        assert!(switches.plugins() && switches.mcp_servers());
    }
}
